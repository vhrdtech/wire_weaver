//! API of the connection memory tests (SRV-107): small calls, long messages both ways and a stream of long items.
use ww_api::prelude::*;
use ww_si::Bytes;

#[ww_api_root]
#[effect(edit)]
pub trait Store {
    /// Answers `len`: a small call.
    fn echo(len: Bytes<u32>) -> Bytes<u32>;
    /// The length of `data`.
    fn put(data: RefVec<'i, u8>) -> Bytes<u32>;
    /// `len` bytes.
    fn get(len: Bytes<u32>) -> RefVec<'i, u8>;
    /// Sends one item of `len` bytes on `items` from the handler, then answers `len`.
    fn send(len: Bytes<u32>) -> Bytes<u32>;
    /// Sends one item of `len` bytes on `items` from a pump, then answers `len`.
    fn pump(len: Bytes<u32>) -> Bytes<u32>;
    /// See `send` and `pump`.
    stream!(items: RefVec<'i, u8>);
    /// Refused with an error of `len` bytes.
    fn refuse(len: Bytes<u32>) -> Result<(), StoreError<'i>>;
    /// Opens with an answer of `len` bytes, refused with an error of as many when `fail`.
    #[stream(u8)]
    fn open(len: Bytes<u32>, fail: bool) -> Result<RefVec<'i, u8>, StoreError<'i>>;
    /// Reading fails with an error as long as the last `put`.
    property!(ro note: RefVec<'i, u8>, StoreError<'i>);
}

/// Why a [Store] refuses.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone), ww_repr = u4)]
pub enum StoreError<'i> {
    /// With this explanation.
    Refused(&'i str),
}

ww_api::api_error!(StoreError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(StoreErrorOwned);
