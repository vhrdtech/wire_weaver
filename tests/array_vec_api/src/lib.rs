//! Owned no-alloc lists (`shrink_wrap::ArrayVec<T, N>`, EVO-103) of a struct and of a primitive: in struct fields,
//! method arguments, return values and a property. Each is a `MaxLen<Vec<T>, N>` in the API model, the same bytes.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;

// --8<-- [start:array_vec_trait]
/// Most keys a layer holds, the bound is read from this const.
pub const MAX_KEYS: usize = 4;
/// Longest HID keyboard report: a modifier byte and up to 5 usage IDs.
pub const MAX_REPORT: usize = 6;
/// Longest layer name, in bytes.
pub const MAX_NAME: usize = 8;

#[ww_api_root]
#[effect(edit)]
trait ArrayVecs {
    /// Replaces the stored layer
    fn set_layer(layer: Layer);
    /// The stored layer
    fn layer() -> Layer;
    /// Returns the keys in reverse order
    fn reverse(keys: ArrayVec<Key, MAX_KEYS>) -> ArrayVec<Key, MAX_KEYS>;
    property!(rw report: ArrayVec<u8, MAX_REPORT>);
}
// --8<-- [end:array_vec_trait]

// --8<-- [start:array_vec_struct]
/// A HID usage ID: a raw protocol field, its meaning fixed by the HID usage tables.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct KeyCode(pub u8);

/// One key of a layer.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Key {
    pub code: KeyCode,
    pub hold: bool,
}

/// A keymap layer: a list of structs, a list of bytes and a string, all owned and without an allocator.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Default)
)]
pub struct Layer {
    pub name: ArrayString<MAX_NAME>,
    pub keys: ArrayVec<Key, MAX_KEYS>,
    /// The report sent while the layer is active, as raw HID report bytes.
    pub report: ww_api::shrink_wrap::ArrayVec<u8, MAX_REPORT>,
}
// --8<-- [end:array_vec_struct]
