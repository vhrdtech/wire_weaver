//! Holds on a trait level (SRV-118): a program tells the device that it is in charge of a level, and the device takes
//! the level to its safe state when that program goes away.
//!
//! [ExtendedKind::Hold] carries a [HoldOp] to the path of a level the API declares with
//! `#[lifecycle(hold = ..)]`. The holder draws a random [HoldToken] and names it in everything it asks later, so a
//! hold belongs to the program and not to its connection: it goes on over a new one. The device counts the time since
//! the last sign of life itself.
//!
//! Every answer is an [EventKind::Value](crate::EventKind::Value) holding the type its [HoldOp] names, or an error
//! at one of the `HOLD_*` sites of [err_seq].

#[cfg(feature = "lifecycle")]
use wire_weaver::Priority;
use wire_weaver::prelude::*;
#[cfg(feature = "lifecycle")]
use wire_weaver::shrink_wrap::RefBox;
use wire_weaver::shrink_wrap::{BufWriter, UNib32, UVlq32};
use ww_error::{CommonError, Detail};
pub use ww_si::Millis;
use ww_si::units::Item;
use ww_si::{Fixed, Index, prefix::One};

#[cfg(feature = "std")]
use crate::ErrorOwned;
#[cfg(feature = "lifecycle")]
use crate::builder::write_head;
use crate::builder::{EventBuilder, EventKindBuilder};
#[cfg(feature = "lifecycle")]
use crate::extended::{EXTENDED_DISCRIMINANT, ExtendedKind};
use crate::{Error, ErrorKind, EventKindDiscriminants, ResourceIndex, err_seq};

/// Bytes a device keeps of a holder's name, a longer one is cut at a character.
pub const HOLDER_NAME_LEN_MAX: usize = 16;

/// Entries of [ValuesKept::refused] and of [HoldRecord::failed], each at most. `more` counts the ones past it.
pub const HELD_ERRORS_MAX: usize = 8;

/// The shortest hold time a device grants: a shorter one asked for becomes this one.
pub const HOLD_TIME_MIN: Millis<u32> = Millis::new(10);

/// A count of writes or errors.
pub type ItemCount = Fixed<Item, One, UNib32>;

/// The secret of one program for all its holds on a device: 64 random bits it drew. Who has it can feed and end them.
///
/// The device compares tokens to tell the holder from another program. The path of a request says which hold it is
/// about: a feed or an end is for the hold at that level alone.
///
/// `Debug` doesn't show it. Never log it, print it or list it.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, PartialEq, Eq),
    transparent
)]
pub struct HoldToken(u64);

impl HoldToken {
    /// A token from 64 random bits.
    pub const fn from_random(bits: u64) -> Self {
        HoldToken(bits)
    }
}

impl core::fmt::Debug for HoldToken {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HoldToken(..)")
    }
}

/// What a program asks of the hold on a level. A device refuses an operation it doesn't know.
///
/// `final_structure`: it is the end of a request, whose own length bounds it. A new need is a new operation,
/// never a field of one that exists.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum HoldOp<'i> {
    /// Take the hold. Answered with [HoldGranted], or with [CommonError::InUse] and the holder's name while a hold
    /// with another token is open at the level, above it or under it. Holds with the same token stand side by side. A
    /// holder asking again for the same level gets its hold back, with the new time.
    Take {
        token: HoldToken,
        /// How long the device waits for a sign of life. `None` takes the author's time. A shorter one is always
        /// granted (from [HOLD_TIME_MIN]), a longer one is cut to the level's `time_max`, or to `time` without one.
        time: Option<Millis<UNib32>>,
        /// Name of the program, shown to others. The device keeps [HOLDER_NAME_LEN_MAX] bytes.
        who: &'i str,
    },
    /// A sign of life. Answered with [HoldState].
    Feed { token: HoldToken },
    /// Replace the holder's own values for the loss of the host: property writes at or under the level, never calls.
    /// Answered with [ValuesKept]. An empty list takes them back.
    ///
    /// The device applies them in the order of the list, so a host that wants the last written undone first puts it
    /// first. The declared safe values are written after them and win. Each value is encoded in the property's own
    /// type, without a unit or a type beside it, and the device decodes it before it keeps it.
    Values {
        token: HoldToken,
        writes: RefVec<'i, HeldWrite<'i>>,
    },
    /// End the hold. Answered with [HoldState]. A hub sends [HoldEnd::Lost] for a program whose socket closed.
    End { token: HoldToken, how: HoldEnd },
    /// What the level does at each event and who holds it. Answered with [HoldDescription], to anybody.
    Describe,
    /// An operation of a newer version, with its discriminant.
    #[future_version]
    Unknown(u32),
}

