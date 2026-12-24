//! Observed properties of a board: each has a cell in a `static` that holds its newest value.
//!
//! ```ignore
//! static ANGLE: Observed<Angle> = Observed::new();
//! static CURRENT: Samples<Current, 512> = Samples::new();
//! static ROUTES: [&dyn Route; 2] = [&ANGLE, &CURRENT];
//!
//! let mut angle = motor.observe_angle(&ANGLE, ObserveMode::OnChange { min: Micros::new(UNib32(1000)) })?;
//! let now = angle.changed().await?;
//! ```
//!
//! The board sends the properties of a level together, each value in the slot of its index. A route takes its own slot
//! of the update, with the level's [SlotReader] to pass the ones in front, and asks for its own property alone: the
//! `ObserveRequest` of one route leaves the settings of the others as they are (`patch`).
//!
//! The board has one setting per property and client. Two statics that observe the same property share it: the mode
//! asked for last counts, and dropping one stops both.

use core::cell::{Cell, RefCell};
use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::Poll;

use critical_section::Mutex;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::nib32::UNib32;
use wire_weaver::shrink_wrap::option_any_vec::{OptionAnyVec, OptionAnyVecIter};
use wire_weaver::shrink_wrap::series::{Series, SeriesColumns};
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    self, BufReader, BufWriter, DeserializeShrinkWrap, RefVec, SerializeShrinkWrap,
};
use ww_client_server::ResourceIndex;
use ww_client_server::builder::{RequestWriter, StreamKind};
use ww_client_server::observe::{
    Batched, ObserveEntry, ObserveGranted, ObserveMode, ObserveRefusal, ObserveRequest,
};
use ww_client_server::util::{Routed, RoutedKind};
use ww_client_server::ww_si::{Bytes, Count, Micros, Second, units};
use ww_link::WireVersion;

use super::error::Failure;
use super::lend::LendCell;
use super::ring::{Pushed, RECORD_HEAD_LEN, Reader, RecordRing, Writer};
use super::route::{Door, End, RouteEnd, RouteMessage, RoutePath, Ticket, sealed};
use super::{Caller, Route, RouteError};

/// Passes the slots of a level's update in front of the one with this index. The generator makes one per level: it
/// knows the types.
///
/// # Errors
///
/// When a slot isn't of its type.
pub type SlotReader = fn(&mut OptionAnyVecIter<'_>, until: u32) -> Result<(), shrink_wrap::Error>;

/// Takes the value out of the slot with this index, `None` when it is absent.
type ValueReader<T> =
    fn(&mut OptionAnyVecIter<'_>, index: u32) -> Result<Option<T>, shrink_wrap::Error>;

/// An observed property of an API, as a generated method names it.
pub struct Property<T> {
    index: u32,
    /// Of its level.
    slots: SlotReader,
    read: ValueReader<T>,
}

impl<T> Copy for Property<T> {}

impl<T> Clone for Property<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Observable> Property<T> {
    /// The property at `index` of its level.
    pub const fn new(index: u32, slots: SlotReader) -> Self {
        Self {
            index,
            slots,
            read: read_value::<T>,
        }
    }

    /// One declared `+batched`: its slot is a `Batched<T>`.
    pub const fn batched(index: u32, slots: SlotReader) -> Self
    where
        T: for<'i> SeriesColumns<'i> + 'static,
    {
        Self {
            index,
            slots,
            read: read_newest::<T>,
        }
    }
}

fn read_value<T: Observable>(
    slots: &mut OptionAnyVecIter<'_>,
    index: u32,
) -> Result<Option<T>, shrink_wrap::Error> {
    slots.read_slot::<T>(index)
}

/// Of a batch the last sample.
fn read_newest<T: Observable + for<'i> SeriesColumns<'i> + 'static>(
    slots: &mut OptionAnyVecIter<'_>,
    index: u32,
) -> Result<Option<T>, shrink_wrap::Error> {
    match slots.read_slot::<Batched<'_, T>>(index)? {
        None => Ok(None),
        Some(Batched::One(value)) => Ok(Some(value)),
        Some(Batched::Samples(samples)) => samples.try_iter().last().transpose(),
    }
}

/// What a route asks the board for, while it is open.
struct Asked<T> {
    property: Property<T>,
    mode: ObserveMode,
}

impl<T> Copy for Asked<T> {}

impl<T> Clone for Asked<T> {
    fn clone(&self) -> Self {
        *self
    }
}

