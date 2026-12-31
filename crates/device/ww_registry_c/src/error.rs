//! The numbers of errors, as in the header; those of a registration are
//! [SetupErrorKind](ww_registry::SetupErrorKind)'s own.

use ww_registry::SetupError;

/// Nothing is wrong.
pub const WW_OK: u8 = 0;
/// A null pointer where none may be.
pub const WW_NULL: u8 = 100;
/// A string that is not UTF-8.
pub const WW_BAD_TEXT: u8 = 101;
/// Another call for this app is running.
pub const WW_BUSY: u8 = 102;
/// A registration after the start, or a poll before it.
pub const WW_WRONG_TIME: u8 = 103;
/// A packet, a text or an array of a length the call can't take.
pub const WW_BAD_LENGTH: u8 = 104;
/// An argument, a return value or an item of another type than declared.
pub const WW_BAD_TYPE: u8 = 105;
/// The queue of a stream is full: the item is dropped and counted.
pub const WW_QUEUE_FULL: u8 = 106;

/// The number of a registration's mistake.
pub(crate) fn code(error: Option<SetupError>) -> u8 {
    error.map_or(WW_OK, |error| error.kind as u8)
}