/// How a hold ends.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq),
    ww_repr = nib
)]
pub enum HoldEnd {
    /// The program is done and says so.
    Closed,
    /// The program is gone.
    Lost,
    /// Keep the outputs as they are, nobody watches from here on. Refused at [HOLD_LEAVE](err_seq::HOLD_LEAVE) where
    /// a hold is required and running without a host isn't allowed.
    Leave,
}

/// One property write the device keeps for its holder.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct HeldWrite<'i> {
    /// Path of the property, from the level that is held.
    pub path: RefVec<'i, ResourceIndex>,
    /// The value, serialized as in a plain write.
    pub value: RefVec<'i, u8>,
}

/// Answer to [HoldOp::Take].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct HoldGranted {
    /// The hold time in force. A holder sends a sign of life every quarter of it, so two in a row may be lost.
    pub time: Millis<UNib32>,
}

/// Answer to [HoldOp::Feed] and [HoldOp::End].
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), ww_repr = nib)]
pub enum HoldState<'i> {
    /// The hold is open and its time starts again.
    Held,
    /// The hold of this token ended: when, why and what the device did.
    Ended { record: HoldRecord<'i> },
    /// The device knows no hold with this token: it never had one, restarted since, or another program took it.
    NotHeld,
}

/// Answer to [HoldOp::Values].
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct ValuesKept<'i> {
    /// Writes the device keeps now, the ones not listed in `refused`.
    pub kept: ItemCount,
    /// The writes it didn't keep, [HELD_ERRORS_MAX] at most, in the order of the list.
    pub refused: RefVec<'i, RefusedWrite<'i>>,
    /// Writes refused beyond the ones in `refused`.
    pub more: ItemCount,
}

/// A write of [HoldOp::Values] the device didn't keep.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct RefusedWrite<'i> {
    /// Its place in the list.
    pub index: Index<Item, UNib32>,
    /// Why: as the plain write would answer, or [ErrorKind::Overloaded] at [HOLD_VALUES_FULL](
    /// err_seq::HOLD_VALUES_FULL) when the device has no room for it.
    pub error: Error<'i>,
}

/// What brought a level to its safe state.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq),
    ww_repr = nib
)]
pub enum HoldEvent {
    /// The holder ended its hold.
    Closed,
    /// No sign of life within the hold time, or a hub said the holder is gone.
    Lost,
    /// The holder left the outputs on: nothing was written.
    Left,
    /// The device was about to restart, take an update or lose its power.
    GoingDown,
    /// The device started.
    Start,
}

/// How far the device came with an action.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq),
    ww_repr = nib
)]
pub enum HoldProgress {
    /// Not finished: a step runs or values wait to be written.
    Acting,
    /// The steps ran and the values were written, except the ones in [HoldRecord::failed].
    Done,
    /// A step failed. The values were written all the same.
    StepFailed,
    /// The steps took longer than their limit. The values were written all the same.
    StepLate,
}

/// The last action of a level: when it happened, why, and which writes failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct HoldRecord<'i> {
    pub event: HoldEvent,
    /// Name of the program that held the level, empty when none did.
    pub who: &'i str,
    /// Time since the event.
    pub ago: Millis<UVlq32>,
    pub progress: HoldProgress,
    /// The writes that failed, [HELD_ERRORS_MAX] at most, in the order they were tried.
    pub failed: RefVec<'i, FailedWrite<'i>>,
    /// Failed writes beyond the ones in `failed`.
    pub more: ItemCount,
}

/// A safe value the device could not write.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct FailedWrite<'i> {
    /// Path of the property, from the level.
    pub path: RefVec<'i, ResourceIndex>,
    /// `true`: a value the API declares. `false`: one of the holder's own.
    pub declared: bool,
    /// The property handler's answer.
    pub error: Error<'i>,
}

/// Whether a level goes to its safe state when its holder is lost.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq),
    ww_repr = nib
)]
pub enum WithoutHost {
    /// It goes to its safe state.
    Stop,
    /// It keeps its outputs: a person chose so, where the author allows it.
    KeepGoing,
}

/// The terms of a hold on a level.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct HoldTerms {
    /// The level refuses actuating calls and writes without a hold.
    pub required: bool,
    /// The author allows running without a host.
    pub keep_going: bool,
    /// The hold time a program gets that asks for none.
    pub time: Millis<UNib32>,
    /// The longest hold time a program can ask for.
    pub time_max: Millis<UNib32>,
    /// What applies when the holder is lost.
    pub without_host: WithoutHost,
}

/// A safe value the API declares.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct SafeWrite<'i> {
    /// The event it is written at, [HoldEvent::Left] never.
    pub event: HoldEvent,
    /// Path of the property, from the level.
    pub path: RefVec<'i, ResourceIndex>,
    /// The value, serialized as in a plain write.
    pub value: RefVec<'i, u8>,
}