/// The request of a route and its answer: what an [Observed] and [Samples] share.
struct Asking<T> {
    /// Of the task that has the route now.
    asked: Mutex<Cell<Option<Asked<T>>>>,
    /// Of the loop: the property in the last open. The next task can have asked for another one already.
    sent: Mutex<Cell<Option<Property<T>>>>,
    /// Why the board refused the last open.
    refused: Mutex<Cell<Option<ObserveRefused>>>,
}

impl<T> Asking<T> {
    const fn new() -> Self {
        Self {
            asked: Mutex::new(Cell::new(None)),
            sent: Mutex::new(Cell::new(None)),
            refused: Mutex::new(Cell::new(None)),
        }
    }

    /// For the `prepare` of [Door::open].
    fn ask(&self, property: Property<T>, mode: ObserveMode) {
        let asked = Asked { property, mode };
        critical_section::with(|cs| self.asked.borrow(cs).set(Some(asked)));
    }

    fn sent(&self) -> Option<Property<T>> {
        critical_section::with(|cs| self.sent.borrow(cs).get())
    }

    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        let asked = critical_section::with(|cs| {
            let asked = self.asked.borrow(cs).get();
            self.sent.borrow(cs).set(asked.map(|asked| asked.property));
            self.refused.borrow(cs).set(None);
            asked
        });
        let asked = asked.expect("a route is wanted after its task asked");
        write_request(out, seq, path, asked.property.index, asked.mode)
    }

    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        let sent = self.sent().expect("a route is closed after its open");
        write_request(out, 0, path, sent.index, ObserveMode::Off)
    }

    fn opened(&self, value: &[u8]) -> Result<(), RouteEnd> {
        let Some(property) = self.sent() else {
            return Ok(());
        };
        let Some(refusal) = refusal_of(property.index, value)? else {
            return Ok(());
        };
        critical_section::with(|cs| self.refused.borrow(cs).set(Some(refusal.into())));
        Err(RouteEnd(End::Own))
    }
}

/// Asks for one property and leaves the others of its level as they are.
#[inline(never)]
fn write_request(
    out: &mut [u8],
    seq: u32,
    path: &[ResourceIndex],
    index: u32,
    mode: ObserveMode,
) -> Result<usize, shrink_wrap::Error> {
    let entries = [ObserveEntry {
        index: ResourceIndex::new(UNib32(index)),
        mode,
    }];
    let request = ObserveRequest {
        entries: RefVec::Slice { slice: &entries },
        patch: true,
        budget: None,
    };
    let mut wr = RequestWriter::to_stream(out, seq, Priority::NORMAL, path, &StreamKind::Observe)?;
    // written in place: a copy of its bytes would lose the lengths of its lists
    wr.data().write(&request)?;
    Ok(wr.finish()?.len())
}

/// Why the board refused the property at `index`, from its `ObserveGranted`.
#[inline(never)]
fn refusal_of(index: u32, granted: &[u8]) -> Result<Option<ObserveRefusal>, shrink_wrap::Error> {
    let granted = ObserveGranted::from_ww_bytes(granted)?;
    for refused in granted.refused.iter() {
        let refused = refused?;
        if refused.index.get().0 == index {
            return Ok(Some(refused.reason));
        }
    }
    Ok(None)
}

/// Why a route gives nothing more, with the board's refusal of the property.
fn ended(end: RouteError, refused: &Mutex<Cell<Option<ObserveRefused>>>) -> ObserveError {
    let refused = critical_section::with(|cs| refused.borrow(cs).get());
    match (end, refused) {
        (RouteError::Own, Some(refused)) => ObserveError::Refused(refused),
        (end, _) => ObserveError::Ended(end),
    }
}

/// A `PropertyUpdate` of a level.
struct Update<'i> {
    /// When the values were taken.
    t: Option<Second>,
    /// How many sends and samples of the level the board dropped before it.
    missed: u32,
    /// Of the samples in it.
    times: Option<Series<'i, Second>>,
    slots: OptionAnyVecIter<'i>,
}

impl<'i> Update<'i> {
    /// `None` for an event of another kind.
    #[inline(never)]
    fn read(event: &mut Routed<'i>) -> Result<Option<Self>, shrink_wrap::Error> {
        if event.kind != RoutedKind::Update {
            return Ok(None);
        }
        let t = event.rest.read::<Option<Second>>()?;
        let missed = event
            .rest
            .read::<Option<Count<units::Event, UNib32>>>()?
            .map_or(0, |missed| missed.get().0);
        let times = event.rest.read::<Option<Series<'i, Second>>>()?;
        let values = event.rest.read::<TailBytes<'i>>()?;
        Ok(Some(Self {
            t,
            missed,
            times,
            slots: OptionAnyVec::new(values.0)?.iter(),
        }))
    }
}

