//! Test API of `tests/credit_sink`: plain and credit-controlled sinks (bytes, typed values, an array, a
//! bounded chunk), used to test the credit protocol (API-28).
use ww_api::prelude::*;

/// Sinks with credit-based flow control (API-28), see `docs/api/streams.md`.
// --8<-- [start:sinks]
#[ww_api_root]
#[effect(edit)]
trait CreditSinks {
    /// Bulk bytes, e.g., an update plan
    #[credit]
    sink!(plan: [u8]);
    /// Typed values
    #[credit]
    sink!(points: Point);
    /// Array of credit sinks
    #[credit]
    sink!(lanes[]: [u8]);
    /// Plain sink, no flow control
    sink!(plain: [u8]);
    /// Bounded byte chunks (SW-19 MaxLen)
    #[credit]
    sink!(blocks: MaxLen<RefVec<'i, u8>, 4>);
    fn finish();
}
// --8<-- [end:sinks]

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    sized
)]
pub struct Point {
    pub x: i16,
    pub y: i16,
}