/// Answer to [HoldOp::Describe].
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
pub struct HoldDescription<'i> {
    /// `None`: the level has safe values, but can't be held.
    pub terms: Option<HoldTerms>,
    /// Name of the program that holds it now.
    pub holder: Option<&'i str>,
    /// The last action since the device started, `None` before the first.
    pub last: Option<HoldRecord<'i>>,
    /// The declared values of the level itself, by event.
    pub values: RefVec<'i, SafeWrite<'i>>,
}

/// Why a device refuses a [HoldOp], or a request for a level that is held or must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldRefusal<'i> {
    /// The level declares no hold, or the operation is one this device doesn't know.
    NotSupported,
    /// Another program has the hold, or the level is on its way to its safe state after this one.
    InUse { by: &'i str },
    /// [HoldEnd::Leave] where the level must not run without a host.
    LeaveNotAllowed,
    /// The level needs a hold for this request and has none.
    Required,
}

impl<'i> HoldRefusal<'i> {
    /// The error of the answer.
    pub fn error(self) -> Error<'i> {
        let common = |site, e| Error::new(site, ErrorKind::Common(e));
        match self {
            HoldRefusal::NotSupported => Error::not_supported(err_seq::HOLD_LEVEL),
            HoldRefusal::InUse { by } => {
                let by = Detail::text(by);
                common(err_seq::HOLD_IN_USE, CommonError::InUse { by })
            }
            HoldRefusal::LeaveNotAllowed => {
                let reason = Detail::text("must not run without a host");
                common(err_seq::HOLD_LEAVE, CommonError::Refused { reason })
            }
            HoldRefusal::Required => crate::needs_hold(),
        }
    }
}

/// `who` cut to [HOLDER_NAME_LEN_MAX] bytes, at a character.
pub fn holder_name(who: &str) -> &str {
    let mut len = who.len().min(HOLDER_NAME_LEN_MAX);
    // `get` and not an index: the panic of a string slice links `core::fmt` and its Unicode tables
    loop {
        match who.get(..len) {
            Some(name) => return name,
            None => len = len.saturating_sub(1),
        }
    }
}

/// Writes a [ExtendedKind::Hold] for the level at the absolute `path` into `buf`: the bytes
/// of the [Request](crate::Request), without linking its serializer.
///
/// # Errors
///
/// When it doesn't fit `buf`.
#[cfg(feature = "lifecycle")]
pub fn write_hold<'b>(
    buf: &'b mut [u8],
    seq: u32,
    priority: Priority,
    path: &[ResourceIndex],
    op: &HoldOp<'_>,
) -> Result<&'b [u8], ShrinkWrapError> {
    let mut wr = BufWriter::new(buf);
    write_head(&mut wr, seq, priority, path, EXTENDED_DISCRIMINANT as u8)?;
    let op = ExtendedKind::Hold { op: op.clone() };
    wr.write(&RefBox::new(&op))?;
    wr.finish_and_take()
}

/// The answer of a [HoldOp]: an [EventKind::Value](crate::EventKind::Value) with `answer`, nothing when `seq` is 0.
///
/// # Errors
///
/// When it doesn't fit `scratch`.
pub fn ser_answer<'a, T: SerializeShrinkWrap>(
    scratch: &'a mut [u8],
    seq: u32,
    answer: &T,
) -> Result<&'a [u8], ShrinkWrapError> {
    if seq == 0 {
        return Ok(&[]);
    }
    let mut wr = BufWriter::new(scratch);
    let event_builder = EventBuilder::new(seq, &mut wr)?;
    let kind_builder = EventKindBuilder::new(&mut wr)?;
    wr.align_byte();
    let data_at = wr.rev_len_pos();
    answer.ser_shrink_wrap(&mut wr)?;
    // the lengths inside the answer end it
    let newest = wr.rev_len_pos();
    wr.encode_len_fifo(newest, data_at)?;
    wr.align_byte();
    kind_builder.finish_with_kind(EventKindDiscriminants::Value, &mut wr);
    event_builder.finish(true, &mut wr);
    wr.finish_and_take()
}

#[cfg(feature = "std")]
mod owned {
    use super::*;