/// A property that is observed, for a `static`. It keeps the newest value: a slow task sees that one, never old ones.
///
/// - Its loop has it in its list: [PeerLink::with_routes](super::PeerLink::with_routes).
/// - The generated method opens it, for one task at a time. Dropping the [Watch] stops it.
///
/// After a lost link the loop asks for it again, and the board sends its value then. Until then the value here can be
/// old, see [Watch::is_open]. A task that opens it again starts without a value: it never gets the one that the task
/// before left.
pub struct Observed<T> {
    door: Door,
    asking: Asking<T>,
    value: Mutex<RefCell<Newest<T>>>,
}

/// The value of an [Observed].
struct Newest<T> {
    value: Option<T>,
    /// Whether the task saw it.
    is_seen: bool,
    /// Changes with every task that opens the route.
    epoch: u16,
    /// The epoch that the board has it open for: a value for the task before is dropped.
    opened: u16,
}

impl<T> Observed<T> {
    /// A property that isn't observed.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self {
            door: Door::new(),
            asking: Asking::new(),
            value: Mutex::new(RefCell::new(Newest {
                value: None,
                is_seen: false,
                epoch: 0,
                opened: 0,
            })),
        }
    }

    /// Forgets the value, for a new task.
    fn renew(&self) {
        let old = critical_section::with(|cs| {
            let mut newest = self.value.borrow_ref_mut(cs);
            newest.epoch = newest.epoch.wrapping_add(1);
            newest.is_seen = false;
            newest.value.take()
        });
        // out here: that can run a destructor
        drop(old);
    }

    /// Keeps `value` in place of the one before.
    fn put(&self, value: T) {
        let old = critical_section::with(|cs| {
            let mut newest = self.value.borrow_ref_mut(cs);
            if newest.opened != newest.epoch {
                return Some(value);
            }
            newest.is_seen = false;
            newest.value.replace(value)
        });
        drop(old);
    }
}

impl<T: Clone> Observed<T> {
    /// The value, if the task didn't see it yet.
    fn unseen(&self) -> Option<T> {
        critical_section::with(|cs| {
            let mut newest = self.value.borrow_ref_mut(cs);
            if newest.is_seen {
                return None;
            }
            let value = newest.value.clone();
            newest.is_seen = value.is_some();
            value
        })
    }
}

/// A type an observed property can have: a value that borrows nothing.
pub trait Observable:
    Clone + Send + SerializeShrinkWrap + for<'i> DeserializeShrinkWrap<'i>
{
}

impl<T> Observable for T where
    T: Clone + Send + SerializeShrinkWrap + for<'i> DeserializeShrinkWrap<'i>
{
}

impl<T> sealed::Sealed for Observed<T> {}

impl<T: Observable> Route for Observed<T> {
    fn door(&self) -> &Door {
        &self.door
    }

    /// `StreamKind::Observe` to the level, with an `ObserveRequest` of one entry, `patch` and no budget.
    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.asking.write_open(seq, path, out)
    }

    /// `value` is an `ObserveGranted`: a refusal of this index ends the route.
    fn opened(&self, _now: u64, value: &[u8]) -> Result<(), RouteEnd> {
        critical_section::with(|cs| {
            let mut newest = self.value.borrow_ref_mut(cs);
            newest.opened = newest.epoch;
        });
        self.asking.opened(value)
    }

    /// As the open, with `ObserveMode::Off`.
    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.asking.write_close(path, out)
    }

    /// The value stays: [Watch::is_open] says that it can be old. The loop has nothing of its own to forget.
    fn lost(&self, _is_kept: bool) {}

    /// Takes the slot out of a `PropertyUpdate`; of a batched one the last sample. An update without it is fine.
    fn receive(&self, _now: u64, event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        let Some(property) = self.asking.sent() else {
            return Ok(());
        };
        let Some(mut update) = Update::read(event)? else {
            return Ok(());
        };
        (property.slots)(&mut update.slots, property.index)?;
        if let Some(value) = (property.read)(&mut update.slots, property.index)? {
            self.put(value);
            self.door.wake();
        }
        Ok(())
    }

    fn has_work(&self) -> bool {
        false
    }

    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        None
    }

    fn poll_timeout(&self) -> Option<u64> {
        None
    }
}

