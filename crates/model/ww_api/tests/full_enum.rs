//! EVO-115: `#[full_enum("reason")]` is for the evolution checker; in Rust it leaves the enum as it is. The enums here
//! are the ones the book shows.

use ww_api::prelude::*;

// --8<-- [start:full]
/// A contact, read from one pin.
#[full_enum("a contact is open or closed")]
#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq), ww_repr = u1)]
pub enum Contact {
    Open,
    Closed,
}
// --8<-- [end:full]

/// The attribute below the derive.
#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq), ww_repr = u1)]
#[full_enum("a switch has two states")]
pub enum Switch {
    Off,
    On,
}

// --8<-- [start:extended]
#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq), ww_repr = u4)]
pub enum Request {
    Read = 0,
    Write(u16) = 1,
    /// Every request without a number of its own.
    Extended(ExtendedRequest) = 15,
}

#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq), ww_repr = unib32)]
pub enum ExtendedRequest {
    Erase,
}
// --8<-- [end:extended]

#[test]
fn marked_enums_keep_their_bytes() {
    let mut buf = [0u8; 4];
    let bytes = Contact::Closed.to_ww_bytes(&mut buf).unwrap();
    assert_eq!(Contact::from_ww_bytes(bytes).unwrap(), Contact::Closed);
    let mut buf = [0u8; 4];
    let bytes = Switch::On.to_ww_bytes(&mut buf).unwrap();
    assert_eq!(Switch::from_ww_bytes(bytes).unwrap(), Switch::On);
}

#[test]
fn an_extended_variant_carries_its_own_operation() {
    let mut buf = [0u8; 8];
    let request = Request::Extended(ExtendedRequest::Erase);
    let bytes = request.to_ww_bytes(&mut buf).unwrap();
    assert_eq!(Request::from_ww_bytes(bytes).unwrap(), request);
}
