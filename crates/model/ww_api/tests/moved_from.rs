//! EVO-97: `#[moved_from]` on a struct or an enum is for the walker; in Rust it leaves the item as it is.

use ww_api::prelude::*;

// --8<-- [start:renamed]
/// Named `Reading` before, in this crate.
#[moved_from(crate::Reading)]
#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq))]
pub struct Sample {
    pub value: u16,
}
// --8<-- [end:renamed]

// --8<-- [start:moved_twice]
/// Declared by `old_api` before, then by `newer_api`.
#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq), ww_repr = u4)]
#[moved_from(old_api::modes::Mode)]
#[moved_from(newer_api::Mode)]
pub enum Mode {
    Idle,
    Run,
}
// --8<-- [end:moved_twice]

#[test]
fn moved_types_keep_their_bytes() {
    let mut buf = [0u8; 16];
    let bytes = Sample { value: 0x1234 }.to_ww_bytes(&mut buf).unwrap();
    assert_eq!(
        Sample::from_ww_bytes(bytes).unwrap(),
        Sample { value: 0x1234 }
    );
    let mut buf = [0u8; 4];
    let bytes = Mode::Run.to_ww_bytes(&mut buf).unwrap();
    assert_eq!(Mode::from_ww_bytes(bytes).unwrap(), Mode::Run);
}
