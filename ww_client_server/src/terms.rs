//! What the two ways of a program to be in charge of a trait level have in common: [hold requests](crate::hold)
//! (SRV-118) and the trait `ww_arming::Arming` (SRV-122). A device refuses, cuts names and answers the same for both.

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{BufWriter, UNib32};
use ww_error::{CommonError, Detail};
pub use ww_si::Millis;
use ww_si::units::Item;
use ww_si::{Fixed, prefix::One};

use crate::builder::{EventBuilder, EventKindBuilder};
use crate::{Error, ErrorKind, EventKindDiscriminants, err_seq};

/// Bytes a device keeps of a holder's name, a longer one is cut at a character.
pub const HOLDER_NAME_LEN_MAX: usize = 16;

/// The shortest hold time a device grants: a shorter one asked for becomes this one.
pub const HOLD_TIME_MIN: Millis<u32> = Millis::new(10);

/// A count of writes or errors.
pub type ItemCount = Fixed<Item, One, UNib32>;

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

/// Why a device refuses to give a level to a program, or a request for a level that a program has or must have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldRefusal<'i> {
    /// No program can have the level, or the operation is one this device doesn't know.
    NotSupported,
    /// Another program has the hold, or the level is on its way to its safe state after this one.
    InUse { by: &'i str },
    /// The program leaves the outputs on where the level must not run without a host.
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

/// The answer of a device: an [EventKind::Value](crate::EventKind::Value) with `answer`, nothing when `seq` is 0.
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
