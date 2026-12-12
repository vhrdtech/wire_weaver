//! Test API of the dynamic client tests (`tests/dynamic`): every kind of type the dynamic serializer supports,
//! methods, properties and a sub-trait array.
use ww_api::prelude::*;
use ww_api::shrink_wrap::enum_set::EnumSet;

/// API used by the dynamic client tests, covers every kind of type the dynamic serializer supports.
#[ww_api_root]
#[effect(edit)]
trait Dynamic {
    fn no_args();
    fn add(a: u32, b: i16) -> i64;
    /// The scalar value after `c`, `c` itself for `char::MAX`
    fn next_char(c: char) -> char;
    /// The modes not in `modes`
    fn other_modes(modes: EnumSet<Mode>) -> EnumSet<Mode>;
    fn echo(value: Everything<'i>) -> Everything<'i>;
    fn check(x: Option<u8>) -> Result<u8, CheckError>;
    /// Bit-sized arguments, return and enum payloads (SW-48)
    fn sub_byte(addr: I2cAddress, a: U7, b: I10) -> U10;
    property!(rw speed: u16);
    property!(rw letter: char);
    property!(rw everything: Everything<'i>);
    property!(rw flagged: Flagged<'i>);
    ww_impl!(channel[]: Channel);
    /// Same as `check`, listing only `TooBig` (API-32)
    #[errors(TooBig)]
    fn check_listed(x: Option<u8>) -> Result<u8, CheckError>;
    /// Tuple and unit structs (SW-59)
    fn tuples(pair: Pair<'i>, unit: Marker) -> Rgb;
}

#[ww_trait]
#[effect(edit)]
trait Channel {
    property!(rw gain: f32);
    fn id() -> u32;
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone))]
pub struct Everything<'i> {
    pub flag: bool,
    pub small: U4,
    pub signed: I5,
    pub nib: Nibble,
    pub v: UNib32,
    pub letter: char,
    pub a: u8,
    pub b: u16,
    pub c: u32,
    pub d: u64,
    pub e: i8,
    pub f: i16,
    pub g: i32,
    pub h: i64,
    pub x: f32,
    pub y: f64,
    pub name: &'i str,
    pub bytes: RefVec<'i, u8>,
    pub arr: [u16; 3],
    pub pair: (u8, u32),
    pub opt: Option<Inner<'i>>,
    pub res: Result<u8, CheckError>,
    pub shapes: RefVec<'i, Shape<'i>>,
    pub range: Range<u16>,
    pub fixed: Fixed,
    pub last: U3,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone))]
pub struct Inner<'i> {
    pub id: u8,
    pub note: &'i str,
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone), ww_repr = u4)]
pub enum Shape<'i> {
    Empty,
    Circle(u16),
    Rect { w: u8, h: u8, label: &'i str },
    Far = 9,
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Clone, Copy), ww_repr = u2)]
pub enum CheckError {
    TooBig,
    Missing,
}

ww_api::api_error!(CheckError);

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Clone, Copy),
    final_structure
)]
pub struct Fixed {
    pub a: u8,
    pub b: bool,
}

/// Relocated `Option` and `Result` flags, see `#[flag]`.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone))]
pub struct Flagged<'i> {
    pub a: U3,
    #[flag]
    late: bool,
    #[flag]
    res: bool,
    pub early: Option<&'i str>,
    pub res: Result<u8, CheckError>,
    pub tagged: Tagged,
    #[default = None]
    pub late: Option<u16>,
}

#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Clone), ww_repr = u1)]
pub enum Tagged {
    Plain,
    Pair {
        #[flag]
        second: bool,
        first: Option<u8>,
        second: Option<u8>,
    },
}

/// A tuple struct (SW-59), fields `_0` and `_1` in the API model's errors and names.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Clone))]
pub struct Pair<'i>(u8, Option<&'i str>);

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Clone, Copy)
)]
pub struct Rgb(u8, u8, u8);

#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Clone, Copy)
)]
pub struct Marker;

/// 7-bit or 10-bit I2C address: 8 or 11 bits (SW-48)
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Clone, Copy),
    ww_repr = u1,
    self_describing
)]
pub enum I2cAddress {
    Seven(U7),
    Ten(U10),
}

/// The variants of a set of modes, `EnumSet<Mode>`.
#[derive(enumset::EnumSetType, Debug)]
pub enum Mode {
    Read,
    Write,
    Execute,
}