/// Why an observed property gives no value.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ObserveError {
    /// The board doesn't send this property that way.
    Refused(ObserveRefused),
    /// It isn't observed anymore.
    Ended(RouteError),
}

/// Why the board doesn't observe a property.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ObserveRefused {
    /// It has no such property, or one that can't be observed: an older board.
    NotObservable,
    /// Not in this mode.
    Mode,
    /// For a reason this client doesn't know.
    Other,
}

impl From<ObserveRefusal> for ObserveRefused {
    fn from(refusal: ObserveRefusal) -> Self {
        match refusal {
            ObserveRefusal::NoSuchIndex | ObserveRefusal::NotObservable => Self::NotObservable,
            ObserveRefusal::ModeNotSupported => Self::Mode,
            _ => Self::Other,
        }
    }
}

/// The task's side of an [Observed] property. Dropping it stops the board from sending it.
pub struct Watch<'p, T> {
    observed: &'p Observed<T>,
    ticket: Ticket<'p>,
}

impl<T: Observable> Watch<'_, T> {
    /// Waits for a value that wasn't returned yet, and returns the newest one.
    ///
    /// The board sends the value once when it is observed, also after a reconnect: that one can be the same again.
    /// The future can be dropped at any time.
    ///
    /// # Errors
    ///
    /// See [ObserveError]; every further call returns the same.
    pub async fn changed(&mut self) -> Result<T, ObserveError> {
        poll_fn(|cx| {
            self.ticket.park(cx);
            // the value before the end: what was received is given out first
            let end = self.ticket.end();
            if let Some(value) = self.observed.unseen() {
                return Poll::Ready(Ok(value));
            }
            end.map_or(Poll::Pending, |end| {
                Poll::Ready(Err(ended(end, &self.observed.asking.refused)))
            })
        })
        .await
    }

    /// The newest value, `None` before the first one since the property was opened.
    ///
    /// It can be old while [is_open](Self::is_open) is `false`. After a reconnect that is `true` again a moment before
    /// the board's value comes.
    pub fn latest(&self) -> Option<T> {
        critical_section::with(|cs| self.observed.value.borrow_ref(cs).value.clone())
    }

    /// Whether the board sends the property: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }
}

/// Bytes of the longest sample with its time.
const SAMPLE_LEN_MAX: usize = 64;

/// Every sample of a property declared `+batched`, for a `static`: they wait in `BYTES` bytes for the task, each with
/// its time and 3 bytes more. A full ring drops the newest samples and counts them.
///
/// Used as an [Observed], with [ObserveMode::Samples]. After a lost link the loop asks for them again. Samples that
/// were lost on the way or taken without a link are not counted: their times show the gap.
///
/// A sample is at most 64 bytes long, with its time, and fits into the ring. A longer one ends the route with
/// [CallError::TooLong].
///
/// [CallError::TooLong]: super::CallError::TooLong
pub struct Samples<T, const BYTES: usize> {
    door: Door,
    asking: Asking<T>,
    /// A record per sample: its time and value, or how many are missing here.
    records: RecordRing<[u8; BYTES]>,
    /// Of the loop.
    state: LendCell<SampleState>,
}

/// What the loop keeps of [Samples].
struct SampleState {
    /// Of the reader the board has it open for.
    epoch: u16,
    /// Samples dropped since the last record.
    missed: u32,
}

impl<T, const BYTES: usize> Samples<T, BYTES> {
    /// A property that isn't observed.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self {
            door: Door::new(),
            asking: Asking::new(),
            records: RecordRing::new(),
            state: LendCell::new(SampleState {
                epoch: 0,
                missed: 0,
            }),
        }
    }
}

/// What a record of the ring is: its first byte.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Tag {
    /// The serialized time and value of a sample.
    Sample,
    /// How many samples are missing here, a `u32` in little endian.
    Missed,
}

/// The loop's side of the ring of [Samples].
struct Records<'r> {
    writer: Writer<'r>,
    state: &'r mut SampleState,
    /// Bytes of the longest sample.
    len_max: usize,
}

