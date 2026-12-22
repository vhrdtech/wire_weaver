//! Observing properties (API-38): the host asks the device to send a trait level's properties at chosen rates with
//! [RequestKind::Observe](crate::RequestKind::Observe), the device answers with what it granted
//! ([ObserveGranted]) and then sends one [EventKind::PropertyUpdate](crate::EventKind::PropertyUpdate) per level
//! whenever any of the observed properties is due, carrying just those.
//!
//! A level is one trait: the root API or a trait implemented with `ww_impl!`, addressed by its path. Its properties
//! are named by their resource index within the level, the same numbers as in the introspection data and in request
//! paths. Only properties declared with `+observe` can be observed.
//!
//! Periods are `Micros<UNib32>` (`40` µs is 25 kHz, `1_000_000` µs once a second), the budget in bytes per second. The device clamps every setting to
//! what it can do and to the level's byte budget, and tells the host the result.
//!
//! **Every sample (API-39).** A property declared `+observe+batched` can also be observed in
//! [ObserveMode::Samples]: the device keeps every sample it takes of it (or one per `every`) and sends them in
//! batches, at most `max_age` old. Its slot in the level's update is a [Batched]: [Batched::One] with the other
//! modes (the update's `t` is its time, as for any property), [Batched::Samples] with `Samples`. The samples of a
//! level share one clock: one `sample()` call on the device is one row, so an update carries their times once, in
//! the level's `sample_times` slot (a `Series<Second>` past the level's last resource index), and every
//! `Batched::Samples` of the update has one item per time. A level's `Samples` entries share `every` and
//! `max_age` (the finest and the shortest asked for), the grant tells.

use core::fmt::Debug;
use wire_weaver::prelude::*;
#[cfg(feature = "std")]
use wire_weaver::shrink_wrap::series::SeriesOwned;
use wire_weaver::shrink_wrap::series::{Series, SeriesColumns};
use wire_weaver::shrink_wrap::{
    BufReader, BufWriter, DeserializeShrinkWrap, ElementSize, Error, SerializeShrinkWrap,
};
#[cfg(feature = "std")]
use wire_weaver::shrink_wrap::{
    BufWriterOwned, DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned,
};
use ww_si::units::BytePerSecond;
use ww_si::{Fixed, Micros, Second, prefix::One};

use crate::ResourceIndex;

/// A level's byte budget: bytes per second its updates may take on the link.
pub type Budget = Fixed<BytePerSecond, One, UNib32>;

/// How one property is observed.
///
/// Evolvable: a device reading a mode from a newer host gets `Unknown(_)` and refuses that entry
/// ([ObserveRefusal::ModeNotSupported]).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq),
    ww_repr = u4
)]
pub enum ObserveMode {
    /// Not sent.
    Off,
    /// Sent when the value changes, at most once every `min`.
    OnChange { min: Micros<UNib32> },
    /// Sent every `every`, changed or not.
    Periodic { every: Micros<UNib32> },
    /// Sent when the value changes, at most once every `min`, and at least once every `max` even when it doesn't
    /// (a heartbeat, so the host knows the value is still current).
    OnChangeOrBeat {
        min: Micros<UNib32>,
        max: Micros<UNib32>,
    },
    /// Every sample the device takes (`every` 0), or the first one in each `every`, sent in batches that are at
    /// most `max_age` old (API-39): the host's choice of latency against overhead. Only properties
    /// declared `+observe+batched` take it, on a device that takes samples of them ([ObserveRefusal::ModeNotSupported]
    /// otherwise, also from a firmware built with `observe_samples = false`); their samples come in
    /// [Batched::Samples] slots. The `Samples` entries of a level share one setting: the device grants each of them
    /// the smallest `every` and the smallest `max_age` of them all.
    Samples {
        every: Micros<UNib32>,
        max_age: Micros<UNib32>,
    },
}

/// One property of a level and how it is (to be) observed.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct ObserveEntry {
    /// Resource index of the property within its trait level.
    pub index: ResourceIndex,
    pub mode: ObserveMode,
}

