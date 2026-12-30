//! What went wrong while the API was put together.

use shrink_wrap::{BufWriter, Error};
use ww_device::mount::flat::Refusal;

use crate::cell::Source;
use crate::range::Limits;
use crate::registry::{Entry, Kind, NAME_LEN_MAX, Slot, Table};
use crate::value::Shape;

/// The first mistake of a [Registry](crate::Registry), with the item it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SetupError {
    /// What is wrong.
    pub kind: SetupErrorKind,
    /// The item, or the registry's own name; empty when it is about neither.
    pub item: &'static str,
}

/// What is wrong, see [SetupError].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum SetupErrorKind {
    /// More items than the storage has room for.
    TableFull = 1,
    /// Another item has the name.
    DuplicateName = 2,
    /// Not a name: `a-z`, `0-9` and `_`, a letter first, [NAME_LEN_MAX] at most.
    BadName = 3,
    /// The range holds no value, is wider than the type's own, or has an end of more than nine decimals.
    BadRange = 4,
    /// The argument names don't match the function's arguments.
    BadArguments = 5,
    /// The text names no unit the registry knows.
    UnknownUnit = 6,
    /// The storage's buffer is too short for the model.
    ModelTooLong = 7,
    /// The items use more different units, scales and enums than [TYPES_MAX](crate::TYPES_MAX).
    TooManyTypes = 8,
    /// A stream of texts or enums.
    Unsupported = 9,
    /// The arguments or the return value of a method that waits for the loop take more than
    /// [CALL_LEN_MAX](crate::CALL_LEN_MAX) bytes.
    CallTooLong = 10,
    /// Another item has the same stream: its numbers would go to whichever is polled first.
    DuplicateStream = 11,
}

impl SetupErrorKind {
    /// The error in words, around the item's name.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::TableFull => ("no room for `", "`: the storage has too few items"),
            Self::DuplicateName => ("two items are named `", "`"),
            Self::BadName => (
                "`",
                "` is no name: a-z, 0-9 and _, a letter first, 32 characters at most",
            ),
            Self::BadRange => (
                "the range of `",
                "` is empty, wider than its type, or has more than 9 decimals",
            ),
            Self::BadArguments => ("the argument names of `", "` don't match its function"),
            Self::UnknownUnit => ("the unit of `", "` is not known"),
            Self::ModelTooLong => (
                "the storage of `",
                "` has too few bytes for its model: make it larger",
            ),
            Self::TooManyTypes => ("`", "` has too many different units, scales and enums"),
            Self::Unsupported => ("`", "` streams texts or enums: only numbers and `bool` are"),
            Self::CallTooLong => (
                "`",
                "` takes or returns more than 64 bytes: use a property for long values",
            ),
            Self::DuplicateStream => ("the stream of `", "` has another name already"),
        }
    }
}

impl SetupError {
    /// How often to blink an LED for who sees nothing else, from 1; the numbers don't change.
    pub fn blinks(&self) -> u8 {
        self.kind as u8
    }

    /// The three pieces of the text, the item in the middle, cut to the length of a name.
    fn pieces(&self) -> [&'static str; 3] {
        let (before, after) = self.kind.words();
        let item = match self.item.get(..NAME_LEN_MAX) {
            Some(cut) => cut,
            // short enough, or no character ends there
            None if self.item.len() <= NAME_LEN_MAX => self.item,
            None => "?",
        };
        [before, item, after]
    }

    /// Write the text, as a string is written.
    pub(crate) fn write(&self, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        let pieces = self.pieces();
        wr.write_rev_len(pieces.iter().map(|piece| piece.len()).sum())?;
        pieces
            .into_iter()
            .try_for_each(|piece| wr.write_raw_slice(piece.as_bytes()))
    }
}

/// `two items are named `temp``: what the device's `setup_error` says.
impl core::fmt::Display for SetupError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.pieces()
            .into_iter()
            .try_for_each(|piece| f.write_str(piece))
    }
}

impl core::error::Error for SetupError {}

/// Bytes of the longest text.
const TEXT_LEN_MAX: u32 = 160;

/// The table served after a mistake.
pub(crate) static SETUP_ERROR: [Slot; 1] = [Slot::used(Entry {
    name: "setup_error",
    doc: "",
    kind: Kind::Property {
        source: &ErrorText,
        limits: Limits::None,
        writable: false,
    },
})];

/// Whether `entries` are the table of a mistake: its text never changes, so nobody observes it.
pub(crate) fn is_setup_error(entries: &Table) -> bool {
    core::ptr::eq(entries, SETUP_ERROR.as_slice())
}

/// The shape of `setup_error`. Its text is the frozen registry's error, which answers the read itself.
struct ErrorText;

impl Source for ErrorText {
    fn shape(&self) -> Shape {
        Shape::Text(TEXT_LEN_MAX)
    }

    fn limits(&self) -> Limits {
        Limits::None
    }

    fn read(&self, _value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        Err(Refusal::Unimplemented)
    }

    fn write(&self, _value: &[u8], _limits: &Limits) -> Result<(), Refusal> {
        Err(Refusal::Unimplemented)
    }

    fn revision(&self) -> u16 {
        0
    }
}