impl Records<'_> {
    fn push(&mut self, tag: Tag, content: &[u8]) -> Pushed {
        self.writer.push(self.state.epoch, &[&[tag as u8], content])
    }

    /// Adds `count` samples that the board dropped.
    fn missed(&mut self, count: u32) {
        self.state.missed = self.state.missed.saturating_add(count);
        self.tell_missed();
    }

    /// Whether everything missing is in the ring.
    fn tell_missed(&mut self) -> bool {
        let missed = self.state.missed;
        let is_told = missed == 0 || self.push(Tag::Missed, &missed.to_le_bytes()) != Pushed::Full;
        if is_told {
            self.state.missed = 0;
        }
        is_told
    }

    /// Adds a serialized sample, behind what is missing before it. Without room it is dropped and counted.
    fn sample(&mut self, sample: &[u8]) -> Pushed {
        let pushed = if self.tell_missed() {
            self.push(Tag::Sample, sample)
        } else {
            Pushed::Full
        };
        if pushed == Pushed::Full {
            self.state.missed = self.state.missed.saturating_add(1);
        }
        pushed
    }

    /// Adds `value`, taken at `t`.
    fn value<T: SerializeShrinkWrap>(
        &mut self,
        t: Option<Second>,
        value: &T,
    ) -> Result<(), RouteEnd> {
        let mut buf = [0; SAMPLE_LEN_MAX];
        // it was just read, so the one thing that can fail is the room for it
        let pushed = match write_sample(&mut buf, t, value) {
            Ok(sample) => self.sample(sample),
            Err(_) => Pushed::TooLong,
        };
        if pushed == Pushed::TooLong {
            return Err(RouteEnd(End::Failed(Failure::TooLong {
                len: None,
                max: Bytes::new(u32::try_from(self.len_max).unwrap_or(u32::MAX)),
            })));
        }
        Ok(())
    }
}

fn write_sample<'b, T: SerializeShrinkWrap>(
    buf: &'b mut [u8],
    t: Option<Second>,
    value: &T,
) -> Result<&'b [u8], shrink_wrap::Error> {
    let mut wr = BufWriter::new(buf);
    wr.write(&t)?;
    wr.write(value)?;
    wr.finish_and_take()
}

impl<T, const BYTES: usize> sealed::Sealed for Samples<T, BYTES> {}

/// The same messages as of an [Observed].
impl<T: Observable + for<'i> SeriesColumns<'i>, const BYTES: usize> Route for Samples<T, BYTES> {
    fn door(&self) -> &Door {
        &self.door
    }

    fn write_open(
        &self,
        seq: u32,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.asking.write_open(seq, path, out)
    }

    fn opened(&self, _now: u64, value: &[u8]) -> Result<(), RouteEnd> {
        let ring: &RecordRing = &self.records;
        if let Some(mut state) = self.state.lend() {
            state.epoch = ring.epoch();
        }
        self.asking.opened(value)
    }

    fn write_close(
        &self,
        path: &[ResourceIndex],
        out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        self.asking.write_close(path, out)
    }

    /// The samples in the ring stay for the task.
    fn lost(&self, is_kept: bool) {
        if !is_kept && let Some(mut state) = self.state.lend() {
            state.missed = 0;
        }
    }

    /// Splits a batch into samples with their times, from the update's `sample_times`; a batch with another number of
    /// times than samples is malformed. The board's `missed` counts too.
    fn receive(&self, _now: u64, event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        let Some(property) = self.asking.sent() else {
            return Ok(());
        };
        let Some(mut update) = Update::read(event)? else {
            return Ok(());
        };
        (property.slots)(&mut update.slots, property.index)?;
        let batch = update.slots.read_slot::<Batched<'_, T>>(property.index)?;
        let ring: &RecordRing = &self.records;
        let (Some(mut state), Some(writer)) = (self.state.lend(), ring.writer()) else {
            return Ok(());
        };
        let mut records = Records {
            writer,
            state: &mut state,
            len_max: SAMPLE_LEN_MAX.min(BYTES.saturating_sub(RECORD_HEAD_LEN + 1)),
        };
        records.missed(update.missed);
        let added = add(&mut records, batch, update.t, update.times);
        self.door.wake();
        added
    }

    fn has_work(&self) -> bool {
        false
    }

    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        None
    }

    fn poll_timeout(&self) -> Option<u64> {
        None
    }
}

/// Puts the samples of `batch` into the ring.
fn add<'i, T: Observable + SeriesColumns<'i>>(
    records: &mut Records<'_>,
    batch: Option<Batched<'i, T>>,
    t: Option<Second>,
    times: Option<Series<'i, Second>>,
) -> Result<(), RouteEnd> {
    let samples = match batch {
        None => return Ok(()),
        Some(Batched::One(value)) => return records.value(t, &value),
        Some(Batched::Samples(samples)) => samples,
    };
    let times = times
        .filter(|times| times.len() == samples.len())
        .ok_or(shrink_wrap::Error::MalformedSeries)?;
    for (value, t) in samples.try_iter().zip(times.try_iter()) {
        records.value(Some(t?), &value?)?;
    }
    Ok(())
}

