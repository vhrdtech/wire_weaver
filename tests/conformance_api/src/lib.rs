//! Types of the wire-format conformance matrix (TEST-23, `docs/serdes/conformance.md`).
//!
//! Every case of `tests/conformance/corpus.json` names a type by the property of `Conformance` that has it
//! (`"type": "u8"` is `property!(rw u8: u8)`), so each consumer finds it: the Rust derive through the case table of
//! `tests/conformance`, the dynamic client and Python through this trait's API model, loaded from source. Types
//! without a sw serdes (`head_tail`) or not in the API model yet are defined here but not listed in the trait; the
//! corpus marks them for the consumers that can't read them.

use core::ops::{Range, RangeInclusive};
use ww_api::prelude::*;
use ww_api::shrink_wrap::enum_set::EnumSet;
use ww_api::shrink_wrap::head_tail::List;
use ww_api::shrink_wrap::series::Series;
use ww_api::shrink_wrap::tail_bytes::{TailBytes, TailBytesOwned};

#[ww_trait]
#[effect(edit)]
trait Conformance {
    // numbers
    property!(rw u8: u8);
    property!(rw u16: u16);
    property!(rw u32: u32);
    property!(rw u64: u64);
    property!(rw u128: u128);
    property!(rw i8: i8);
    property!(rw i16: i16);
    property!(rw i32: i32);
    property!(rw i64: i64);
    property!(rw i128: i128);
    property!(rw f32: f32);
    property!(rw f64: f64);
    property!(rw bool: bool);
    property!(rw char: char);
    // --8<-- [start:enum_set_property]
    property!(rw channels: EnumSet<Channel>);
    // --8<-- [end:enum_set_property]
    property!(rw sparse_set: EnumSet<SparseBits>);
    property!(rw unib32: UNib32);
    property!(rw inib32: INib32);
    property!(rw uvlq32: UVlq32);
    property!(rw uvlq64: UVlq64);
    property!(rw nibble: Nibble);
    property!(rw u4: U4);
    property!(rw u10: U10);
    property!(rw u20: U20);
    property!(rw i5: I5);
    property!(rw i12: I12);
    // lists and strings
    property!(rw string: &'i str);
    property!(rw bytes: RefVec<'i, u8>);
    property!(rw vec_u16: RefVec<'i, u16>);
    property!(rw vec_string: RefVec<'i, &'i str>);
    property!(rw vec_bool: RefVec<'i, bool>);
    property!(rw vec_option: RefVec<'i, Option<u8>>);
    property!(rw vec_vec: RefVec<'i, RefVec<'i, u8>>);
    property!(rw max_len_str: MaxLen<&'i str, 4>);
    property!(rw max_len_bytes: MaxLen<RefVec<'i, u8>, 3>);
    property!(rw array_vec_u16: ArrayVec<u16, 4>);
    property!(rw array_vec_struct: ArrayVec<Rgb, 2>);
    // composites
    property!(rw option_u8: Option<u8>);
    property!(rw option_str: Option<&'i str>);
    property!(rw option_option: Option<Option<u8>>);
    property!(rw result: Result<u8, Error>);
    property!(rw array_u16: [u16; 3]);
    property!(rw array_bool: [bool; 3]);
    property!(rw tuple: (u8, u32, bool));
    property!(rw range: Range<u16>);
    property!(rw range_inclusive: RangeInclusive<i8>);
    // structs
    property!(rw bits: Bits);
    property!(rw nested: Outer<'i>);
    property!(rw flagged: Flagged<'i>);
    property!(rw bytes_end: BytesEnd<'i>);
    property!(rw bytes_mid: BytesMid<'i>);
    property!(rw pair: Pair<'i>);
    property!(rw rgb: Rgb);
    property!(rw owned_bounded: OwnedBounded);
    property!(rw marker: Marker);
    property!(rw sized: SizedPoint);
    property!(rw final_struct: FinalHeader<'i>);
    property!(rw generic: Timed<u16>);
    property!(rw generic_const: Window<3>);
    property!(rw sparse: Sparse<'i>);
    property!(rw tree: Tree<'i>);
    property!(rw phantom: Quantity<Marker>);
    property!(rw validated: Ordered);
    property!(rw expr: Expr<'i>);
    // enums
    property!(rw shape: Shape<'i>);
    property!(rw shape_v2: ShapeV2<'i>);
    property!(rw address: I2cAddress);
    property!(rw command: Command);
    property!(rw error: Error);
    property!(rw nib_enum: Level);
    property!(rw cfg_subset: CfgSubset);
    // common errors and their details (STD-138)
    property!(rw common_text: CommonError<'i>);
    property!(rw common_typed: CommonError<'i, Holder>);
    property!(rw common_raw: ww_api::ww_error::RawCommonError<'i>);
    // evolution
    property!(rw config_v1: ConfigV1<'i>);
    property!(rw config_v2: ConfigV2<'i>);
    property!(rw config_elided: ConfigElided<'i>);
    // fixed layout
    property!(rw fixed_numbers: FixedNumbers);
    property!(rw fixed_bits: FixedBits);
    property!(rw fixed_nested: FixedOuter);
    property!(rw fixed_maybe: FixedMaybe);
    property!(rw fixed_op: FixedOp);
    // Series
    property!(rw series_u16: Series<'i, u16>);
    property!(rw series_sample: Series<'i, Sample>);
    // plain integers written as another wire type (DER-19)
    property!(rw wired: Wired);
    property!(rw wired_op: WiredOp);
    property!(rw wired_signed: WiredSigned);
    property!(rw series_wired: Series<'i, WiredSample>);
    // the derive's field attributes behind #[cfg_attr(pred, ..)] (API-60)
    property!(rw gated_v1: GatedV1);
    property!(rw gated_v2: GatedV2);
    // transparent (DER-18), each next to its plain twin: the same bytes
    property!(rw count: Count);
    property!(rw index: Index);
    property!(rw signed_index: SignedIndex);
    property!(rw wrapped_fields: WrappedFields<'i>);
    property!(rw plain_fields: PlainFields<'i>);
    property!(rw wrapped_sized: WrappedSized);
    property!(rw plain_sized: PlainSized);
    property!(rw vec_index: RefVec<'i, Index>);
    property!(rw vec_unib32: RefVec<'i, UNib32>);
    property!(rw vec_signed_index: RefVec<'i, SignedIndex>);
    property!(rw vec_inib32: RefVec<'i, INib32>);
    property!(rw vec_digit: RefVec<'i, Digit>);
    property!(rw vec_nibble: RefVec<'i, Nibble>);
    property!(rw option_count: Option<Count>);
    property!(rw option_u64: Option<u64>);
    property!(rw array_digit: [Digit; 3]);
    property!(rw array_nibble: [Nibble; 3]);
    property!(rw series_count: Series<'i, Count>);
    property!(rw series_u64: Series<'i, u64>);
    property!(rw series_wrapped: Series<'i, WrappedSample>);
    property!(rw series_plain: Series<'i, PlainSample>);
    // ww_stdlib types whose evolution is checked here
    property!(rw steer_point: ww_timebase::SteerPoint<'i>);
    property!(rw sync_status: ww_timebase::SyncStatus<'i>);
    // what a program arms a level with, and who has it (SRV-122)
    property!(rw arm_id: ww_arming::ArmId);
    property!(rw arm_take: ww_arming::Take<'i>);
    property!(rw arm_granted: ww_arming::Granted);
    property!(rw arm_end: ww_arming::End);
    property!(rw arm_refusal: ww_arming::NotArmed);
    property!(rw arm_state: ww_arming::ArmState);
    property!(rw dim: ww_si::Dim<'i>);
    // ww_si::Fixed (STD-55), each next to its plain number: the same bytes
    property!(rw fixed_pow10: ww_si::Fixed<ww_si::units::Second, ww_si::prefix::Pow10<-4>, u32>);
    property!(rw duty16: ww_si::Duty16);
    property!(rw fixed_bounded: ww_si::Fixed<ww_si::units::Second, ww_si::prefix::Milli, u16, ww_si::Range<1, 5000>>);
    // a float Fixed is never NaN unless its bound is MaybeNan (NUM-19, STD-105); ±∞ is a value
    property!(rw fixed_f32: ww_si::Fixed<ww_si::units::Volt, ww_si::prefix::Milli, f32>);
    property!(rw fixed_maybe_nan: ww_si::Fixed<ww_si::units::Volt, ww_si::prefix::Milli, f32, ww_si::MaybeNan>);
    // a float Fixed that is never ±∞ nor NaN (NUM-20, STD-104)
    property!(rw fixed_finite: ww_si::Fixed<ww_si::units::Volt, ww_si::prefix::Milli, f32, ww_si::Finite>);
    // an imperial unit (STD-72): the same i32, lbf·s only in the type
    property!(rw fixed_customary: ww_si::Fixed<ww_si::units::Times<ww_si::units::PoundForce, ww_si::units::Second>, ww_si::prefix::Milli, i32>);
    // a non-linear code (LVL-6): a G.711 μ-law byte, the bytes of its u8, the codec's definition in the model
    property!(rw coded_mu_law: ww_si::codec::Coded<ww_si::codec::MuLaw, ww_si::Fixed<ww_si::units::Ratio, ww_si::prefix::Pow2<-13>, i16>, u8>);
    // the same μ-law with 0x7F spare (a code that means no value, refused on decode), and that code as a niche
    property!(rw coded_mu_law_single_zero: ww_si::codec::Coded<ww_si::codec::MuLawSingleZero, ww_si::Fixed<ww_si::units::Ratio, ww_si::prefix::Pow2<-13>, i16>, u8>);
    property!(rw niched_mu_law: ww_si::exact_units::niche::Niched<ww_si::codec::Coded<ww_si::codec::MuLawSingleZero, ww_si::Fixed<ww_si::units::Ratio, ww_si::prefix::Pow2<-13>, i16>, u8>, ww_si::exact_units::niche::Null<0x7F>, u8>);
    // a codec with a transfer curve (STD-112): a 10-bit narrow-range PQ code, the bytes of its u16; the model holds
    // the generic Transfer and its two markers, Narrow10's codec and PQ's curve
    property!(rw coded_pq: ww_si::codec::Coded<ww_si::codec::Transfer<ww_si::codec::video::Narrow10, ww_si::codec::video::Pq>, ww_si::codec::video::NarrowSignal10, u16>);
    property!(rw magnitude: ww_si::Magnitude);
    // an exact number, `±num/den · 10^exp` in one canonical form (exact_units NUM-33): the numbers of a codec's curve
    property!(rw fraction: ww_si::exact_units::Fraction);
    // a scale known at run time and a number at it, the unit in the type (exact_units NUM-42)
    property!(rw run_scale: ww_si::RunScale);
    property!(rw ticks: ww_si::Ticks<u64>);
    // ww_si::Quantity (STD-59): a prefix and a number; binary and Exact prefixes, bounds in the type
    property!(rw quantity_volt: ww_si::Volt);
    property!(rw quantity_byte: ww_si::Quantity<ww_si::units::Byte>);
    property!(rw quantity_ratio: ww_si::Quantity<ww_si::units::Ratio>);
    property!(rw quantity_second: ww_si::Second);
    property!(rw quantity_angle: ww_si::Quantity<ww_si::units::Radian>);
    property!(rw quantity_rail: ww_si::Quantity<ww_si::units::Volt, ww_si::RangeDec<0, 33, -1>>);
    // ww_si::Point (STD-64): the number alone, the origin is in the type
    property!(rw point_celsius: ww_si::Point<ww_si::origins::Celsius, ww_si::Fixed<ww_si::units::Kelvin, ww_si::prefix::Centi, i16>>);
    /// `ww_si::Timed<V>` with its default time, a `DeviceMicros<u32>` (STD-110)
    property!(rw si_timed: ww_si::Timed<u16>);
    /// `ww_api::Totals<T>`, running totals of a counted unit as a plain sink carries them (API-70)
    property!(rw totals_item: Totals<ww_si::Fixed<ww_si::units::Item, ww_si::prefix::One, i32>>);
    /// `ww_keyed::KeyEvent<I, K>`, the item of a `keyed!` array's `keys` stream (API-67), with the `UNib32` index of
    /// an array declared as `name[]`
    property!(rw key_event: ww_keyed::KeyEvent<UNib32, u16>);
    /// `ww_api::mount::MountPresence`, the `presence` of a mount slot (SRV-76)
    property!(rw mount_presence: ww_api::mount::MountPresence<'i>);
    /// `ww_api::mount::MountName`, the key of a `mounts!` slot (SRV-76)
    property!(rw mount_name: ww_api::mount::MountName<'i>);
    /// `ww_si::Timed<V, Tm>` with a coarser time, `DeviceMillis<u16>` (STD-110)
    property!(rw si_timed_millis: ww_si::Timed<u16, ww_si::origins::DeviceMillis<u16>>);
    /// A batch of `ww_si::Timed<V>` as a timed batched stream sends it (STD-110)
    property!(rw series_si_timed: Series<'i, ww_si::Timed<u16>>);
    /// A batch of `ww_si::Timed<Ampere>` whose prefix and number type change mid-batch: the value column restarts
    property!(rw series_si_timed_ampere: Series<'i, ww_si::Timed<ww_si::Ampere>>);
    property!(rw point_bounded: ww_si::Point<ww_si::origins::Celsius, ww_si::Fixed<ww_si::units::Kelvin, ww_si::prefix::Deci, i16, ww_si::Range<-400, 1250>>>);
    property!(rw offset: ww_si::Offset);
    // ww_si::Index, IndexFrom1, Seq (STD-58): the number alone, the table it counts in is in the type
    property!(rw with_index: WithIndex);
    property!(rw index_from_1: ww_si::IndexFrom1<ww_si::units::Item, u8, ww_si::Range<1, 4>>);
    property!(rw seq_pair: SeqPair);
    property!(rw si_expr: ww_si::SIExpr<'i>);
    property!(rw any_quantity: ww_si::AnyQuantity<'i>);
    // the API model's own definitions of units and scales (INT-13), as a device sends them in its introspection data
    property!(rw marker_def: ww_self::MarkerDef<'i>);
    property!(rw item_struct_extra: ww_self::ItemStructExtra<'i>);
    // definitions whose signatures corpus.json seals (EVO-69)
    property!(rw signed: Signed);
    property!(rw unsigned: Unsigned);
    // method arguments (EVO-22), the fields of an Unsized args struct: a case's value is an object of arguments
    fn args_one(a: u8);
    fn args_plain(a: u8, b: u16);
    // the struct's fields are the arguments: the same bytes as args_plain
    fn args_flatten(#[flatten] pair: ArgsPair);
    // trailing arguments with a default, read as it when an older client leaves them out
    fn args_defaults(a: u8, #[default = 7] b: u8, c: Option<u8>);
    // BEGIN shape properties (TEST-37): generated by `just conformance-update` from tests/conformance/src/shapes.rs
    property!(rw shape_bytes_aligned_last: FieldShapeBytesAlignedLast<'i>);
    property!(rw shape_bytes_aligned_bool: FieldShapeBytesAlignedBool<'i>);
    property!(rw shape_bytes_mid_last: FieldShapeBytesMidLast<'i>);
    property!(rw shape_bytes_mid_bool: FieldShapeBytesMidBool<'i>);
    property!(rw shape_vec_aligned_last: FieldShapeVecAlignedLast<'i>);
    property!(rw shape_vec_aligned_bool: FieldShapeVecAlignedBool<'i>);
    property!(rw shape_vec_mid_last: FieldShapeVecMidLast<'i>);
    property!(rw shape_vec_mid_bool: FieldShapeVecMidBool<'i>);
    property!(rw shape_vec_bool_aligned_last: FieldShapeVecBoolAlignedLast<'i>);
    property!(rw shape_vec_bool_aligned_bool: FieldShapeVecBoolAlignedBool<'i>);
    property!(rw shape_vec_bool_mid_last: FieldShapeVecBoolMidLast<'i>);
    property!(rw shape_vec_bool_mid_bool: FieldShapeVecBoolMidBool<'i>);
    property!(rw shape_vec_str_aligned_last: FieldShapeVecStrAlignedLast<'i>);
    property!(rw shape_vec_str_aligned_bool: FieldShapeVecStrAlignedBool<'i>);
    property!(rw shape_vec_str_mid_last: FieldShapeVecStrMidLast<'i>);
    property!(rw shape_vec_str_mid_bool: FieldShapeVecStrMidBool<'i>);
    property!(rw shape_str_aligned_last: FieldShapeStrAlignedLast<'i>);
    property!(rw shape_str_aligned_bool: FieldShapeStrAlignedBool<'i>);
    property!(rw shape_str_mid_last: FieldShapeStrMidLast<'i>);
    property!(rw shape_str_mid_bool: FieldShapeStrMidBool<'i>);
    property!(rw shape_option_aligned_last: FieldShapeOptionAlignedLast<'i>);
    property!(rw shape_option_aligned_bool: FieldShapeOptionAlignedBool<'i>);
    property!(rw shape_option_mid_last: FieldShapeOptionMidLast<'i>);
    property!(rw shape_option_mid_bool: FieldShapeOptionMidBool<'i>);
    property!(rw shape_array0_aligned_last: FieldShapeArray0AlignedLast);
    property!(rw shape_array1_aligned_last: FieldShapeArray1AlignedLast);
    property!(rw shape_array3_aligned_last: FieldShapeArray3AlignedLast);
    property!(rw shape_array0_aligned_bool: FieldShapeArray0AlignedBool);
    property!(rw shape_array1_aligned_bool: FieldShapeArray1AlignedBool);
    property!(rw shape_array3_aligned_bool: FieldShapeArray3AlignedBool);
    property!(rw shape_array0_mid_last: FieldShapeArray0MidLast);
    property!(rw shape_array1_mid_last: FieldShapeArray1MidLast);
    property!(rw shape_array3_mid_last: FieldShapeArray3MidLast);
    property!(rw shape_array0_mid_bool: FieldShapeArray0MidBool);
    property!(rw shape_array1_mid_bool: FieldShapeArray1MidBool);
    property!(rw shape_array3_mid_bool: FieldShapeArray3MidBool);
    // END shape properties
}

// ---------------------------------------------------------------------------------------------------------------
// method arguments (EVO-22)

/// The arguments of `args_flatten`, the same fields as `args_plain`'s.
/// A device's detail type of its common errors (STD-138): who holds a resource.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy), ww_repr = unib32)]
pub enum Holder {
    /// The USB port.
    Usb,
    /// LED {index}.
    Led { index: u8 },
}

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct ArgsPair {
    pub a: u8,
    pub b: u16,
}

/// The args struct `ww_codegen!` generates for `args_one`, for the derive's side of its cases.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct ArgsOneArgs {
    pub a: u8,
}

/// The args struct `ww_codegen!` generates for `args_plain`.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct ArgsPlainArgs {
    pub a: u8,
    pub b: u16,
}

/// The args struct `ww_codegen!` generates for `args_defaults`: the defaults on its fields.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct ArgsDefaultsArgs {
    pub a: u8,
    #[default = 7]
    pub b: u8,
    #[default = None]
    pub c: Option<u8>,
}

// ---------------------------------------------------------------------------------------------------------------
// structs

/// Bit-sized fields and nibbles mixed with byte fields: a byte field starts a fresh byte, a nibble a 4-bit boundary.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Bits {
    pub on: bool,
    pub small: U4,
    pub signed: I5,
    pub nib: Nibble,
    pub byte: u8,
    pub wide: U10,
    pub last: bool,
}

/// Owned bounded lists and strings (`ArrayVec`, `ArrayString`, EVO-103): no lifetime and no allocator, the bytes of
/// a `Vec` and a `String`.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Default))]
pub struct OwnedBounded {
    pub codes: ArrayVec<u8, 3>,
    pub name: ArrayString<4>,
}

/// A byte list that starts mid-byte, at the end: an empty one writes its length only, no alignment (SW-81).
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct BytesEnd<'i> {
    pub a: bool,
    pub b: RefVec<'i, u8>,
}

/// A bit after a byte list that starts mid-byte: after an empty one it shares the first byte (SW-81).
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct BytesMid<'i> {
    pub a: bool,
    pub b: RefVec<'i, u8>,
    pub c: bool,
}

#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct Inner<'i> {
    pub id: u8,
    pub note: &'i str,
}

/// An evolvable struct inside another: written with its size.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct Outer<'i> {
    pub tag: u16,
    pub inner: Inner<'i>,
    pub items: RefVec<'i, Inner<'i>>,
    pub after: u8,
}

/// Relocated `Option` and `Result` flags (`#[flag]`), also in an enum variant.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct Flagged<'i> {
    pub a: U3,
    #[flag]
    late: bool,
    #[flag]
    res: bool,
    pub early: Option<&'i str>,
    pub res: Result<u8, Error>,
    pub tagged: Tagged,
    pub late: Option<u16>,
}

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy), ww_repr = u1)]
pub enum Tagged {
    Plain,
    Pair {
        #[flag]
        second: bool,
        first: Option<u8>,
        second: Option<u8>,
    },
}

/// A tuple struct.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct Pair<'i>(pub u8, pub Option<&'i str>);

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Rgb(pub u8, pub u8, pub u8);

/// A unit struct.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Marker;

/// `sized`: no size of its own inside a parent, bits packed with the parent's.
#[derive_shrink_wrap(borrowed, owned, sized, derive(Debug, PartialEq, Clone, Copy))]
pub struct SizedPoint {
    pub x: i16,
    pub y: i16,
    pub visible: bool,
}

/// `final_structure`: no size of its own, may hold variable-length fields.
#[derive_shrink_wrap(owned, final_structure, derive(Debug, PartialEq, Clone))]
pub struct FinalHeader<'i> {
    pub version: u8,
    pub name: &'i str,
    pub crc: u16,
}

/// A generic struct (DER-14, API-43).
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Timed<T> {
    pub t: u32,
    pub value: T,
}

/// A const generic.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Window<const N: usize> {
    pub samples: [u8; N],
}

/// `sparse`: an `OptionAnyVec` of its fields, a gap in the slots.
#[derive_shrink_wrap(sparse, owned, derive(Debug, PartialEq, Clone, Default))]
pub struct Sparse<'i> {
    pub speed: Option<u16>,
    pub name: Option<&'i str>,
    #[slot = 5]
    pub samples: Option<RefVec<'i, i16>>,
    pub on: Option<bool>,
}

/// A `PhantomData` field takes no bits (DER-15).
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Quantity<U> {
    pub value: i32,
    pub _unit: core::marker::PhantomData<U>,
}

/// `validate`: a value just read is checked (SW-58).
#[derive_shrink_wrap(borrowed, owned, validate = Ordered::check, derive(Debug, PartialEq, Clone, Copy))]
pub struct Ordered {
    pub lo: u8,
    pub hi: u8,
}

impl Ordered {
    fn check(&self) -> Result<(), ShrinkWrapError> {
        if self.lo <= self.hi {
            Ok(())
        } else {
            Err(ShrinkWrapError::SubtypeOutOfRange)
        }
    }
}

/// `TailSize` (SW-18): the size of the rest of the value, filled in when written.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct Framed<'i> {
    pub magic: u16,
    pub size: TailSize<2>,
    pub name: &'i str,
    pub count: u32,
}

/// Self-reference through a list.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct Tree<'i> {
    pub label: &'i str,
    pub children: RefVec<'i, Tree<'i>>,
}

/// Self-reference through `RefBox`.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone), ww_repr = u4)]
pub enum Expr<'i> {
    Add(RefBox<'i, Expr<'i>>, RefBox<'i, Expr<'i>>),
    Neg(RefBox<'i, Expr<'i>>),
    Lit(i32),
}

// ---------------------------------------------------------------------------------------------------------------
// enums

/// Unit, tuple and struct variants, an explicit discriminant, a 4-bit `ww_repr`, `Unknown` added by default.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone), ww_repr = u4)]
pub enum Shape<'i> {
    Empty,
    Circle(u16),
    Rect { w: u8, h: u8, label: &'i str },
    Far = 9,
}

/// [Shape] with a variant appended: its bytes are an unknown variant to a reader of [Shape].
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone), ww_repr = u4)]
pub enum ShapeV2<'i> {
    Empty,
    Circle(u16),
    Rect { w: u8, h: u8, label: &'i str },
    Far = 9,
    Polygon(RefVec<'i, u8>) = 10,
}

/// 7-bit or 10-bit I2C address in 8 or 11 bits: a sub-byte discriminant, `self_describing`.
#[derive_shrink_wrap(
    borrowed,
    owned,
    derive(Debug, PartialEq, Clone, Copy),
    ww_repr = u1,
    self_describing
)]
pub enum I2cAddress {
    Seven(U7),
    Ten(U10),
}

/// `sized` enum, equal variants.
#[derive_shrink_wrap(
    borrowed,
    owned,
    derive(Debug, PartialEq, Clone, Copy),
    ww_repr = u8,
    sized
)]
pub enum Command {
    Stop(u16),
    Go(u16) = 20,
    Hold(u16) = 200,
}

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy), ww_repr = u2)]
pub enum Error {
    TooBig,
    Missing,
}

/// A nibble discriminant.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy), ww_repr = nib)]
pub enum Level {
    Low,
    High(u8) = 12,
}

/// A variant compiled out keeps its discriminant (DER-8): its bytes read as `EnumVariantDisabled`.
#[derive_shrink_wrap(
    borrowed,
    owned,
    derive(Debug, PartialEq, Clone, Copy),
    self_describing,
    ww_repr = unib32
)]
pub enum CfgSubset {
    A(u8),
    #[cfg(any())]
    B(u16),
    C,
}

// ---------------------------------------------------------------------------------------------------------------
// evolution

#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct ConfigV1<'i> {
    pub rate: u16,
    pub name: &'i str,
}

/// [ConfigV1] with fields appended: reads old data with the defaults.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct ConfigV2<'i> {
    pub rate: u16,
    pub name: &'i str,
    #[default = 7]
    pub timeout: u16,
    #[default = None]
    pub retries: Option<u8>,
    #[default = None]
    pub tags: Option<RefVec<'i, u8>>,
}

/// [ConfigV2] with `elide_defaults` (SW-85): the trailing fields at their defaults are left off the wire.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone), elide_defaults)]
pub struct ConfigElided<'i> {
    pub rate: u16,
    pub name: &'i str,
    #[default = 7]
    pub timeout: u16,
    #[default = None]
    pub retries: Option<u8>,
    #[default = None]
    pub tags: Option<RefVec<'i, u8>>,
}

// ---------------------------------------------------------------------------------------------------------------
// fixed layout (SW-44, SW-45): same bytes as the sw serdes, plus offsets and a C reader

#[derive_shrink_wrap(borrowed, owned, fixed_layout, derive(Debug, PartialEq, Clone, Copy))]
pub struct FixedNumbers {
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
    pub words: [u16; 2],
}

#[derive_shrink_wrap(borrowed, owned, fixed_layout, derive(Debug, PartialEq, Clone, Copy))]
pub struct FixedBits {
    pub a: bool,
    pub n: Nibble,
    pub b: U3,
    pub s: I5,
    pub x: u16,
    pub wide: U20,
    pub i: I12,
}

#[derive_shrink_wrap(borrowed, owned, fixed_layout, derive(Debug, PartialEq, Clone, Copy))]
pub struct FixedInner {
    pub id: u32,
    pub hash: [u8; 4],
}

#[derive_shrink_wrap(borrowed, owned, fixed_layout, derive(Debug, PartialEq, Clone, Copy))]
pub struct FixedOuter {
    pub tag: u8,
    pub inner: FixedInner,
    pub signed: [i16; 2],
}

/// A variable last field: an `Option` with its flag as a bit field.
#[derive_shrink_wrap(borrowed, owned, fixed_layout, derive(Debug, PartialEq, Clone, Copy))]
pub struct FixedMaybe {
    pub id: u16,
    pub on: bool,
    pub extra: Option<u32>,
}

#[derive_shrink_wrap(
    borrowed,
    owned,
    self_describing,
    fixed_layout,
    ww_repr = u8,
    derive(Debug, PartialEq, Clone, Copy)
)]
pub enum FixedOp {
    Stop = 1,
    Erase { block: u16 } = 4,
    Copy { dst: u16, src: u16 },
}

// ---------------------------------------------------------------------------------------------------------------
// Series section (SW-60)

#[derive_shrink_wrap(borrowed, owned, series, derive(Debug, PartialEq, Clone, Copy))]
pub struct Sample {
    pub t: u32,
    pub value: i16,
    pub ok: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// #[wire(W)] (DER-19): plain Rust integers, written as W; the API model shows W

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Wired {
    #[wire(I4)]
    pub small: i8,
    #[wire(UNib32)]
    pub count: u64,
    #[wire(U12)]
    pub raw: u16,
    pub last: bool,
}

#[derive_shrink_wrap(borrowed, owned, self_describing, ww_repr = u4, derive(Debug, PartialEq, Clone, Copy))]
pub enum WiredOp {
    Stop,
    Step(#[wire(I4)] i8),
    Set {
        #[wire(UNib32)]
        value: u32,
    },
}

#[derive_shrink_wrap(borrowed, owned, series, derive(Debug, PartialEq, Clone, Copy))]
pub struct WiredSample {
    pub t: u32,
    #[wire(I12)]
    pub value: i16,
}

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct WiredSigned {
    #[wire(INib32)]
    pub count: i64,
    pub last: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// #[cfg_attr(pred, wire(W))] and #[cfg_attr(pred, default = ..)] (API-60): read as if pred holds, the same bytes and
// API model as the plain attributes; a type crate with shrink_wrap optional writes them this way

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct GatedV1 {
    #[wire(I4)]
    pub small: i8,
    pub last: bool,
}

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct GatedV2 {
    #[cfg_attr(all(), wire(I4))]
    pub small: i8,
    pub last: bool,
    #[cfg_attr(all(), default = 3)]
    pub extra: u8,
}

// ---------------------------------------------------------------------------------------------------------------
// transparent (DER-18): a struct that is its one field on the wire, each case has the bytes of its plain twin

/// A wrapped `u64`, a tuple struct.
#[derive_shrink_wrap(
    borrowed,
    owned,
    transparent,
    series,
    derive(Debug, PartialEq, Clone, Copy)
)]
pub struct Count(pub u64);

/// A wrapped `UNib32`: self-describing, nibble-aligned.
#[derive_shrink_wrap(borrowed, owned, transparent, derive(Debug, PartialEq, Clone, Copy))]
pub struct Index(pub UNib32);

/// A wrapped `INib32`: self-describing, nibble-aligned, zigzag.
#[derive_shrink_wrap(borrowed, owned, transparent, derive(Debug, PartialEq, Clone, Copy))]
pub struct SignedIndex(pub INib32);

/// A wrapped `Nibble`: 4 bits, packed with its neighbours.
#[derive_shrink_wrap(
    borrowed,
    owned,
    transparent,
    derive(Debug, PartialEq, Clone, Copy, Default)
)]
pub struct Digit(pub Nibble);

/// A wrapped `f32` with named fields, generic over a unit that takes no bits.
#[derive_shrink_wrap(
    borrowed,
    owned,
    transparent,
    series,
    derive(Debug, PartialEq, Clone, Copy)
)]
pub struct Volts<U> {
    pub value: f32,
    pub _unit: core::marker::PhantomData<U>,
}

/// A wrapped string, borrowed.
#[derive_shrink_wrap(borrowed, owned, transparent, derive(Debug, PartialEq, Clone))]
pub struct Label<'i>(pub &'i str);

/// An `Unsized` parent of the wrappers.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct WrappedFields<'i> {
    pub count: Count,
    pub digit: Digit,
    pub index: Index,
    pub volts: Volts<Marker>,
    pub label: Label<'i>,
    pub end: u8,
}

/// `WrappedFields` with the plain fields.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct PlainFields<'i> {
    pub count: u64,
    pub digit: Nibble,
    pub index: UNib32,
    pub volts: f32,
    pub label: &'i str,
    pub end: u8,
}

/// A `sized` parent of the wrappers: their bits packed with the parent's.
#[derive_shrink_wrap(borrowed, owned, sized, derive(Debug, PartialEq, Clone, Copy))]
pub struct WrappedSized {
    pub on: bool,
    pub digit: Digit,
    pub count: Count,
    pub volts: Volts<Marker>,
}

/// An index into a table of samples next to a byte (STD-58): its `u32` alone.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct WithIndex {
    pub slot: ww_si::Index<ww_si::units::Sample, u32>,
    pub tag: u8,
}

/// Two nibble sequence numbers, the second the one after the first (STD-58): a nibble each.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct SeqPair {
    pub last: ww_si::Seq<ww_si::units::Frame, Nibble>,
    pub next: ww_si::Seq<ww_si::units::Frame, Nibble>,
}

/// `WrappedSized` with the plain fields.
#[derive_shrink_wrap(borrowed, owned, sized, derive(Debug, PartialEq, Clone, Copy))]
pub struct PlainSized {
    pub on: bool,
    pub digit: Nibble,
    pub count: u64,
    pub volts: f32,
}

/// A `Series` item with wrapped fields: the columns of the plain ones.
#[derive_shrink_wrap(borrowed, owned, series, derive(Debug, PartialEq, Clone, Copy))]
pub struct WrappedSample {
    pub t: Count,
    pub volts: Volts<Marker>,
}

/// `WrappedSample` with the plain fields.
#[derive_shrink_wrap(borrowed, owned, series, derive(Debug, PartialEq, Clone, Copy))]
pub struct PlainSample {
    pub t: u64,
    pub volts: f32,
}

// ---------------------------------------------------------------------------------------------------------------
// signatures (EVO-69): corpus.json's `signatures` seal both signatures of these, so their doc comments, names and
// fields never change

/// A definition with docs on itself, its field and its enum's variants: its shape signature and its signature with
/// docs differ.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Signed {
    /// A field's doc comment.
    pub level: SignedLevel,
    pub raw: u16,
}

/// The level of [Signed].
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy), ww_repr = nib)]
pub enum SignedLevel {
    /// A variant's doc comment.
    Off,
    On(u8),
}

#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone, Copy))]
pub struct Unsigned {
    pub raw: u16,
}

// ---------------------------------------------------------------------------------------------------------------
// not in the API model: their own format or types the model has no form for

/// `head_tail` (SW-46): a wire format of its own, no sw serdes, so it can't be in an API.
#[derive_shrink_wrap(head_tail, derive(Clone, Copy, Debug, PartialEq))]
pub struct HtRecord<'i> {
    pub ch: u8,
    pub maybe: Option<u16>,
    pub list: List<'i, u16>,
    pub name: &'i str,
    pub on: bool,
}

/// `TailBytes` (SW-9) as the last field.
#[derive_shrink_wrap(owned, derive(Debug))]
pub struct WithTail<'i> {
    pub kind: u8,
    pub rest: TailBytes<'i>,
}

// BEGIN shape types (TEST-37): generated by `just conformance-update` from tests/conformance/src/shapes.rs

/// Shape cases (TEST-37): a byte list, `RefVec<'i, u8>` / `Vec<u8>`, at a byte, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeBytesAlignedLast<'i> {
    pub x: RefVec<'i, u8>,
}

/// Shape cases (TEST-37): a byte list, `RefVec<'i, u8>` / `Vec<u8>`, at a byte, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeBytesAlignedBool<'i> {
    pub x: RefVec<'i, u8>,
    pub z: bool,
}

/// Shape cases (TEST-37): a byte list, `RefVec<'i, u8>` / `Vec<u8>`, after a bool, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeBytesMidLast<'i> {
    pub a: bool,
    pub x: RefVec<'i, u8>,
}

/// Shape cases (TEST-37): a byte list, `RefVec<'i, u8>` / `Vec<u8>`, after a bool, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeBytesMidBool<'i> {
    pub a: bool,
    pub x: RefVec<'i, u8>,
    pub z: bool,
}

/// Shape cases (TEST-37): a list of multi-byte numbers, `RefVec<'i, u16>` / `Vec<u16>`, at a byte, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecAlignedLast<'i> {
    pub x: RefVec<'i, u16>,
}

/// Shape cases (TEST-37): a list of multi-byte numbers, `RefVec<'i, u16>` / `Vec<u16>`, at a byte, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecAlignedBool<'i> {
    pub x: RefVec<'i, u16>,
    pub z: bool,
}

/// Shape cases (TEST-37): a list of multi-byte numbers, `RefVec<'i, u16>` / `Vec<u16>`, after a bool, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecMidLast<'i> {
    pub a: bool,
    pub x: RefVec<'i, u16>,
}

/// Shape cases (TEST-37): a list of multi-byte numbers, `RefVec<'i, u16>` / `Vec<u16>`, after a bool, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecMidBool<'i> {
    pub a: bool,
    pub x: RefVec<'i, u16>,
    pub z: bool,
}

/// Shape cases (TEST-37): a list of bits, `RefVec<'i, bool>` / `Vec<bool>`, at a byte, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecBoolAlignedLast<'i> {
    pub x: RefVec<'i, bool>,
}

/// Shape cases (TEST-37): a list of bits, `RefVec<'i, bool>` / `Vec<bool>`, at a byte, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecBoolAlignedBool<'i> {
    pub x: RefVec<'i, bool>,
    pub z: bool,
}

/// Shape cases (TEST-37): a list of bits, `RefVec<'i, bool>` / `Vec<bool>`, after a bool, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecBoolMidLast<'i> {
    pub a: bool,
    pub x: RefVec<'i, bool>,
}

/// Shape cases (TEST-37): a list of bits, `RefVec<'i, bool>` / `Vec<bool>`, after a bool, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecBoolMidBool<'i> {
    pub a: bool,
    pub x: RefVec<'i, bool>,
    pub z: bool,
}

/// Shape cases (TEST-37): a list of strings, `RefVec<'i, &'i str>` / `Vec<String>`, at a byte, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecStrAlignedLast<'i> {
    pub x: RefVec<'i, &'i str>,
}

/// Shape cases (TEST-37): a list of strings, `RefVec<'i, &'i str>` / `Vec<String>`, at a byte, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecStrAlignedBool<'i> {
    pub x: RefVec<'i, &'i str>,
    pub z: bool,
}

/// Shape cases (TEST-37): a list of strings, `RefVec<'i, &'i str>` / `Vec<String>`, after a bool, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecStrMidLast<'i> {
    pub a: bool,
    pub x: RefVec<'i, &'i str>,
}

/// Shape cases (TEST-37): a list of strings, `RefVec<'i, &'i str>` / `Vec<String>`, after a bool, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeVecStrMidBool<'i> {
    pub a: bool,
    pub x: RefVec<'i, &'i str>,
    pub z: bool,
}

/// Shape cases (TEST-37): a string, `&'i str` / `String`, at a byte, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeStrAlignedLast<'i> {
    pub x: &'i str,
}

/// Shape cases (TEST-37): a string, `&'i str` / `String`, at a byte, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeStrAlignedBool<'i> {
    pub x: &'i str,
    pub z: bool,
}

/// Shape cases (TEST-37): a string, `&'i str` / `String`, after a bool, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeStrMidLast<'i> {
    pub a: bool,
    pub x: &'i str,
}

/// Shape cases (TEST-37): a string, `&'i str` / `String`, after a bool, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeStrMidBool<'i> {
    pub a: bool,
    pub x: &'i str,
    pub z: bool,
}

/// Shape cases (TEST-37): an optional byte list, `Option<RefVec<'i, u8>>`: empty is `None`, one `Some` of an empty list, many `Some` of three bytes, at a byte, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeOptionAlignedLast<'i> {
    pub x: Option<RefVec<'i, u8>>,
}

/// Shape cases (TEST-37): an optional byte list, `Option<RefVec<'i, u8>>`: empty is `None`, one `Some` of an empty list, many `Some` of three bytes, at a byte, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeOptionAlignedBool<'i> {
    pub x: Option<RefVec<'i, u8>>,
    pub z: bool,
}

/// Shape cases (TEST-37): an optional byte list, `Option<RefVec<'i, u8>>`: empty is `None`, one `Some` of an empty list, many `Some` of three bytes, after a bool, last.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeOptionMidLast<'i> {
    pub a: bool,
    pub x: Option<RefVec<'i, u8>>,
}

/// Shape cases (TEST-37): an optional byte list, `Option<RefVec<'i, u8>>`: empty is `None`, one `Some` of an empty list, many `Some` of three bytes, after a bool, followed by a bool.
#[derive_shrink_wrap(owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeOptionMidBool<'i> {
    pub a: bool,
    pub x: Option<RefVec<'i, u8>>,
    pub z: bool,
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, at a byte, last.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray0AlignedLast {
    pub x: [u8; 0],
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, at a byte, last.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray1AlignedLast {
    pub x: [u8; 1],
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, at a byte, last.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray3AlignedLast {
    pub x: [u8; 3],
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, at a byte, followed by a bool.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray0AlignedBool {
    pub x: [u8; 0],
    pub z: bool,
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, at a byte, followed by a bool.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray1AlignedBool {
    pub x: [u8; 1],
    pub z: bool,
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, at a byte, followed by a bool.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray3AlignedBool {
    pub x: [u8; 3],
    pub z: bool,
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, after a bool, last.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray0MidLast {
    pub a: bool,
    pub x: [u8; 0],
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, after a bool, last.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray1MidLast {
    pub a: bool,
    pub x: [u8; 1],
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, after a bool, last.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray3MidLast {
    pub a: bool,
    pub x: [u8; 3],
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, after a bool, followed by a bool.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray0MidBool {
    pub a: bool,
    pub x: [u8; 0],
    pub z: bool,
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, after a bool, followed by a bool.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray1MidBool {
    pub a: bool,
    pub x: [u8; 1],
    pub z: bool,
}

/// Shape cases (TEST-37): a byte array, `[u8; N]`, of 0, 1 and 3 bytes, after a bool, followed by a bool.
#[derive_shrink_wrap(borrowed, owned, derive(Debug, PartialEq, Clone))]
pub struct FieldShapeArray3MidBool {
    pub a: bool,
    pub x: [u8; 3],
    pub z: bool,
}

/// Shape cases (TEST-37): the rest of the buffer, `TailBytes<'i>` / `TailBytesOwned`, last only, at a byte, last.
#[derive_shrink_wrap(owned, derive(Debug))]
pub struct FieldShapeTailAlignedLast<'i> {
    pub x: TailBytes<'i>,
}

/// Shape cases (TEST-37): the rest of the buffer, `TailBytes<'i>` / `TailBytesOwned`, last only, after a bool, last.
#[derive_shrink_wrap(owned, derive(Debug))]
pub struct FieldShapeTailMidLast<'i> {
    pub a: bool,
    pub x: TailBytes<'i>,
}
// END shape types

// --8<-- [start:enum_set_type]
/// The variants of a set, `EnumSet<Channel>`: bit `n` is the variant with discriminant `n`.
#[derive(enumset::EnumSetType, Debug)]
pub enum Channel {
    A,
    B,
    C,
    D,
}
// --8<-- [end:enum_set_type]

/// A set whose last variant has the highest bit of the mask.
#[derive(enumset::EnumSetType, Debug)]
pub enum SparseBits {
    Low = 0,
    Mid = 5,
    High = 31,
}

// `enumset` derives these two, so their wire hashes are written by hand: the bits of the set
impl<L> wire_hash::WireHash<L> for Channel {
    const WIRE_HASH: Option<u64> = wire_hash::named("A=0 B=1 C=2 D=3");
}

impl<L> wire_hash::WireHash<L> for SparseBits {
    const WIRE_HASH: Option<u64> = wire_hash::named("Low=0 Mid=5 High=31");
}