/// Body of [RequestKind::Observe](crate::RequestKind::Observe), sent to a trait level's path.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct ObserveRequest<'i> {
    /// Settings per property, at most one entry per index.
    pub entries: RefVec<'i, ObserveEntry>,
    /// `true`: properties not listed keep their current setting. `false`: properties not listed are `Off`, so
    /// `entries: [], patch: false` stops observing the whole level.
    pub patch: bool,
    /// Bytes per second the level's updates may take on the link (events as sent, with their headers); `None`
    /// leaves it to the device.
    pub budget: Option<Budget>,
}

#[cfg(feature = "std")]
impl ObserveRequest<'_> {
    pub fn make_owned(&self) -> Result<ObserveRequestOwned, Error> {
        Ok(ObserveRequestOwned {
            entries: self.entries.iter().collect::<Result<Vec<_>, _>>()?,
            patch: self.patch,
            budget: self.budget,
        })
    }
}

/// Answer to [RequestKind::Observe](crate::RequestKind::Observe), in an
/// [EventKind::Value](crate::EventKind::Value): the level's settings as the device applies them now.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct ObserveGranted<'i> {
    /// Every property of the level that is observed now (not `Off`), with its period clamped to what the device can
    /// do, in index order.
    pub entries: RefVec<'i, ObserveEntry>,
    /// Entries of the request that were not applied, and why.
    pub refused: RefVec<'i, ObserveRefused>,
    /// Bytes per second the level's updates may take, as granted.
    pub budget: Budget,
}

/// An entry of an [ObserveRequest] the device did not apply.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct ObserveRefused {
    pub index: ResourceIndex,
    pub reason: ObserveRefusal,
}

/// Why an entry of an [ObserveRequest] was not applied.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq),
    ww_repr = u4
)]
pub enum ObserveRefusal {
    /// No resource with this index in the level.
    NoSuchIndex,
    /// The resource is not a property, or a property without `+observe`.
    NotObservable,
    /// A mode this device doesn't know or doesn't support, or [ObserveMode::Samples] of a property that isn't
    /// `+batched`.
    ModeNotSupported,
    /// The index was listed more than once; the first entry was applied.
    Duplicate,
}

/// The modes of observing by path (CLT-111) as the wire has them.
#[cfg(feature = "std")]
impl From<wire_weaver::observe::ObserveMode> for ObserveMode {
    fn from(mode: wire_weaver::observe::ObserveMode) -> Self {
        use wire_weaver::observe::ObserveMode as ByPath;
        let us = |t: Micros<u32>| Micros::new(UNib32(t.get()));
        match mode {
            ByPath::OnChange { min } => ObserveMode::OnChange { min: us(min) },
            ByPath::Periodic { every } => ObserveMode::Periodic { every: us(every) },
            ByPath::OnChangeOrBeat { min, max } => ObserveMode::OnChangeOrBeat {
                min: us(min),
                max: us(max),
            },
            ByPath::Samples { every, max_age } => ObserveMode::Samples {
                every: us(every),
                max_age: us(max_age),
            },
            // a mode newer than this crate: refused by the device, as any it doesn't know
            _ => ObserveMode::Off,
        }
    }
}

/// The error is the mode itself: `Off`, or one from a newer version.
#[cfg(feature = "std")]
impl TryFrom<ObserveMode> for wire_weaver::observe::ObserveMode {
    type Error = ObserveMode;

    fn try_from(mode: ObserveMode) -> Result<Self, ObserveMode> {
        let us = |t: Micros<UNib32>| Micros::new(t.get().0);
        Ok(match mode {
            ObserveMode::OnChange { min } => Self::OnChange { min: us(min) },
            ObserveMode::Periodic { every } => Self::Periodic { every: us(every) },
            ObserveMode::OnChangeOrBeat { min, max } => Self::OnChangeOrBeat {
                min: us(min),
                max: us(max),
            },
            ObserveMode::Samples { every, max_age } => Self::Samples {
                every: us(every),
                max_age: us(max_age),
            },
            ObserveMode::Off | ObserveMode::Unknown(_) => return Err(mode),
        })
    }
}

