//! API of the bootloader example: a main board hands out the firmware image of a smaller one, piece by piece.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::Bytes;

/// The longest piece of an image one [Images] read returns.
pub const CHUNK_LEN_MAX: usize = 128;

// --8<-- [start:api]
/// What a main board offers to the bootloader of another one.
#[ww_api_root]
#[effect(read)]
pub trait Images {
    /// The image for the caller.
    fn info() -> ImageInfo<'i>;

    /// A piece of the image: `len` bytes from `offset`, fewer at its end.
    fn read(offset: Bytes<u32>, len: Bytes<u32>) -> Result<Chunk<'i>, ReadError>;
}
// --8<-- [end:api]

/// An image, before it is read.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone))]
pub struct ImageInfo<'i> {
    /// Its version, as people write it.
    pub version: MaxLen<&'i str, 16>,
    pub size: Bytes<u32>,
    pub crc: ImageCrc,
}

/// The CRC-32/ISO-HDLC of a whole image.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct ImageCrc(pub u32);

/// A piece of an image.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone))]
pub struct Chunk<'i> {
    pub data: MaxLen<RefVec<'i, u8>, CHUNK_LEN_MAX>,
}

/// Why a piece can't be read.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy),
    ww_repr = u4
)]
pub enum ReadError {
    /// `offset` is not in the image.
    OutOfRange,
}

ww_api::api_error!(ReadError);