    fn items<'i, T, U>(
        list: &RefVec<'i, T>,
        owned: impl Fn(&T) -> Result<U, ShrinkWrapError>,
    ) -> Result<Vec<U>, ShrinkWrapError>
    where
        T: Clone + DeserializeShrinkWrap<'i>,
    {
        list.iter().map(|item| owned(&item?)).collect()
    }

    fn numbers<'i, T: Copy + DeserializeShrinkWrap<'i>>(
        list: &RefVec<'i, T>,
    ) -> Result<Vec<T>, ShrinkWrapError> {
        items(list, |n| Ok(*n))
    }

    impl HoldOp<'_> {
        /// Its owned form.
        ///
        /// # Errors
        ///
        /// When a write of [HoldOp::Values] doesn't decode.
        pub fn make_owned(&self) -> Result<HoldOpOwned, ShrinkWrapError> {
            Ok(match self {
                HoldOp::Take { token, time, who } => HoldOpOwned::Take {
                    token: *token,
                    time: *time,
                    who: (*who).to_string(),
                },
                HoldOp::Feed { token } => HoldOpOwned::Feed { token: *token },
                HoldOp::Values { token, writes } => HoldOpOwned::Values {
                    token: *token,
                    writes: items(writes, |w| {
                        Ok(HeldWriteOwned {
                            path: numbers(&w.path)?,
                            value: numbers(&w.value)?,
                        })
                    })?,
                },
                HoldOp::End { token, how } => HoldOpOwned::End {
                    token: *token,
                    how: *how,
                },
                HoldOp::Describe => HoldOpOwned::Describe,
                HoldOp::Unknown(d) => HoldOpOwned::Unknown(*d),
            })
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::{Event, EventKind, PathKind, Request, RequestKind, resource_path, util};
    use wire_weaver::shrink_wrap::{UVlq32Backfill, tail_bytes::TailBytes};

    const TOKEN: HoldToken = HoldToken::from_random(0x0123_4567_89ab_cdef);

    fn ops() -> Vec<HoldOpOwned> {
        let write = |path: [u32; 2], value: &[u8]| HeldWriteOwned {
            path: resource_path(path).to_vec(),
            value: value.to_vec(),
        };
        vec![
            HoldOpOwned::Take {
                token: TOKEN,
                time: Some(Millis::new(UNib32(500))),
                who: "bench".into(),
            },
            HoldOpOwned::Feed { token: TOKEN },
            HoldOpOwned::Values {
                token: TOKEN,
                writes: vec![write([1, 0], &[0]), write([2, 9], &[3, 4])],
            },
            HoldOpOwned::End {
                token: TOKEN,
                how: HoldEnd::Lost,
            },
            HoldOpOwned::Describe,
        ]
    }

    #[test]
    fn write_hold_is_the_request() {
        let path = resource_path([3, 1]);
        for op in ops() {
            let bytes = op.to_ww_bytes_owned().unwrap();
            let op = HoldOp::from_ww_bytes(&bytes).unwrap();
            let kind = ExtendedKind::Hold { op: op.clone() };
            let mut buf = [0; 128];
            let request = Request {
                seq: UVlq32Backfill(0),
                priority: Priority::NORMAL.to_wire(),
                context: None,
                path_kind: PathKind::absolute(&path),
                kind: RequestKind::Extended {
                    op: RefBox::new(&kind),
                },
            };
            request.to_ww_bytes(&mut buf).unwrap();
            let expected = Request::set_seq(&mut buf, 7).unwrap();
            let mut written = [0; 128];
            let written = write_hold(&mut written, 7, Priority::NORMAL, &path, &op).unwrap();
            let read = Request::from_ww_bytes(written).unwrap();
            assert!(
                expected.starts_with(written),
                "{op:?}: {expected:02x?} {written:02x?}"
            );
            let read = read.kind.hold().unwrap();
            assert_eq!(
                format!("{:?}", read.make_owned().unwrap()),
                format!("{:?}", op.make_owned().unwrap())
            );
        }
    }

    #[test]
    fn debug_never_shows_the_token() {
        for op in ops() {
            let text = format!("{op:?}").to_lowercase();
            for secret in ["123456789abcdef", "81985529216486895"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }

    #[test]
    fn an_answer_is_a_value_event() {
        let granted = HoldGranted {
            time: Millis::new(UNib32(500)),
        };
        let mut scratch = [0; 32];
        assert_eq!(ser_answer(&mut scratch, 0, &granted).unwrap(), &[] as &[u8]);
        let event = ser_answer(&mut scratch, 4, &granted).unwrap();
        let event = Event::from_ww_bytes(event).unwrap();
        let Ok(EventKind::Value {
            data: TailBytes(data),
        }) = event.result
        else {
            panic!("{event:?}");
        };
        assert_eq!(HoldGranted::from_ww_bytes(data).unwrap(), granted);
        assert!(matches!(
            util::read_reply(ser_answer(&mut [0; 32], 4, &granted).unwrap()),
            Ok((4, util::Reply::Ran(_)))
        ));
    }

    #[test]
    fn a_name_is_cut_at_a_character() {
        assert_eq!(holder_name("bench"), "bench");
        assert_eq!(holder_name("123456789012345é"), "123456789012345");
        assert_eq!(holder_name("12345678901234é"), "12345678901234é");
    }
}