/// The slot of a `+observe+batched` property in its level's update (API-39): one value, as for any property, or
/// a batch of samples, their times in the update's `sample_times` slot (one per sample, the level's shared clock).
///
/// ```text
/// tag:     u4      0: One, 1: Samples, others: a form this host doesn't know (an error)
/// One:     T       as a field
/// Samples: zero bits to the next byte, then Series<T>, to the end of the slot
/// ```
///
/// The series starts at a byte, so a device copies a batch it encoded before as it is (`Series::Buf { raw }`). A
/// `Batched` is `Unsized`: in an update it is one slot, its length in the update's lengths.
pub enum Batched<'i, T>
where
    T: SeriesColumns<'i>,
{
    /// Observed with [ObserveMode::OnChange], `Periodic` or `OnChangeOrBeat`: the value at the update's `t`.
    One(T),
    /// Observed with [ObserveMode::Samples]: the samples since the previous batch, oldest first, at the times in
    /// the update's `sample_times`.
    Samples(Series<'i, T>),
}

const BATCHED_ONE: u8 = 0;
const BATCHED_SAMPLES: u8 = 1;

impl<'i, T: Debug> Debug for Batched<'i, T>
where
    T: SeriesColumns<'i> + Clone,
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Batched::One(value) => f.debug_tuple("One").field(value).finish(),
            Batched::Samples(series) => f.debug_tuple("Samples").field(series).finish(),
        }
    }
}

impl<'i, T: SerializeShrinkWrap> SerializeShrinkWrap for Batched<'i, T>
where
    T: SeriesColumns<'i>,
{
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter) -> Result<(), Error> {
        match self {
            Batched::One(value) => {
                wr.write_nib_masked(BATCHED_ONE)?;
                wr.write(value)
            }
            Batched::Samples(series) => {
                wr.write_nib_masked(BATCHED_SAMPLES)?;
                wr.align_byte();
                series.ser_shrink_wrap(wr)
            }
        }
    }
}

impl<'i, T: DeserializeShrinkWrap<'i>> DeserializeShrinkWrap<'i> for Batched<'i, T>
where
    T: SeriesColumns<'i>,
{
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;

    fn des_shrink_wrap<'di>(rd: &'di mut BufReader<'i>) -> Result<Self, Error> {
        match rd.read_nib()?.value() {
            BATCHED_ONE => Ok(Batched::One(rd.read()?)),
            BATCHED_SAMPLES => {
                rd.align_byte();
                Ok(Batched::Samples(Series::des_shrink_wrap(rd)?))
            }
            _ => Err(Error::EnumFutureVersionOrMalformedData),
        }
    }
}

/// Writes the bytes of [Batched::One] of a value it borrows: what a device writes for a `+batched` property
/// observed with another mode than `Samples`.
pub struct BatchedOne<'a, T>(pub &'a T);

impl<T: SerializeShrinkWrap> SerializeShrinkWrap for BatchedOne<'_, T> {
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter) -> Result<(), Error> {
        wr.write_nib_masked(BATCHED_ONE)?;
        wr.write(self.0)
    }
}

/// Writes the bytes of [Batched::Samples] of a `Series<T>` encoded before (from a byte, as `to_ww_bytes` writes
/// it): a device copies the batches waiting in its outbox with it.
pub struct BatchedRaw<'a>(pub &'a [u8]);

impl SerializeShrinkWrap for BatchedRaw<'_> {
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;
    const PUSHES_LEN: bool = false;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter) -> Result<(), Error> {
        wr.write_nib_masked(BATCHED_SAMPLES)?;
        wr.align_byte();
        wr.write_raw_slice(self.0)
    }
}

/// Writes a `Series` encoded before (from a byte, as `to_ww_bytes` writes it) as a field: what a device writes
/// into a level's `sample_times` slot, a `Series<Second>` from its outbox.
pub struct SeriesRaw<'a>(pub &'a [u8]);

impl SerializeShrinkWrap for SeriesRaw<'_> {
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;
    const PUSHES_LEN: bool = false;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter) -> Result<(), Error> {
        wr.align_byte();
        wr.write_raw_slice(self.0)
    }
}

/// Owned [Batched], same bytes.
#[cfg(feature = "std")]
#[derive(Debug, Clone, PartialEq)]
pub enum BatchedOwned<T> {
    One(T),
    Samples(SeriesOwned<T>),
}