/// One sample of a property.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Sample<T> {
    /// What it was.
    pub value: T,
    /// When, on the board's clock; `None` when the board doesn't say.
    pub t: Option<Second>,
}

/// Why [SampleReader::next] has no sample.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SampleError {
    /// This many samples are missing here, dropped by the full ring or by the board. The next call goes on after them.
    ///
    /// The board counts per level: what it dropped of the level's other observed properties is in it too.
    Missed(u32),
    /// There are no more samples.
    Ended(ObserveError),
}

/// The task's side of [Samples]. Dropping it stops the board from sending them.
pub struct SampleReader<'p, T> {
    /// In front of `ticket`: dropped first, so that the next reader finds the ring free.
    records: Reader<'p>,
    ticket: Ticket<'p>,
    refused: &'p Mutex<Cell<Option<ObserveRefused>>>,
    sample: PhantomData<fn() -> T>,
}

/// Reads a record of the ring; the loop wrote it.
fn read_record<T: Observable>(
    record: &[u8],
) -> Result<Result<Sample<T>, SampleError>, shrink_wrap::Error> {
    let mut rd = BufReader::new(record);
    if rd.read_u8()? == Tag::Missed as u8 {
        return Ok(Err(SampleError::Missed(rd.read_u32()?)));
    }
    // the content was serialized by itself
    let mut rd = BufReader::new(record.get(1..).unwrap_or(&[]));
    let t = rd.read()?;
    let value = rd.read()?;
    Ok(Ok(Sample { value, t }))
}

impl<T: Observable> SampleReader<'_, T> {
    /// Waits for the next sample. The future can be dropped at any time: no sample is lost.
    ///
    /// # Errors
    ///
    /// See [SampleError].
    pub async fn next(&mut self) -> Result<Sample<T>, SampleError> {
        let read = poll_fn(|cx| {
            self.ticket.park(cx);
            // records before the end: what was received is given out first
            let end = self.ticket.end();
            if let Some(record) = self.records.record(0) {
                return Poll::Ready(Ok(read_record(record)));
            }
            end.map_or(Poll::Pending, |end| Poll::Ready(Err(end)))
        })
        .await
        .map_err(|end| SampleError::Ended(ended(end, self.refused)))?;
        self.records.pop();
        // a value that doesn't read what it wrote
        read.unwrap_or(Err(SampleError::Missed(1)))
    }

    /// Whether the board sends them: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }
}

impl<'p, C> Caller<'p, C> {
    /// Observes `property` of the level at `path`; generated methods call this. The loop asks the board, and again
    /// after a reconnect.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task watches it.
    pub fn observe<T: Observable, const N: usize>(
        self,
        observed: &'p Observed<T>,
        path: [ResourceIndex; N],
        since: Option<WireVersion>,
        property: Property<T>,
        mode: ObserveMode,
    ) -> Result<Watch<'p, T>, RouteError> {
        let ticket = observed
            .door
            .open(self.pool, RoutePath::new(path), since, || {
                observed.asking.ask(property, mode);
                observed.renew();
                Ok(())
            })?;
        Ok(Watch { observed, ticket })
    }

    /// Takes every sample of `property`, one per `every` (0 for all), at most `max_age` late.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task takes them.
    pub fn sample<T, const N: usize, const BYTES: usize>(
        self,
        samples: &'p Samples<T, BYTES>,
        path: [ResourceIndex; N],
        since: Option<WireVersion>,
        property: Property<T>,
        every: Micros<UNib32>,
        max_age: Micros<UNib32>,
    ) -> Result<SampleReader<'p, T>, RouteError>
    where
        T: Observable + for<'i> SeriesColumns<'i>,
    {
        let ring: &RecordRing = &samples.records;
        let mut reader = None;
        let ticket = samples
            .door
            .open(self.pool, RoutePath::new(path), since, || {
                let mut records = ring.reader().ok_or(RouteError::InUse)?;
                records.restart();
                samples
                    .asking
                    .ask(property, ObserveMode::Samples { every, max_age });
                reader = Some(records);
                Ok(())
            })?;
        Ok(SampleReader {
            records: reader.ok_or(RouteError::InUse)?,
            ticket,
            refused: &samples.asking.refused,
            sample: PhantomData,
        })
    }
}

#[cfg(test)]
mod tests;