#[cfg(feature = "std")]
impl<T> BatchedOwned<T> {
    /// The samples with their device times: one with the update's `t` for [BatchedOwned::One], every item of
    /// [BatchedOwned::Samples] with its time from the update's `sample_times`. An update without `sample_times`
    /// next to `Samples`, or with a different number of times than samples, is malformed: an error.
    pub fn into_samples(
        self,
        t: Option<Second>,
        sample_times: Option<&[Second]>,
    ) -> Result<Vec<(T, Option<Second>)>, Error> {
        match self {
            BatchedOwned::One(value) => Ok(vec![(value, t)]),
            BatchedOwned::Samples(series) => {
                let items = series.into_inner();
                match sample_times {
                    Some(times) if times.len() == items.len() => Ok(items
                        .into_iter()
                        .zip(times)
                        .map(|(value, t)| (value, Some(*t)))
                        .collect()),
                    _ => Err(Error::MalformedSeries),
                }
            }
        }
    }
}

#[cfg(feature = "std")]
impl<T: SerializeShrinkWrapOwned> SerializeShrinkWrapOwned for BatchedOwned<T>
where
    T: for<'i> SeriesColumns<'i>,
{
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;

    fn ser_shrink_wrap_owned(&self, wr: &mut BufWriterOwned) -> Result<(), Error> {
        match self {
            BatchedOwned::One(value) => {
                wr.write_nib_masked(BATCHED_ONE)?;
                wr.write(value)
            }
            BatchedOwned::Samples(series) => {
                wr.write_nib_masked(BATCHED_SAMPLES)?;
                wr.align_byte();
                series.ser_shrink_wrap_owned(wr)
            }
        }
    }
}

#[cfg(feature = "std")]
impl<T: DeserializeShrinkWrapOwned> DeserializeShrinkWrapOwned for BatchedOwned<T>
where
    T: for<'i> SeriesColumns<'i>,
{
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;

    fn des_shrink_wrap_owned(rd: &mut BufReader<'_>) -> Result<Self, Error> {
        match rd.read_nib()?.value() {
            BATCHED_ONE => Ok(BatchedOwned::One(rd.read_owned()?)),
            BATCHED_SAMPLES => {
                rd.align_byte();
                Ok(BatchedOwned::Samples(SeriesOwned::des_shrink_wrap_owned(
                    rd,
                )?))
            }
            _ => Err(Error::EnumFutureVersionOrMalformedData),
        }
    }
}

/// Serialize an [EventKind::PropertyUpdate](crate::EventKind::PropertyUpdate) event of the level at `path` into
/// `scratch`: `sample_times` is the `Series<Second>` of the update's samples as encoded before (from a byte, as
/// `to_ww_bytes` writes it; API-39), `data` writes the level's properties (an `OptionAnyVec` by resource index) at the
/// start of the buffer it is given and returns their length. Same bytes as serializing the event with the data in
/// place.
pub fn ser_property_update_event<'a>(
    scratch: &'a mut [u8],
    path: &[ResourceIndex],
    t: Option<Second>,
    missed: Option<UNib32>,
    sample_times: Option<&[u8]>,
    data: impl FnOnce(&mut [u8]) -> Result<usize, Error>,
) -> Result<&'a [u8], Error> {
    use crate::EventKindDiscriminants;
    use crate::builder::{EventBuilder, EventKindBuilder};
    // the lengths the head pushed, written after the data: a few bytes
    let mut sizes = [0u8; 32];
    let (head_len, sizes_len) = {
        let mut wr = BufWriter::new(&mut *scratch);
        let event_builder = EventBuilder::new(0, &mut wr)?;
        let event_kind_builder = EventKindBuilder::new(&mut wr)?;
        wr.write(&RefVec::Slice { slice: path })?;
        t.ser_shrink_wrap(&mut wr)?;
        missed.ser_shrink_wrap(&mut wr)?;
        sample_times.map(SeriesRaw).ser_shrink_wrap(&mut wr)?;
        event_kind_builder.finish_with_kind(EventKindDiscriminants::PropertyUpdate, &mut wr);
        event_builder.finish(true, &mut wr);
        wr.align_byte();
        let head_len = wr.pos().0;
        let head = wr.finish_and_take()?;
        let pushed = &head[head_len..];
        sizes
            .get_mut(..pushed.len())
            .ok_or(Error::OutOfBoundsWriteRawSlice)?
            .copy_from_slice(pushed);
        (head_len, pushed.len())
    };
    let data_len = data(
        scratch
            .get_mut(head_len..)
            .ok_or(Error::OutOfBoundsWriteRawSlice)?,
    )?;
    let end = head_len + data_len + sizes_len;
    scratch
        .get_mut(head_len + data_len..end)
        .ok_or(Error::OutOfBoundsWriteRawSlice)?
        .copy_from_slice(&sizes[..sizes_len]);
    Ok(&scratch[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, EventKind, PathKind, Request, RequestKind};
    use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
    use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, UVlq32, UVlq32Backfill};
    use ww_si::ww_numeric::NumericValue;
    use ww_si::{Count, Prefix};

    const MICROS: Second = Second::from_parts(Prefix::Micro, NumericValue::U32(0x1234_5678));

    #[cfg(feature = "std")]
    #[test]
    fn by_path_modes_are_the_wire_modes() {
        use wire_weaver::observe::ObserveMode as ByPath;
        let (a, b) = (Micros::new(1_000), Micros::new(5));
        let modes = [
            ByPath::OnChange { min: a },
            ByPath::Periodic { every: a },
            ByPath::OnChangeOrBeat { min: a, max: b },
            ByPath::Samples {
                every: a,
                max_age: b,
            },
        ];
        for mode in modes {
            assert_eq!(ByPath::try_from(ObserveMode::from(mode)), Ok(mode));
        }
        assert_eq!(ByPath::try_from(ObserveMode::Off), Err(ObserveMode::Off));
    }

    #[test]
    fn request_round_trip() {
        let entries = [
            ObserveEntry {
                index: ResourceIndex::new(UNib32(0)),
                mode: ObserveMode::Periodic {
                    every: Micros::new(UNib32(40)),
                },
            },
            ObserveEntry {
                index: ResourceIndex::new(UNib32(3)),
                mode: ObserveMode::OnChangeOrBeat {
                    min: Micros::new(UNib32(1_000)),
                    max: Micros::new(UNib32(1_000_000)),
                },
            },
        ];
        let path = crate::resource_path([1]);
        let cfg = ObserveRequest {
            entries: RefVec::Slice { slice: &entries },
            patch: false,
            budget: Some(Budget::new(UNib32(20_000))),
        };
        let req = Request {
            seq: UVlq32Backfill(5),
            priority: crate::Priority::NORMAL.to_wire(),
            context: Default::default(),
            path_kind: PathKind::absolute(&path),
            kind: RequestKind::Observe {
                cfg: RefBox::new(&cfg),
            },
        };
        let mut buf = [0u8; 64];
        let b = req.to_ww_bytes(&mut buf).unwrap().to_vec();
        let back = Request::from_ww_bytes(&b).unwrap();
        let RequestKind::Observe { cfg } = back.kind else {
            panic!("{back:?}");
        };
        let cfg = cfg.read().unwrap();
        let back_entries: Vec<_> = cfg.entries.iter().map(|e| e.unwrap()).collect();
        assert_eq!(back_entries, entries);
        assert!(!cfg.patch);
        assert_eq!(cfg.budget, Some(Budget::new(UNib32(20_000))));
        // 5 of them are the seq placeholder, sent as 1 (Request::set_seq)
        assert_eq!(b.len(), 26, "{b:02x?}");
        // the bytes of the body as a plain `ObserveRequest`, from before it became a `RefBox` (SRV-54)
        assert_eq!(
            b,
            [
                128, 128, 128, 128, 5, 64, 25, 0, 40, 80, 2, 48, 56, 223, 24, 137, 156, 227, 6, 72,
                200, 244, 9, 66, 1, 161
            ],
            "{b:02x?}"
        );
    }

    #[test]
    fn granted_round_trip() {
        let entries = [ObserveEntry {
            index: ResourceIndex::new(UNib32(2)),
            mode: ObserveMode::OnChange {
                min: Micros::new(UNib32(100)),
            },
        }];
        let refused = [ObserveRefused {
            index: ResourceIndex::new(UNib32(7)),
            reason: ObserveRefusal::NotObservable,
        }];
        let granted = ObserveGranted {
            entries: RefVec::Slice { slice: &entries },
            refused: RefVec::Slice { slice: &refused },
            budget: Budget::new(UNib32(1000)),
        };
        let mut buf = [0u8; 64];
        let b = granted.to_ww_bytes(&mut buf).unwrap().to_vec();
        let back = ObserveGranted::from_ww_bytes(&b).unwrap();
        assert_eq!(back.entries.iter().next().unwrap().unwrap(), entries[0]);
        assert_eq!(back.refused.iter().next().unwrap().unwrap(), refused[0]);
        assert_eq!(back.budget, Budget::new(UNib32(1000)));
    }

    #[test]
    fn unknown_mode_is_read() {
        // a newer host's mode reads as Unknown, so the device can refuse just that entry
        let mut buf = [0u8; 16];
        let mode = ObserveMode::Unknown(9);
        let b = mode.to_ww_bytes(&mut buf).unwrap().to_vec();
        assert_eq!(
            ObserveMode::from_ww_bytes(&b).unwrap(),
            ObserveMode::Unknown(9)
        );
    }

    #[test]
    fn update_event_in_place() {
        let path = crate::resource_path([2]);
        let data = [0xaa, 0xbb, 0xcc];
        let times = times();
        let mut series_buf = [0u8; 64];
        let series = Series::new(&times)
            .to_ww_bytes(&mut series_buf)
            .unwrap()
            .to_vec();
        for (t, sample_times) in [
            (Some(MICROS), None),
            (None, Some(Series::new(&times))),
            (Some(MICROS), Some(Series::new(&times))),
        ] {
            let has_times = sample_times.is_some();
            let event = Event {
                seq: UVlq32(0),
                result: Ok(EventKind::PropertyUpdate {
                    path: RefVec::Slice { slice: &path },
                    t,
                    missed: Some(Count::new(UNib32(3))),
                    sample_times,
                    data: TailBytes(&data),
                }),
            };
            let mut buf = [0u8; 128];
            let expected = event.to_ww_bytes(&mut buf).unwrap().to_vec();

            let mut scratch = [0u8; 128];
            let built = ser_property_update_event(
                &mut scratch,
                &path,
                t,
                Some(UNib32(3)),
                has_times.then_some(&series[..]),
                |buf| {
                    buf[..3].copy_from_slice(&data);
                    Ok(3)
                },
            )
            .unwrap();
            assert_eq!(built, expected);
            let back = Event::from_ww_bytes(built).unwrap();
            let Ok(EventKind::PropertyUpdate {
                path: p,
                t: back_t,
                missed,
                sample_times,
                data: d,
            }) = back.result
            else {
                panic!("{back:?}");
            };
            assert_eq!(
                p.iter().next().unwrap().unwrap(),
                ResourceIndex::new(UNib32(2))
            );
            assert_eq!(back_t.is_some(), t.is_some());
            assert_eq!(missed, Some(Count::new(UNib32(3))));
            assert_eq!(
                sample_times.map(|s| s.iter().collect::<Vec<_>>()),
                has_times.then(|| times.clone())
            );
            assert_eq!(d.0, data);
        }
        // a buffer too small for the head or the data: an error, not a panic
        for len in [2, 12] {
            let mut scratch = vec![0u8; len];
            assert!(
                ser_property_update_event(&mut scratch, &path, None, None, Some(&series), |b| {
                    b.get_mut(..3)
                        .ok_or(Error::OutOfBoundsWriteRawSlice)?
                        .copy_from_slice(&data);
                    Ok(3)
                })
                .is_err()
            );
        }
    }

    #[test]
    fn samples_mode_round_trip() {
        let mode = ObserveMode::Samples {
            every: Micros::new(UNib32(0)),
            max_age: Micros::new(UNib32(20_000)),
        };
        let mut buf = [0u8; 16];
        let b = mode.to_ww_bytes(&mut buf).unwrap().to_vec();
        assert_eq!(ObserveMode::from_ww_bytes(&b).unwrap(), mode);
    }

    fn samples() -> Vec<u32> {
        (0..10u32).map(|i| 500 + i).collect()
    }

    fn times() -> Vec<Second> {
        (0..10u32).map(|i| Second::micro(1_000 + i * 40)).collect()
    }

    /// Both forms, borrowed and owned, same bytes; a decoded series is copied as it is.
    #[test]
    fn batched_round_trip() {
        let items = samples();
        let mut buf = [0u8; 128];
        for (borrowed, owned) in [
            (Batched::One(7u32), BatchedOwned::One(7u32)),
            (
                Batched::Samples(Series::new(&items)),
                BatchedOwned::Samples(items.clone().into()),
            ),
        ] {
            let b = borrowed.to_ww_bytes(&mut buf).unwrap().to_vec();
            assert_eq!(owned.to_ww_bytes_owned().unwrap(), b);
            assert_eq!(BatchedOwned::<u32>::from_ww_bytes_owned(&b).unwrap(), owned);
            let back = Batched::<u32>::from_ww_bytes(&b).unwrap();
            let mut again = [0u8; 128];
            assert_eq!(back.to_ww_bytes(&mut again).unwrap(), b);
        }
        // what a device writes: the same bytes
        let raw = Batched::Samples(Series::new(&items))
            .to_ww_bytes(&mut buf)
            .unwrap()
            .to_vec();
        let mut again = [0u8; 128];
        assert_eq!(
            BatchedOne(&7u32).to_ww_bytes(&mut again).unwrap(),
            Batched::One(7u32).to_ww_bytes(&mut buf).unwrap()
        );
        let series = Series::new(&items).to_ww_bytes(&mut buf).unwrap().to_vec();
        assert_eq!(BatchedRaw(&series).to_ww_bytes(&mut again).unwrap(), raw);
        // the tag nibble and its padding: one byte before the series
        let series = Series::new(&items).to_ww_bytes(&mut buf).unwrap().to_vec();
        let b = Batched::Samples(Series::new(&items))
            .to_ww_bytes(&mut buf)
            .unwrap()
            .to_vec();
        assert_eq!(b.len(), series.len() + 1);
        assert_eq!(&b[1..], series);
        assert!(BatchedOwned::<u32>::from_ww_bytes_owned(&[0x20]).is_err());
    }

    #[test]
    fn batched_samples_and_times() {
        let t = Second::micro(5u32);
        assert_eq!(
            BatchedOwned::One(3u32).into_samples(Some(t), None).unwrap(),
            vec![(3, Some(t))]
        );
        let batch = BatchedOwned::Samples(samples().into());
        let times = times();
        let got = batch.clone().into_samples(None, Some(&times)).unwrap();
        assert_eq!(got[9], (509, Some(Second::micro(1_360u32))));
        // device data: a batch without its times, or with as many, is malformed, not a panic
        assert!(batch.clone().into_samples(None, None).is_err());
        assert!(batch.into_samples(None, Some(&times[..9])).is_err());
    }

    /// The `sample_times` of an update as a device copies them from its outbox: the series' own bytes, from a byte.
    #[test]
    fn series_raw_is_the_series() {
        let times = times();
        let mut buf = [0u8; 128];
        let series = Series::new(&times).to_ww_bytes(&mut buf).unwrap().to_vec();
        let mut again = [0u8; 128];
        assert_eq!(SeriesRaw(&series).to_ww_bytes(&mut again).unwrap(), series);
    }

    /// Without a timestamp and nothing missed, an update of a level one deep costs 4 bytes plus its data.
    #[test]
    fn update_event_overhead() {
        let path = crate::resource_path([2]);
        let mut scratch = [0u8; 64];
        let built = ser_property_update_event(&mut scratch, &path, None, None, None, |buf| {
            buf[0] = 0xaa;
            Ok(1)
        })
        .unwrap();
        assert_eq!(built.len(), 4 + 1, "{built:02x?}");
    }
}
