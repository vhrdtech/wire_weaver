//! The Rust derive's side of every case: the value as the Rust type `#[derive_shrink_wrap]` generates (owned),
//! encoded with `SerializeShrinkWrapOwned` and compared with the golden bytes decoded with
//! `DeserializeShrinkWrapOwned`. The borrowed types are a consumer of their own, `crate::borrowed`.
//!
//! A case here has the name of its corpus case; the corpus test checks both lists have the same names.

// `conformance_api::Error` is the test API's own error enum, `wire_weaver::prelude::Error` the handler-side one
use conformance_api::{Error, *};
use core::fmt::Debug;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::enum_set::EnumSet;
use wire_weaver::shrink_wrap::series::SeriesOwned;
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::shrink_wrap::{
    ArrayString, ArrayVec, DeserializeShrinkWrapOwned, Error as SwError, SerializeShrinkWrapOwned,
    UVlq32, UVlq64,
};
use ww_chorus as chorus;
use ww_client_server::extended::ExtendedKindOwned;
use ww_client_server::hold::{self, HoldOpOwned};
use ww_client_server::mount::LoadCount;
use ww_client_server::{ErrorKindOwned, ErrorOwned};

type Enc = Box<dyn Fn() -> Result<Vec<u8>, String>>;
type Dec = Box<dyn Fn(&[u8]) -> Decoded>;

/// What decoding the golden bytes gave.
pub enum Decoded {
    /// The case's value.
    Equal,
    /// Another value.
    Differs(String),
    /// An error.
    Failed(String),
}

fn compare<T: Debug>(
    got: Result<T, SwError>,
    eq: impl Fn(&T) -> bool,
    want: impl Debug,
) -> Decoded {
    match got {
        Ok(got) if eq(&got) => Decoded::Equal,
        Ok(got) => Decoded::Differs(format!("decoded {got:?}, expected {want:?}")),
        Err(e) => Decoded::Failed(format!("{e:?}")),
    }
}
pub struct Typed {
    pub name: &'static str,
    /// The value's bytes, or why it can't be encoded.
    pub encode: Enc,
    /// The golden bytes decoded and compared with the value.
    pub decode: Dec,
}

pub(crate) fn case<T>(name: &'static str, value: T) -> Typed
where
    T: SerializeShrinkWrapOwned + DeserializeShrinkWrapOwned + PartialEq + Debug + Clone + 'static,
{
    let v = value.clone();
    Typed {
        name,
        encode: Box::new(move || v.to_ww_bytes_owned().map_err(|e| format!("{e:?}"))),
        decode: Box::new(move |bytes| {
            compare(T::from_ww_bytes_owned(bytes), |got| *got == value, &value)
        }),
    }
}

/// A type without `Clone` / `PartialEq` (`TailBytesOwned`): compared by its `Debug` text.
pub(crate) fn case_debug<T>(name: &'static str, value: fn() -> T) -> Typed
where
    T: SerializeShrinkWrapOwned + DeserializeShrinkWrapOwned + Debug + 'static,
{
    Typed {
        name,
        encode: Box::new(move || value().to_ww_bytes_owned().map_err(|e| format!("{e:?}"))),
        decode: Box::new(move |bytes| {
            let want = value();
            compare(
                T::from_ww_bytes_owned(bytes),
                |got| format!("{got:?}") == format!("{want:?}"),
                &want,
            )
        }),
    }
}

/// A borrowed-only type without a lifetime (`wire_weaver::DisconnectReason`): its borrowed traits, both ways.
fn case_borrowed_only<T>(name: &'static str, value: T) -> Typed
where
    T: SerializeShrinkWrap
        + for<'i> DeserializeShrinkWrap<'i>
        + PartialEq
        + Debug
        + Copy
        + Send
        + Sync
        + 'static,
{
    Typed {
        name,
        encode: Box::new(move || {
            let mut buf = [0u8; 64];
            value
                .to_ww_bytes(&mut buf)
                .map(|b| b.to_vec())
                .map_err(|e| format!("{e:?}"))
        }),
        decode: Box::new(move |bytes| compare(T::from_ww_bytes(bytes), |got| *got == value, value)),
    }
}

/// A `head_tail` type (SW-46): `to_head_tail` / `from_head_tail`, its own format.
fn case_head_tail(name: &'static str, value: HtRecord<'static>) -> Typed {
    Typed {
        name,
        encode: Box::new(move || {
            let mut buf = [0u8; 256];
            let n = value.to_head_tail(&mut buf).map_err(|e| format!("{e:?}"))?;
            Ok(buf[..n].to_vec())
        }),
        decode: Box::new(move |bytes| {
            compare(HtRecord::from_head_tail(bytes), |got| *got == value, value)
        }),
    }
}

fn s(v: &str) -> String {
    v.to_string()
}

fn array_vec<T: Copy, const N: usize>(items: &[T]) -> ArrayVec<T, N> {
    let mut v = ArrayVec::default();
    for item in items {
        v.push(*item).expect("at most N items");
    }
    v
}

fn inner(id: u8, note: &str) -> InnerOwned {
    InnerOwned { id, note: s(note) }
}

fn shape_rect() -> ShapeOwned {
    ShapeOwned::Rect {
        w: 1,
        h: 2,
        label: s("rect"),
    }
}

fn config_v1() -> ConfigV1Owned {
    ConfigV1Owned {
        rate: 1000,
        name: s("abc"),
    }
}

fn config_v2() -> ConfigV2Owned {
    ConfigV2Owned {
        rate: 1000,
        name: s("abc"),
        timeout: 20,
        retries: Some(9),
        tags: Some(vec![1, 2]),
    }
}

fn tree() -> TreeOwned {
    let leaf = |label: &str| TreeOwned {
        label: s(label),
        children: vec![],
    };
    TreeOwned {
        label: s("root"),
        children: vec![
            leaf("a"),
            TreeOwned {
                label: s("b"),
                children: vec![leaf("c")],
            },
        ],
    }
}

fn nib(v: u8) -> Nibble {
    Nibble::new(v).unwrap()
}

fn volts(value: f32) -> Volts<Marker> {
    Volts {
        value,
        _unit: core::marker::PhantomData,
    }
}

fn u3(v: u8) -> U3 {
    U3::new(v).unwrap()
}

fn resource(index: u32) -> ww_client_server::ResourceIndex {
    ww_client_server::ResourceIndex::new(UNib32(index))
}

fn chorus_node_info(serial: Option<&str>) -> chorus::ww_chorus_api::NodeInfoOwned {
    use chorus::ww_chorus_api::{GroupId, Membership, NodeInfoOwned, Rank, UniqueId};
    use wire_weaver::ww_version::{ApiHashOwned, VersionOwned, WireVersion};
    NodeInfoOwned {
        unique_id: UniqueId([0x5a; 16]),
        api_hash: ApiHashOwned {
            hash: vec![0x12, 0x34],
        },
        bus_wire: WireVersion::new(1, 0),
        firmware: VersionOwned::new(1, 2, 3),
        groups: vec![Membership {
            group: GroupId(1),
            rank: Rank::new(2),
        }],
        serial: serial.map(str::to_owned),
    }
}

fn chorus_item(trait_gid: u32, item: u32) -> chorus::ChorusTargetOwned {
    chorus::ChorusTargetOwned::Item {
        trait_gid: wire_weaver::ww_version::GlobalTypeId::new(trait_gid),
        item: resource(item),
    }
}

pub fn table() -> Vec<Typed> {
    vec![
        // numbers
        case("int.u8.zero", 0u8),
        case("int.u8.max", u8::MAX),
        case("int.u16.le", 0xBEEFu16),
        case("int.u32.le", 0xDEAD_BEEFu32),
        case("int.u64.max", u64::MAX),
        case("int.u128.max", u128::MAX),
        case("int.i8.min", i8::MIN),
        case("int.i16.negative", -300i16),
        case("int.i32.negative", -70_000i32),
        case("int.i64.min", i64::MIN),
        case("int.i128.min", i128::MIN),
        case("float.f32", 1.5f32),
        case("float.f64", -2.25f64),
        case("bool.true", true),
        case("bool.false", false),
        case("unib32.one_nibble", UNib32(7)),
        case("unib32.two_nibbles", UNib32(8)),
        case("unib32.max", UNib32(u32::MAX)),
        case("char.ascii", 'a'),
        case("char.greek", '\u{3b1}'),
        case("char.cjk", '\u{4e2d}'),
        case("char.emoji", '\u{1f600}'),
        case("char.max", char::MAX),
        case("char.surrogate.rejected", 'a'),
        case("char.surrogate_last.rejected", 'a'),
        case("char.above_max.rejected", 'a'),
        case("enum_set.empty", EnumSet::<Channel>::empty()),
        case("enum_set.one", EnumSet::only(Channel::C)),
        case("enum_set.some", Channel::A | Channel::D),
        case("enum_set.all", EnumSet::<Channel>::all()),
        case("enum_set.sparse.high", SparseBits::Low | SparseBits::High),
        case("enum_set.sparse.all", EnumSet::<SparseBits>::all()),
        case("inib32.one_nibble", INib32(-1)),
        case("inib32.two_nibbles", INib32(4)),
        case("inib32.min", INib32(i32::MIN)),
        case("inib32.max", INib32(i32::MAX)),
        case("uvlq32.two_bytes", UVlq32(128)),
        case("uvlq64.max", UVlq64(u64::MAX)),
        case("bits.nibble", Nibble::new(0xA).unwrap()),
        case("bits.u4", U4::new(9).unwrap()),
        case("bits.u10", U10::new(0x2AB).unwrap()),
        case("bits.u20", U20::new(0xF_EDCB).unwrap()),
        case("bits.i5", I5::new(-7).unwrap()),
        case("bits.i12", I12::new(-2).unwrap()),
        // lists and strings
        case("str.empty", s("")),
        case("str.ascii", s("hello")),
        case("str.utf8", s("größe")),
        case(
            "str.array_string",
            ArrayString::<8>::try_from("hello").unwrap(),
        ),
        case("bytes.empty", Vec::<u8>::new()),
        case("bytes.three", vec![1u8, 2, 3]),
        case("vec.u16", vec![1u16, 0xFFFF]),
        case("vec.u16.five", vec![1u16, 2, 3, 4, 5]),
        case("vec.array_vec", array_vec::<u16, 4>(&[1, 0xFFFF])),
        case("vec.string", vec![s("a"), s("bc")]),
        case("vec.bool", vec![true, false, true]),
        case("vec.option", vec![Some(1u8), None, Some(3)]),
        case("vec.vec", vec![vec![1u8], vec![], vec![2, 3]]),
        case(
            "max_len.str.at_bound",
            MaxLen::<String, 4>::new_unchecked(s("abcd")),
        ),
        case(
            "max_len.str.over_bound",
            MaxLen::<String, 4>::new_unchecked(s("abcde")),
        ),
        case(
            "max_len.str.over_bound_bytes",
            MaxLen::<String, 4>::new_unchecked(s("abcde")),
        ),
        case(
            "max_len.bytes",
            MaxLen::<Vec<u8>, 3>::new_unchecked(vec![7, 8, 9]),
        ),
        case("array_vec.u16", array_vec::<u16, 4>(&[1, 0xFFFF])),
        case("array_vec.u16.over_bound_bytes", ArrayVec::<u16, 4>::default()),
        case(
            "array_vec.struct",
            array_vec::<Rgb, 2>(&[Rgb(1, 2, 3), Rgb(4, 5, 6)]),
        ),
        // composites
        case("option.none", None::<u8>),
        case("option.some", Some(5u8)),
        case("option.str", Some(s("hi"))),
        case("option.option.some_some", Some(Some(5u8))),
        case("option.option.some_none", Some(None::<u8>)),
        case("result.ok", Ok::<u8, Error>(7)),
        case("result.err", Err::<u8, Error>(Error::Missing)),
        case("array.u16", [1u16, 2, 0xFFFF]),
        case("array.bool", [true, false, true]),
        case("tuple", (7u8, 100_000u32, true)),
        case("range", 3u16..10),
        case("range_inclusive", -5i8..=5),
        // structs
        case(
            "struct.bits",
            Bits {
                on: true,
                small: U4::new(9).unwrap(),
                signed: I5::new(-7).unwrap(),
                nib: Nibble::new(0xA).unwrap(),
                byte: 0x42,
                wide: U10::new(0x3FF).unwrap(),
                last: true,
            },
        ),
        case(
            "struct.nested",
            OuterOwned {
                tag: 0x1234,
                inner: inner(3, "note"),
                items: vec![inner(1, ""), inner(2, "x")],
                after: 0xAA,
            },
        ),
        case("struct.bytes.empty_end", BytesEndOwned { a: true, b: vec![] }),
        case("struct.bytes.empty_mid", BytesMidOwned { a: true, b: vec![], c: true }),
        case("struct.bytes.mid", BytesMidOwned { a: true, b: vec![7], c: true }),
        case(
            "struct.flags.relocated",
            FlaggedOwned {
                a: u3(5),
                early: Some(s("hi")),
                res: Ok(7),
                tagged: Tagged::Pair {
                    first: Some(1),
                    second: None,
                },
                late: Some(300),
            },
        ),
        case(
            "struct.flags.relocated_other",
            FlaggedOwned {
                a: u3(0),
                early: None,
                res: Err(Error::TooBig),
                tagged: Tagged::Pair {
                    first: None,
                    second: Some(2),
                },
                late: None,
            },
        ),
        case("struct.tuple", PairOwned(7, Some(s("hi")))),
        case("struct.tuple.none", PairOwned(0, None)),
        case("struct.tuple.plain", Rgb(1, 2, 3)),
        case(
            "struct.owned_bounded",
            OwnedBounded {
                codes: array_vec::<u8, 3>(&[4, 5]),
                name: ArrayString::try_from("ab").unwrap(),
            },
        ),
        case("struct.unit", Marker),
        case("args.one", ArgsOneArgs { a: 5 }),
        case("args.plain", ArgsPlainArgs { a: 1, b: 300 }),
        case("args.flatten", ArgsPair { a: 1, b: 300 }),
        case(
            "args.defaults.given",
            ArgsDefaultsArgs {
                a: 5,
                b: 9,
                c: Some(1),
            },
        ),
        case(
            "args.defaults.left_out",
            ArgsDefaultsArgs {
                a: 5,
                b: 7,
                c: None,
            },
        ),
        case(
            "struct.sized",
            SizedPoint {
                x: -1,
                y: 300,
                visible: true,
            },
        ),
        case(
            "struct.final_structure",
            FinalHeaderOwned {
                version: 1,
                name: s("fw"),
                crc: 0xBEEF,
            },
        ),
        case(
            "struct.generic",
            Timed {
                t: 7,
                value: 300u16,
            },
        ),
        case("struct.generic_const", Window { samples: [1, 2, 3] }),
        case(
            "struct.phantom",
            Quantity::<Marker> {
                value: -5,
                _unit: core::marker::PhantomData,
            },
        ),
        case("struct.validate.ok", Ordered { lo: 1, hi: 2 }),
        case("struct.validate.rejected", Ordered { lo: 1, hi: 2 }),
        case(
            "struct.tail_size",
            FramedOwned {
                magic: 0xABCD,
                size: TailSize(7),
                name: s("ab"),
                count: 7,
            },
        ),
        case("struct.sparse.empty", SparseOwned::default()),
        case(
            "struct.sparse.slots",
            SparseOwned {
                speed: Some(1500),
                name: None,
                samples: Some(vec![-1, 0, 1000]),
                on: Some(true),
            },
        ),
        case("struct.recursive.list", tree()),
        case(
            "struct.recursive.box",
            ExprOwned::Add(
                Box::new(ExprOwned::Lit(2)),
                Box::new(ExprOwned::Neg(Box::new(ExprOwned::Lit(3)))),
            ),
        ),
        // enums
        case("enum.unit", ShapeOwned::Empty),
        case("enum.tuple", ShapeOwned::Circle(5)),
        case("enum.struct", shape_rect()),
        case("enum.explicit_discriminant", ShapeOwned::Far),
        case("enum.unknown_variant", ShapeOwned::Unknown(10)),
        case("enum.appended_variant", ShapeV2Owned::Polygon(vec![1, 2])),
        case(
            "enum.sub_byte.seven",
            I2cAddress::Seven(U7::new(0x50).unwrap()),
        ),
        case(
            "enum.sub_byte.ten",
            I2cAddress::Ten(U10::new(0x3FF).unwrap()),
        ),
        case("enum.sized", Command::Go(513)),
        case("enum.sized.wide_discriminant", Command::Hold(1)),
        case("enum.u2", Error::TooBig),
        case("enum.nibble.unit", Level::Low),
        case("enum.nibble.payload", Level::High(7)),
        case("enum.cfg.kept", CfgSubset::A(5)),
        case("enum.cfg.kept_after_gap", CfgSubset::C),
        case("enum.cfg.compiled_out", CfgSubset::C),
        // evolution
        case("evolution.v1", config_v1()),
        case("evolution.v2", config_v2()),
        case(
            "evolution.new_reads_old",
            ConfigV2Owned {
                rate: 1000,
                name: s("abc"),
                timeout: 7,
                retries: None,
                tags: None,
            },
        ),
        case("evolution.old_reads_new", config_v1()),
        case(
            "evolution.elide_defaults.elided",
            ConfigElidedOwned {
                rate: 1000,
                name: s("abc"),
                timeout: 7,
                retries: None,
                tags: None,
            },
        ),
        case(
            "evolution.elide_defaults.partial",
            ConfigElidedOwned {
                rate: 1000,
                name: s("abc"),
                timeout: 20,
                retries: Some(9),
                tags: None,
            },
        ),
        case(
            "evolution.elide_defaults.non_default_after",
            ConfigElidedOwned {
                rate: 1000,
                name: s("abc"),
                timeout: 7,
                retries: None,
                tags: Some(vec![1, 2]),
            },
        ),
        // fixed layout
        case(
            "fixed.numbers",
            FixedNumbers {
                a: 0x12,
                b: 0x3456,
                c: 0x789A_BCDE,
                d: 0x0102_0304_0506_0708,
                e: -2,
                f: -300,
                g: -70_000,
                h: i64::MIN + 1,
                x: 0.25,
                y: -2.5,
                words: [0xAAAA, 7],
            },
        ),
        case(
            "fixed.bits",
            FixedBits {
                a: true,
                n: Nibble::new(0xA).unwrap(),
                b: u3(5),
                s: I5::new(-3).unwrap(),
                x: 0x1234,
                wide: U20::new(0xF_EDCB).unwrap(),
                i: I12::new(-2).unwrap(),
            },
        ),
        case(
            "fixed.nested",
            FixedOuter {
                tag: 9,
                inner: FixedInner {
                    id: 0xCAFE,
                    hash: [1, 2, 3, 4],
                },
                signed: [-1, 2],
            },
        ),
        case(
            "fixed.option.none",
            FixedMaybe {
                id: 0x0102,
                on: true,
                extra: None,
            },
        ),
        case(
            "fixed.option.some",
            FixedMaybe {
                id: 0x0102,
                on: false,
                extra: Some(0xDEAD_BEEF),
            },
        ),
        case("fixed.enum.unit", FixedOp::Stop),
        case(
            "fixed.enum.fields",
            FixedOp::Copy {
                dst: 0x10,
                src: 0x2030,
            },
        ),
        // Series
        case("series.u16", SeriesOwned(vec![1u16, 2, 3, 100])),
        case(
            "series.struct",
            SeriesOwned(vec![
                Sample {
                    t: 0,
                    value: -5,
                    ok: true,
                },
                Sample {
                    t: 10,
                    value: -4,
                    ok: true,
                },
                Sample {
                    t: 20,
                    value: 7,
                    ok: false,
                },
            ]),
        ),
        // the wire(W) attribute (DER-19)
        case(
            "wire.struct",
            Wired {
                small: -7,
                count: 300,
                raw: 0xABC,
                last: true,
            },
        ),
        case(
            "wire.struct.out_of_range",
            Wired {
                small: 9,
                count: 0,
                raw: 0,
                last: false,
            },
        ),
        case(
            "wire.struct.signed",
            WiredSigned {
                count: -70_000,
                last: true,
            },
        ),
        case(
            "wire.struct.signed.out_of_range",
            WiredSigned {
                count: i32::MIN as i64 - 1,
                last: false,
            },
        ),
        case("wire.enum.tuple", WiredOp::Step(-3)),
        case("wire.enum.named", WiredOp::Set { value: 70_000 }),
        case(
            "wire.series",
            SeriesOwned(vec![
                WiredSample { t: 0, value: -5 },
                WiredSample { t: 10, value: 2047 },
                WiredSample {
                    t: 20,
                    value: -2048,
                },
            ]),
        ),
        // the derive's field attributes behind cfg_attr (API-60)
        case(
            "cfg_attr.v1",
            GatedV1 {
                small: -7,
                last: true,
            },
        ),
        case(
            "cfg_attr.v2",
            GatedV2 {
                small: -7,
                last: true,
                extra: 5,
            },
        ),
        case(
            "cfg_attr.new_reads_old",
            GatedV2 {
                small: -7,
                last: true,
                extra: 3,
            },
        ),
        // transparent (DER-18), each with the bytes of its plain twin
        case("transparent.u64", Count(u64::MAX)),
        case("transparent.unib32", Index(UNib32(u32::MAX))),
        case("transparent.inib32", SignedIndex(INib32(i32::MAX))),
        case(
            "transparent.fields.plain",
            PlainFieldsOwned {
                count: 300,
                digit: nib(10),
                index: UNib32(8),
                volts: 1.5,
                label: s("hi"),
                end: 7,
            },
        ),
        case(
            "transparent.fields",
            WrappedFieldsOwned {
                count: Count(300),
                digit: Digit(nib(10)),
                index: Index(UNib32(8)),
                volts: volts(1.5),
                label: LabelOwned(s("hi")),
                end: 7,
            },
        ),
        case(
            "transparent.sized.plain",
            PlainSized {
                on: true,
                digit: nib(5),
                count: 1,
                volts: -2.0,
            },
        ),
        case(
            "transparent.sized",
            WrappedSized {
                on: true,
                digit: Digit(nib(5)),
                count: Count(1),
                volts: volts(-2.0),
            },
        ),
        case(
            "transparent.vec.unib32.plain",
            vec![UNib32(7), UNib32(8), UNib32(300)],
        ),
        case(
            "transparent.vec.unib32",
            vec![Index(UNib32(7)), Index(UNib32(8)), Index(UNib32(300))],
        ),
        case(
            "transparent.vec.inib32.plain",
            vec![INib32(-4), INib32(4), INib32(-150)],
        ),
        case(
            "transparent.vec.inib32",
            vec![
                SignedIndex(INib32(-4)),
                SignedIndex(INib32(4)),
                SignedIndex(INib32(-150)),
            ],
        ),
        case("transparent.vec.nibble.plain", vec![nib(1), nib(2), nib(3)]),
        case(
            "transparent.vec.nibble",
            vec![Digit(nib(1)), Digit(nib(2)), Digit(nib(3))],
        ),
        case("transparent.option.plain", Some(300u64)),
        case("transparent.option", Some(Count(300))),
        case("transparent.array.plain", [nib(1), nib(2), nib(3)]),
        case(
            "transparent.array",
            [Digit(nib(1)), Digit(nib(2)), Digit(nib(3))],
        ),
        case(
            "transparent.series.plain",
            SeriesOwned(vec![1u64, 2, 3, 100]),
        ),
        case(
            "transparent.series",
            SeriesOwned(vec![Count(1), Count(2), Count(3), Count(100)]),
        ),
        case(
            "transparent.series.struct.plain",
            SeriesOwned(vec![
                PlainSample { t: 0, volts: 1.5 },
                PlainSample { t: 10, volts: 2.0 },
            ]),
        ),
        case(
            "transparent.series.struct",
            SeriesOwned(vec![
                WrappedSample {
                    t: Count(0),
                    volts: volts(1.5),
                },
                WrappedSample {
                    t: Count(10),
                    volts: volts(2.0),
                },
            ]),
        ),
        // not in the API model
        case_head_tail(
            "head_tail.struct",
            HtRecord {
                ch: 7,
                maybe: Some(0x0304),
                list: wire_weaver::shrink_wrap::head_tail::List::new(&[0x0A0B, 2]),
                name: "ab",
                on: true,
            },
        ),
        // ww_link's own message, not in the API model
        case_debug("device_info.ordinary", || device_info(false, None)),
        case_debug("device_info.no_observe_samples", || device_info(true, None)),
        case_debug("device_info.wire_version", || {
            device_info(false, Some(ww_link::WireVersion::new(2, 3)))
        }),
        // the device reads request contexts (SRV-47), appended after the wire version
        case_debug("device_info.request_context", || ww_link::DeviceInfoOwned {
            request_context: true,
            ..device_info(false, Some(ww_link::WireVersion::new(2, 3)))
        }),
        // the frames of requests the device takes at a time (TR-37), appended after request_context
        case_debug("device_info.rx_frames", || ww_link::DeviceInfoOwned {
            rx_frames: 3,
            ..device_info(false, Some(ww_link::WireVersion::new(2, 3)))
        }),
        case_debug("link_setup.without_meta", || link_setup(None, None)),
        case_debug("link_setup.wire_version", || {
            link_setup(None, Some(ww_link::WireVersion::new(2, 3)))
        }),
        // the host's ww_client_server wire version (SRV-47), appended after the API's
        case_debug("link_setup.model_wire", || ww_link::LinkSetupOwned {
            // a fixed version, not ww_client_server's WIRE_VERSION: the golden bytes must not change with it
            host_model_wire: Some(ww_link::WireVersion::new(2, 1)),
            ..link_setup(None, Some(ww_link::WireVersion::new(2, 3)))
        }),
        case_debug("link_setup.with_meta", || {
            link_setup(Some(ww_link::ClientMetaOwned {
                program: "ww".into(),
                app_version: "0.5.1".into(),
                label: "bench".into(),
                kind: ww_link::ClientKind::Notebook,
                pid: 4711,
                user: "roman".into(),
                host: "pc1".into(),
                purpose: Some("dfu".into()),
                instance_id: 0x0102_0304_0506_0708,
            }), None)
        }),
        // ww_client_server's request and its answer to a stream open (API-55), not in the API model
        case_debug("client_server.stream_open.compressed", || {
            stream_open(false)
        }),
        case_debug("client_server.stream_open.raw", || stream_open(true)),
        case_debug("client_server.stream_opened.lz4", || {
            stream_opened(Some(ww_client_server::stream::StreamCodec::Lz4 {
                history: ww_si::Bytes::new(wire_weaver::shrink_wrap::UVlq32(4096)),
            }))
        }),
        case_debug("client_server.stream_opened.unknown", || {
            stream_opened(Some(ww_client_server::stream::StreamCodec::Unknown(9)))
        }),
        // the error answer of a request, not in the API model: Overloaded (SRV-12) is appended after Common
        case_debug("client_server.error.overloaded", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::REQUEST_OVERLOADED,
                ww_client_server::ErrorKindOwned::Overloaded,
            )
        }),
        // a mount slot with nothing mounted (SRV-76), appended after Internal
        case_debug("client_server.error.unavailable", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::mount::HANDLER,
                ww_client_server::ErrorKindOwned::Unavailable,
            )
        }),
        // what a timed request is refused with (API-66), appended after Unavailable
        case_debug("client_server.error.clock_not_locked", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::AT_CLOCK,
                ww_client_server::ErrorKindOwned::ClockNotLocked,
            )
        }),
        case_debug("client_server.error.at_queue_full", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::AT_FULL,
                ww_client_server::ErrorKindOwned::AtQueueFull,
            )
        }),
        // a request into a mount slot, built for another API than the mounted one (SRV-129)
        case_debug("client_server.error.mount_changed", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::mount::CHANGED,
                ww_client_server::ErrorKindOwned::MountChanged,
            )
        }),
        // a host server's own answers (SRV-47), appended after Overloaded
        case_debug("client_server.error.denied", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::REQUEST_DENIED,
                ww_client_server::ErrorKindOwned::Denied { reason: None },
            )
        }),
        case_debug("client_server.error.denied_no_reason", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::REQUEST_DENIED,
                ww_client_server::ErrorKindOwned::Denied { reason: None },
            )
        }),
        // the reason the hook gave (SRV-94, EVO-96)
        case_debug("client_server.error.denied_reason", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::REQUEST_DENIED,
                ww_client_server::ErrorKindOwned::Denied {
                    reason: Some("only reads".to_owned()),
                },
            )
        }),
        case_debug("client_server.error.deadline_exceeded", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::REQUEST_DEADLINE,
                ww_client_server::ErrorKindOwned::DeadlineExceeded,
            )
        }),
        case_debug("client_server.error.cancelled", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::REQUEST_CANCELLED,
                ww_client_server::ErrorKindOwned::Cancelled,
            )
        }),
        case_debug("client_server.error.internal", || {
            ww_client_server::ErrorOwned::new(
                ww_client_server::err_seq::GENERIC,
                ww_client_server::ErrorKindOwned::Internal,
            )
        }),
        // Chorus, the bus API on Data1 (CBUS-1): its message envelope, not a type of an API in the model
        case_debug("chorus.call.item", || chorus::ChorusMessageOwned::Call {
            seq: UNib32(0),
            target: chorus_item(50, 0),
            args: TailBytesOwned(vec![]),
        }),
        case_debug("chorus.call.path", || chorus::ChorusMessageOwned::Call {
            seq: UNib32(0),
            target: chorus::ChorusTargetOwned::Path {
                trait_gid: wire_weaver::ww_version::GlobalTypeId::new(50),
                path: vec![resource(2), resource(1)],
            },
            args: TailBytesOwned(vec![]),
        }),
        case_debug("chorus.read.group", || chorus::ChorusMessageOwned::Read {
            seq: UNib32(5),
            target: chorus::ChorusTargetOwned::GroupItem(resource(3)),
        }),
        case_debug("chorus.write.group_path", || chorus::ChorusMessageOwned::Write {
            seq: UNib32(0),
            target: chorus::ChorusTargetOwned::GroupPath(vec![resource(2), resource(1)]),
            data: TailBytesOwned(vec![0x2a]),
        }),
        case_debug("chorus.write_each", || chorus::ChorusMessageOwned::WriteEach {
            seq: UNib32(0),
            target: chorus::ChorusTargetOwned::GroupItem(resource(1)),
            values: TailBytesOwned(vec![1, 2, 3, 4, 5, 6]),
        }),
        case_debug("chorus.sync", || chorus::ChorusMessageOwned::Sync {
            seq: UNib32(0),
            point: chorus::SyncPointIndex::new(UNib32(0)),
            n: chorus::SyncSeq::new(5),
        }),
        case_debug("chorus.at", || chorus::ChorusMessageOwned::At {
            seq: UNib32(0),
            t: ww_si::origins::UnixMicros::from_raw(1_000_000),
            inner: Box::new(chorus::ChorusMessageOwned::Call {
                seq: UNib32(0),
                target: chorus_item(50, 0),
                args: TailBytesOwned(vec![]),
            }),
        }),
        case_debug("chorus.publish", || chorus::ChorusMessageOwned::Publish {
            trait_gid: wire_weaver::ww_version::GlobalTypeId::new(50),
            item: resource(3),
            data: TailBytesOwned(vec![1, 2, 3, 4, 5, 6]),
        }),
        case_debug("chorus.publish_path", || chorus::ChorusMessageOwned::PublishPath {
            trait_gid: wire_weaver::ww_version::GlobalTypeId::new(50),
            path: vec![resource(2), resource(1)],
            data: TailBytesOwned(vec![1, 2, 3, 4, 5, 6]),
        }),
        case_debug("chorus.value", || chorus::ChorusMessageOwned::Value {
            seq: UNib32(5),
            data: TailBytesOwned(vec![0x12, 0x34]),
        }),
        case_debug("chorus.refused.trait_not_here", || chorus::ChorusMessageOwned::Refused {
            seq: UNib32(5),
            error: chorus::ChorusErrorOwned::TraitNotHere,
        }),
        case_debug("chorus.refused.request", || chorus::ChorusMessageOwned::Refused {
            seq: UNib32(5),
            error: chorus::ChorusErrorOwned::Request(ww_client_server::ErrorOwned::new(
                3,
                ww_client_server::ErrorKindOwned::OperationNotSupported,
            )),
        }),
        case_debug("chorus.heartbeat", || {
            use chorus::ww_chorus_api::{ApiHashBits, Health, Heartbeat, Mode, UidHash, Uptime};
            chorus::ChorusMessageOwned::Heartbeat(Heartbeat {
                fixed: false,
                uptime: Uptime::new(wire_weaver::shrink_wrap::un::U23::new(3600).unwrap()),
                health: Health::Advisory,
                mode: Mode::Operational,
                uid_hash: UidHash(0xabcd),
                api_hash: ApiHashBits(0x1234),
            })
        }),
        case_debug("chorus.heartbeat.fixed_id", || {
            use chorus::ww_chorus_api::{ApiHashBits, Health, Heartbeat, Mode, UidHash, Uptime};
            chorus::ChorusMessageOwned::Heartbeat(Heartbeat {
                fixed: true,
                uptime: Uptime::new(wire_weaver::shrink_wrap::un::U23::new(0x7f_fffe).unwrap()),
                health: Health::Nominal,
                mode: Mode::Operational,
                uid_hash: UidHash(0xabcd),
                api_hash: ApiHashBits(0x1234),
            })
        }),
        case_debug("chorus.time_sync", || {
            use chorus::ww_chorus_api::{TimeQuality, TimeSync, TimeSyncSeq};
            use wire_weaver::shrink_wrap::un::{U4, U52};
            chorus::ChorusMessageOwned::TimeSync(TimeSync {
                seq: TimeSyncSeq::new(U4::new(5).unwrap()),
                quality: TimeQuality::HOST,
                prev: ww_si::origins::UnixMicros::from_raw(U52::new(1_798_000_000_123_456).unwrap()),
            })
        }),
        case_debug("chorus.time_sync.first", || {
            use chorus::ww_chorus_api::{TimeQuality, TimeSync, TimeSyncSeq};
            use wire_weaver::shrink_wrap::un::{U4, U52};
            chorus::ChorusMessageOwned::TimeSync(TimeSync {
                seq: TimeSyncSeq::new(U4::new(0).unwrap()),
                quality: TimeQuality::LINE,
                prev: ww_si::origins::UnixMicros::from_raw(U52::new(0).unwrap()),
            })
        }),
        case_debug("chorus.bulk.announce", || {
            use chorus::bulk::{BulkMessageOwned, Crc32, OfferOwned, RoundSeq, TransferSeq};
            chorus::ChorusMessageOwned::Bulk(BulkMessageOwned::Announce {
                transfer: TransferSeq::new(3),
                round: RoundSeq::new(1),
                offer: OfferOwned {
                    chunk_size: ww_si::Fixed::new(128),
                    size: ww_si::Fixed::new(100_000),
                    crc: Crc32(0xcbf4_3926),
                    trait_gid: wire_weaver::ww_version::GlobalTypeId::new(500),
                    about: TailBytesOwned(vec![1, 2]),
                },
            })
        }),
        case_debug("chorus.bulk.chunk", || {
            use chorus::bulk::{BulkMessageOwned, ChunkIndex, TransferSeq};
            chorus::ChorusMessageOwned::Bulk(BulkMessageOwned::Chunk {
                transfer: TransferSeq::new(3),
                index: ChunkIndex::new(UNib32(100)),
                data: TailBytesOwned(vec![0xde, 0xad, 0xbe, 0xef]),
            })
        }),
        case_debug("chorus.bulk.query", || {
            use chorus::bulk::{BulkMessageOwned, RoundSeq, TransferSeq};
            chorus::ChorusMessageOwned::Bulk(BulkMessageOwned::Query {
                transfer: TransferSeq::new(3),
                round: RoundSeq::new(2),
            })
        }),
        case_debug("chorus.bulk.report.receiving", || {
            use chorus::bulk::{
                BulkMessageOwned, ChunkCount, ChunkIndex, ProgressOwned, RoundSeq, TransferSeq,
            };
            chorus::ChorusMessageOwned::Bulk(BulkMessageOwned::Report {
                transfer: TransferSeq::new(3),
                round: RoundSeq::new(2),
                progress: ProgressOwned::Receiving {
                    dropped: ChunkCount::new(UNib32(1)),
                    next: ChunkIndex::new(UNib32(100)),
                    window: ChunkCount::new(UNib32(128)),
                    have: TailBytesOwned(vec![0x06]),
                },
            })
        }),
        case_debug("chorus.bulk.report.failed", || {
            use chorus::bulk::{BulkError, BulkMessageOwned, ProgressOwned, RoundSeq, TransferSeq};
            chorus::ChorusMessageOwned::Bulk(BulkMessageOwned::Report {
                transfer: TransferSeq::new(3),
                round: RoundSeq::new(2),
                progress: ProgressOwned::Failed(BulkError::Checksum),
            })
        }),
        case_debug("chorus.bulk.abort", || {
            use chorus::bulk::{BulkMessageOwned, TransferSeq};
            chorus::ChorusMessageOwned::Bulk(BulkMessageOwned::Abort {
                transfer: TransferSeq::new(3),
            })
        }),
        case_debug("chorus.args.set_node_id", || chorus::ww_chorus_api::args::SetNodeIdArgs {
            unique_id: chorus::ww_chorus_api::UniqueId([0x5a; 16]),
            node: chorus::ww_chorus_api::NodeId(UNib32(12)),
            origin: chorus::ww_chorus_api::IdOrigin::Allocated,
        }),
        case_debug("chorus.args.id_conflict", || {
            chorus::ww_chorus_api::args::IdConflictArgs {
                unique_id: chorus::ww_chorus_api::UniqueId([0x5a; 16]),
                node: chorus::ww_chorus_api::NodeId(UNib32(12)),
            }
        }),
        case_debug("chorus.args.switch_step", || chorus::ww_chorus_api::args::SwitchStepArgs {
            t: ww_si::origins::UnixMicros::from_raw(1_000_000),
            step: chorus::ww_chorus_api::SwitchStep::Keep,
        }),
        case_debug("chorus.node_info", || chorus_node_info(None)),
        case_debug("chorus.node_info.serial", || {
            chorus_node_info(Some("1E0038000A50315448313520"))
        }),
        // ww_link's Disconnect payload, not in the API model
        case_borrowed_only(
            "disconnect_reason.hub_handover",
            wire_weaver::DisconnectReason::HubHandover,
        ),
        // discriminant 7 was "a reason of a newer version" until Shutdown took it (SRV-12): the case keeps its
        // name and bytes, an older client still reads them as Newer(7)
        case_borrowed_only(
            "disconnect_reason.from_newer",
            wire_weaver::DisconnectReason::Shutdown,
        ),
        // a reason appended after Shutdown, as this version reads it
        case_borrowed_only(
            "disconnect_reason.from_newer_8",
            wire_weaver::DisconnectReason::Newer(8),
        ),
        // ww_client_server's request envelope, not in the API model: the requests a firmware without the `multi` or
        // `streams` feature (SRV-60) reads as RequestKind::Unknown and refuses, tests/lean_server sends these bytes
        case_debug("client_server.request.multi_read", || {
            use ww_client_server::{
                MultiIndexOwned, PathKindOwned, Priority, RequestKindOwned, RequestOwned,
                ResourceIndex,
            };
            RequestOwned {
                seq: wire_weaver::shrink_wrap::UVlq32Backfill(1),
                priority: Priority::NORMAL.to_wire(),
                context: None,
                path_kind: PathKindOwned::Absolute {
                    path: ww_client_server::resource_path([10]).to_vec(),
                },
                kind: RequestKindOwned::MultiRead {
                    multi_idx: MultiIndexOwned::List(ww_client_server::resource_path([0, 1]).to_vec()),
                    in_each_array_id: Some(ResourceIndex::new(UNib32(1))),
                },
            }
        }),
        case_debug("client_server.request.sink_write", || {
            use ww_client_server::{PathKindOwned, Priority, RequestKindOwned, RequestOwned};
            RequestOwned {
                seq: wire_weaver::shrink_wrap::UVlq32Backfill(1),
                priority: Priority::NORMAL.to_wire(),
                context: None,
                path_kind: PathKindOwned::Absolute {
                    path: ww_client_server::resource_path([0, 6]).to_vec(),
                },
                kind: RequestKindOwned::SinkWrite {
                    pos: wire_weaver::shrink_wrap::UVlq32(5),
                    data: wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(vec![1, 2, 3]),
                },
            }
        }),
        case_debug("client_server.request.sideband_ack", || {
            use ww_client_server::{
                PathKindOwned, Priority, RequestKindOwned, RequestOwned, StreamSideband,
            };
            RequestOwned {
                seq: wire_weaver::shrink_wrap::UVlq32Backfill(1),
                priority: Priority::NORMAL.to_wire(),
                context: None,
                path_kind: PathKindOwned::Absolute {
                    path: ww_client_server::resource_path([0, 6]).to_vec(),
                },
                kind: RequestKindOwned::StreamSideband {
                    sideband: StreamSideband::Ack {
                        backfill: None,
                        have: wire_weaver::shrink_wrap::UVlq64(0),
                        grant: ww_si::Bytes::new(wire_weaver::shrink_wrap::UVlq32(4096)),
                    },
                },
            }
        }),
        case("stdlib.timebase.steer_point", steer_point(None)),
        case(
            "stdlib.timebase.steer_point.steerer",
            steer_point(Some(steerer(0x0102_0304_0506_0708, "pc1", "ww hub", 4711))),
        ),
        case(
            "arming.id",
            ww_arming::ArmId::from_random(0x1122_3344_5566_7788),
        ),
        case("arming.take", arm_take(Some(500), "bench")),
        case("arming.take.default", arm_take(None, "")),
        case("arming.granted", arm_granted(500, false)),
        case("arming.granted.keeps_going", arm_granted(2000, true)),
        case("arming.end.closed", ww_arming::End::Closed),
        case("arming.end.leave", ww_arming::End::Leave),
        case("arming.end.stopped", ww_arming::End::Stopped),
        case("arming.refusal.unknown_id", ww_arming::NotArmed::UnknownId),
        case(
            "arming.refusal.ended",
            ww_arming::NotArmed::Ended(arm_end(ww_arming::Ended::Lost, false, 0)),
        ),
        case(
            "arming.refusal.kept",
            ww_arming::NotArmed::Ended(ww_arming::EndRecord {
                kept: true,
                steps: ww_arming::Steps::Fine,
                ..arm_end(ww_arming::Ended::TimeOver, true, 0)
            }),
        ),
        case("arming.state.free", ww_arming::ArmState::Free),
        case(
            "arming.state.armed",
            ww_arming::ArmState::Armed {
                by: "bench".try_into().unwrap(),
                time: hold_ms(500),
                ago: hold_ms(180_000),
            },
        ),
        case(
            "arming.state.ended",
            ww_arming::ArmState::Ended {
                by: "bench".try_into().unwrap(),
                ago: hold_ms(1_250),
                end: arm_end(ww_arming::Ended::GoingDown, true, 2),
            },
        ),
        case(
            "stdlib.si.dim.volt",
            dim(<ww_si::units::Volt as ww_si::Unit>::DIM),
        ),
        case(
            "stdlib.si.dim.rad_bit",
            dim_of(
                [-1, 0, 0, 0, 0, 0, 0],
                &[("exact_units", "Bit", -3), ("exact_units", "Radian", 1)],
            ),
        ),
        case(
            "stdlib.si.dim.counted",
            dim_of(
                [-1, 0, 0, 0, 0, 0, 0],
                &[("ww_si", "Frame", -1), ("ww_si", "Sample", 1)],
            ),
        ),
        case(
            "stdlib.si.dim.six_bases",
            dim_of(
                [0, 0, 0, 0, 0, 0, 0],
                &[
                    ("exact_units", "Bit", 1),
                    ("exact_units", "Neper", 1),
                    ("exact_units", "Radian", -1),
                    ("exact_units", "Sample", 2),
                    ("my_api", "Pixel", -2),
                    ("my_api", "Tile", 1),
                ],
            ),
        ),
        case("stdlib.si.dim.rejected", dim(ww_si::Dim::ONE)),
        case("stdlib.si.dim.zero.rejected", dim(ww_si::Dim::ONE)),
        case("stdlib.si.dim.count.rejected", dim(ww_si::Dim::ONE)),
        case(
            "stdlib.si.dim.root",
            dim(<ww_si::units::Per<ww_si::units::Volt, ww_si::units::Sqrt<ww_si::units::Hertz>> as ww_si::Unit>::DIM),
        ),
        case(
            "stdlib.si.dim.gaussian_half",
            dim(<ww_si::systems::gaussian::Gauss as ww_si::Unit>::DIM),
        ),
        case("stdlib.si.dim.gaussian.count.rejected", dim(ww_si::Dim::ONE)),
        case("stdlib.si.dim.gaussian.ratio.rejected", dim(ww_si::Dim::ONE)),
        case(
            "stdlib.si.fixed.pow10",
            ww_si::Fixed::<ww_si::units::Second, ww_si::prefix::Pow10<-4>, u32>::new(0xDEAD_BEEF),
        ),
        case("stdlib.si.fixed.duty16", ww_si::Duty16::new(0xBEEF)),
        // LVL-6: G.711 μ-law bytes, each with the linear sample it means in the corpus (`decoded`, crate::codec)
        case("stdlib.si.coded.mu_law.loudest", MuLawByte::from_raw(0x80)),
        case("stdlib.si.coded.mu_law.loudest_negative", MuLawByte::from_raw(0x00)),
        case("stdlib.si.coded.mu_law.zero", MuLawByte::from_raw(0xFF)),
        case("stdlib.si.coded.mu_law.negative_zero", MuLawByte::from_raw(0x7F)),
        case("stdlib.si.coded.mu_law.segment_0_top", MuLawByte::from_raw(0xF0)),
        case("stdlib.si.coded.mu_law.segment_1_bottom", MuLawByte::from_raw(0xEF)),
        // STD-112: 10-bit PQ codes, each with its signal (`decoded`) and, where it is a rational, its light in cd/m²
        // (`light`), checked by the typed code, the model's codec and curve, and Python
        case("stdlib.si.coded.pq.black", pq(64)),
        case("stdlib.si.coded.pq.white", pq(940)),
        case("stdlib.si.coded.pq.mid", pq(512)),
        // 0x7F spare: refused as a code, the niche of a `Niched` (exact_units' codec-niche)
        case(
            "stdlib.si.coded.mu_law_single_zero.zero",
            single_zero(0xFF),
        ),
        case(
            "stdlib.si.coded.mu_law_single_zero.loudest",
            single_zero(0x80),
        ),
        case(
            "stdlib.si.coded.mu_law_single_zero.spare.rejected",
            single_zero(0xFF),
        ),
        case(
            "stdlib.si.niched.mu_law.value",
            NichedMuLaw::from(Some(single_zero(0x80))),
        ),
        case("stdlib.si.niched.mu_law.niche", NichedMuLaw::from(None)),
        case("stdlib.si.fixed.bounded", fixed_bounded(5000)),
        case("stdlib.si.fixed.bounded.rejected", fixed_bounded(1)),
        case("stdlib.si.fixed.f32", fixed_f32(1.5)),
        case("stdlib.si.fixed.f32.inf", fixed_f32(f32::INFINITY)),
        case("stdlib.si.fixed.f32.nan.rejected", fixed_f32(0.0)),
        case("stdlib.si.fixed.finite", FixedFinite::bounded(-2.5)),
        case("stdlib.si.fixed.finite.inf.rejected", FixedFinite::bounded(0.0)),
        case("stdlib.si.fixed.finite.nan.rejected", FixedFinite::bounded(0.0)),
        // MaybeNan has no `==` (NUM-19): compared by its Debug text, NaN as "NaN"
        case_debug("stdlib.si.fixed.maybe_nan.nan", || FixedMaybeNan::of(f32::NAN)),
        case_debug("stdlib.si.fixed.maybe_nan.number", || FixedMaybeNan::of(-2.5)),
        case(
            "stdlib.si.fixed.customary",
            ww_si::Fixed::<
                ww_si::units::Times<ww_si::units::PoundForce, ww_si::units::Second>,
                ww_si::prefix::Milli,
                i32,
            >::new(-2000),
        ),
        case("stdlib.si.quantity.milli", ww_si::Volt::milli(3300u32)),
        case(
            "stdlib.si.quantity.kibi",
            ww_si::Quantity::<ww_si::units::Byte>::new(ww_si::Prefix::Kibi, 64u32),
        ),
        case(
            "stdlib.si.quantity.pow10",
            ww_si::Quantity::<ww_si::units::Second>::new(ww_si::Prefix::from_pow10(-4).unwrap(), 12345u32),
        ),
        case(
            "stdlib.si.quantity.pow2",
            ww_si::Quantity::<ww_si::units::Second>::new(ww_si::Prefix::from_pow2(-15).unwrap(), 32768u32),
        ),
        case(
            "stdlib.si.quantity.fullscale",
            ww_si::Quantity::<ww_si::units::Ratio>::new(
                ww_si::Prefix::from_magnitude(&ww_si::Magnitude::ratio(1, 65535)).unwrap(),
                32768u32,
            ),
        ),
        case(
            "stdlib.si.quantity.unknown_scale",
            ww_si::Quantity::<ww_si::units::Ratio>::new(ww_si::Prefix::Unknown(1000), 5u32),
        ),
        case("stdlib.si.quantity.bounded", quantity_rail(3300)),
        case("stdlib.si.quantity.bounded.rejected", quantity_rail(3300)),
        case("stdlib.si.quantity.bounded.micro", rail_at(ww_si::Prefix::Micro, 3_300_000u32)),
        case("stdlib.si.quantity.bounded.micro.rejected", quantity_rail(3300)),
        case(
            "stdlib.si.quantity.bounded.pow2",
            rail_at(ww_si::Prefix::from_pow2(-10).unwrap(), 3379u32),
        ),
        case("stdlib.si.quantity.bounded.pow2.rejected", quantity_rail(3300)),
        case(
            "stdlib.si.quantity.bounded.fullscale",
            rail_at(
                ww_si::Prefix::FullScale(ww_si::exact_units::FullScaleBits::new(12).unwrap()),
                4095u32,
            ),
        ),
        case("stdlib.si.quantity.bounded.fullscale.rejected", quantity_rail(3300)),
        case("stdlib.si.quantity.bounded.f32", rail_at(ww_si::Prefix::Unit, 3.3f32)),
        case("stdlib.si.quantity.bounded.f32.rejected", quantity_rail(3300)),
        case("stdlib.si.magnitude.one", ww_si::Magnitude::ONE),
        case("stdlib.si.magnitude.milli", ww_si::Magnitude::pow10(-3)),
        case("stdlib.si.magnitude.kibi", ww_si::Magnitude::pow2(10)),
        case(
            "stdlib.si.magnitude.duty16",
            ww_si::Magnitude::ratio(1, 65535),
        ),
        case(
            "stdlib.si.magnitude.degree",
            ww_si::Magnitude::new(1, 180, 0, 0, 1),
        ),
        case(
            "stdlib.si.magnitude.sqrt2",
            ww_si::Magnitude::ratio(2, 1).sqrt(),
        ),
        case(
            "stdlib.si.magnitude.decibel_in_neper",
            ww_si::Magnitude::LN10.div(ww_si::Magnitude::ratio(20, 1)),
        ),
        case(
            "stdlib.si.magnitude.pound",
            ww_si::Magnitude::ratio(45359237, 100_000_000),
        ),
        case("stdlib.si.magnitude.rejected", ww_si::Magnitude::ONE),
        case(
            "stdlib.si.magnitude.atomic_mass_constant",
            ww_si::Magnitude::M_U,
        ),
        case(
            "stdlib.si.magnitude.wide_prime",
            ww_si::Magnitude::new(167_262_192_595, 1, -38, 0, 0),
        ),
        case(
            "stdlib.si.fraction.exp",
            ww_si::exact_units::Fraction::new(1, 800),
        ),
        case(
            "stdlib.si.fraction.negative",
            ww_si::exact_units::Fraction::new(-45_359_237, 100_000_000),
        ),
        case(
            "stdlib.si.fraction.third",
            ww_si::exact_units::Fraction::new(1, 3),
        ),
        case("stdlib.si.fraction.rejected", ww_si::exact_units::Fraction::ONE),
        case(
            "stdlib.si.run_scale.ntsc",
            ww_si::RunScale::ratio(1001, 60_000).unwrap(),
        ),
        case("stdlib.si.run_scale.rejected", ww_si::RunScale::ONE),
        case_debug("stdlib.si.ticks", || {
            ww_si::Ticks::<u64>::new(154_112, ww_si::RunScale::ratio(1, 15_360).unwrap())
        }),
        case("stdlib.si.point.celsius", PointCelsius::from_raw(-1234)),
        case("stdlib.si.point.bounded", point_bounded(-400)),
        case("stdlib.si.point.bounded.rejected", point_bounded(1250)),
        case(
            "stdlib.keyed.added",
            ww_keyed::KeyEvent::Added {
                index: UNib32(3),
                key: 0x1234u16,
            },
        ),
        case(
            "stdlib.keyed.removed",
            ww_keyed::KeyEvent::<UNib32, u16>::Removed { index: UNib32(300) },
        ),
        case_debug("api.mount.presence.absent", || {
            wire_weaver::ww_api::mount::MountPresenceOwned::Absent
        }),
        case_debug("api.mount.presence.up", || mount_up(None)),
        case_debug("api.mount.presence.up_no_load", || mount_up(None)),
        case_debug("api.mount.presence.up_loaded", || {
            mount_up(Some(wire_weaver::ww_api::mount::LoadCount(200)))
        }),
        case(
            "api.mount.name",
            wire_weaver::ww_api::mount::MountNameOwned(
                wire_weaver::prelude::MaxLen::new("cast".to_owned()).unwrap(),
            ),
        ),
        case(
            "stdlib.si.timed.default",
            ww_si::Timed::new(ww_si::origins::DeviceMicros::from_raw(5_000_123u32), 513u16),
        ),
        case(
            "api.totals.item",
            wire_weaver::ww_api::Totals {
                session: wire_weaver::ww_api::TotalsSession(0xBEEF),
                total: ww_si::Fixed::<ww_si::units::Item, ww_si::prefix::One, i32>::new(-5),
            },
        ),
        case(
            "stdlib.si.timed.millis_u16",
            ww_si::Timed::new(ww_si::origins::DeviceMillis::from_raw(65_535u16), 7u16),
        ),
        case(
            "stdlib.si.timed.series",
            SeriesOwned(
                (0..8u32)
                    .map(|k| {
                        ww_si::Timed::new(
                            ww_si::origins::DeviceMicros::from_raw((u32::MAX - 79).wrapping_add(k * 40)),
                            1000 + k as u16,
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
        ),
        // compared by `Debug`: `Quantity`'s `==` holds across prefixes (1000 mA == 1 A), its `Debug` shows the
        // prefix and the number type
        case_debug("stdlib.si.timed.series.prefix_change", || {
            use ww_si::{Ampere, Prefix, Timed, origins::DeviceMicros};
            let i = [
                Ampere::new(Prefix::Micro, 480i32),
                Ampere::new(Prefix::Micro, 481i32),
                Ampere::new(Prefix::Micro, 482i32),
                Ampere::new(Prefix::Milli, 1520i32),
                Ampere::new(Prefix::Milli, 1530i32),
                Ampere::new(Prefix::Milli, 1700i16),
                Ampere::new(Prefix::Micro, 498i32),
                Ampere::new(Prefix::Micro, 497i32),
            ];
            SeriesOwned(
                (0..8u32)
                    .map(|k| Timed::new(DeviceMicros::from_raw(1_000_000 + k * 40), i[k as usize]))
                    .collect::<Vec<_>>(),
            )
        }),
        case(
            "stdlib.si.index.in_struct",
            WithIndex {
                slot: ww_si::Index::new(1000),
                tag: 7,
            },
        ),
        case("stdlib.si.index_from_1", index_from_1(4)),
        case("stdlib.si.index_from_1.zero.rejected", index_from_1(1)),
        case("stdlib.si.index_from_1.bounded.rejected", index_from_1(1)),
        case("stdlib.si.seq.nibble_wrap", seq_wrap(15)),
        case("stdlib.si.offset.zero", ww_si::Offset::ZERO),
        case("stdlib.si.offset.celsius", ww_si::Offset::decimal(27315, -2)),
        case("stdlib.si.offset.minus_forty", ww_si::Offset::int(-40)),
        case("stdlib.si.offset.fahrenheit", ww_si::Offset::ratio(45967, 180)),
        case("stdlib.si.offset.rejected", ww_si::Offset::ZERO),
        case(
            "stdlib.si.si_expr.volt",
            si_expr(<ww_si::units::Volt as ww_si::Unit>::EXPR),
        ),
        case(
            "stdlib.si.si_expr.pound_force",
            si_expr(<ww_si::units::PoundForce as ww_si::Unit>::EXPR),
        ),
        case(
            "stdlib.si.si_expr.sqrt",
            si_expr(
                <ww_si::units::Per<ww_si::units::Volt, ww_si::units::Sqrt<ww_si::units::Hertz>> as ww_si::Unit>::EXPR,
            ),
        ),
        case(
            // LVL-3: a cable datasheet's own rate, dB/100 m, a loss over the Decibel base scaled ln10/20 from Neper
            "stdlib.si.si_expr.decibel_loss_per_hundred_metres",
            si_expr(
                <ww_si::units::Per<ww_si::units::Loss<ww_si::units::Decibel>, ww_si::units::Metres100> as ww_si::Unit>::EXPR,
            ),
        ),
        case(
            "stdlib.si.si_expr.ref",
            ww_si::SIExprOwned::Ref(marker_id("exact_units", "Volt")),
        ),
        case(
            "stdlib.si.si_expr.ref_per",
            ww_si::SIExprOwned::Div(
                Box::new(ww_si::SIExprOwned::Ref(marker_id("my_api", "Rpm"))),
                Box::new(ww_si::SIExprOwned::Ref(marker_id("exact_units", "Second"))),
            ),
        ),
        case(
            "stdlib.si.any_quantity.def",
            ww_si::AnyQuantityOwned::from(ww_si::Volt::milli(3300u16)),
        ),
        case(
            "stdlib.si.any_quantity.ref",
            ww_si::AnyQuantityOwned::from(ww_si::Volt::milli(3300u16))
                .compact(&ww_si::units::TABLE)
                .unwrap(),
        ),
        case(
            "stdlib.si.si_expr.rejected",
            si_expr(<ww_si::units::Volt as ww_si::Unit>::EXPR),
        ),
        case("model.marker_def.unit", rpm()),
        case("model.marker_def.unit_conventional", inch_of_mercury_32f()),
        case("model.marker_def.unit_kind", ohm()),
        case(
            "model.marker_def.base",
            ww_self::MarkerDefOwned::Base(unit_def::<ww_si::units::Radian>()),
        ),
        case(
            "model.marker_def.scale",
            ww_self::MarkerDefOwned::Scale(ww_self::ScaleDefOwned {
                id: ww_si::exact_units::MarkerIdOwned {
                    crate_name: "my_api".into(),
                    name: "Mdps70".into(),
                },
                symbol: String::new(),
                magnitude: ww_si::Magnitude::ratio(7, 100),
            }),
        ),
        case("model.marker_def.per", ww_self::MarkerDefOwned::Per),
        case("model.marker_def.product", ww_self::MarkerDefOwned::Product),
        case("model.marker_def.quotient", ww_self::MarkerDefOwned::Quotient),
        case("model.marker_def.origin", celsius()),
        case("model.marker_def.origin_time_scale", unix_epoch()),
        case("model.marker_def.codec", mu_law_def()),
        case(
            "model.marker_def.codec.spare",
            mu_law_single_zero_def(),
        ),
        case("model.marker_def.codec.offset", narrow8_def()),
        case("model.marker_def.codec.curve", curve_def()),
        case(
            "model.marker_def.reference",
            ww_self::MarkerDefOwned::Reference(ww_self::ReferenceDefOwned::from(
                &<ww_si::origins::TaiScale as ww_si::Reference>::DEF,
            )),
        ),
        case(
            "model.marker_def.reference_run_time",
            ww_self::MarkerDefOwned::Reference(ww_self::ReferenceDefOwned::from(
                &<ww_si::exact_units::AmbientPressure as ww_si::Reference>::DEF,
            )),
        ),
        case("model.marker_def.angle", ww_self::MarkerDefOwned::Angle),
        case("model.marker_def.maybe_nan", ww_self::MarkerDefOwned::MaybeNan),
        case("model.marker_def.finite", ww_self::MarkerDefOwned::Finite),
        case("model.marker_def.curve", pq_def()),
        case("model.marker_def.transfer", ww_self::MarkerDefOwned::Transfer),
        case("model.marker_def.of", ww_self::MarkerDefOwned::Of),
        case(
            "model.marker_def.quantity",
            quantity_def::<ww_si::quantities::Height>(),
        ),
        case(
            "model.marker_def.quantity_kind",
            quantity_def::<ww_si::quantities::Activity>(),
        ),
        case("model.marker_def.system", cgs_system()),
        case(
            "model.item_struct_extra.transparent",
            ww_self::ItemStructExtraOwned {
                transparent: true,
                marker: None,
            },
        ),
        case(
            "model.item_struct_extra.marker",
            ww_self::ItemStructExtraOwned {
                transparent: false,
                marker: Some(rpm()),
            },
        ),
        case_debug("stdlib.timebase.sync_status", || {
            ww_timebase::SyncStatusOwned {
                state: ww_timebase::SyncState::Free,
                offset: None,
                last_lock: None,
                source: None,
                error: None,
                slew: None,
                steerer: None,
                noted: None,
            }
        }),
        case_debug("stdlib.timebase.sync_status.steerers", || {
            ww_timebase::SyncStatusOwned {
                state: ww_timebase::SyncState::Locked,
                offset: None,
                last_lock: Some(micros(5)),
                source: Some(ww_timebase::SyncSource::Host),
                error: Some(micros(300)),
                slew: Some(ww_timebase::Micros::new(-12)),
                steerer: Some(steerer(0x0102_0304_0506_0708, "pc1", "ww hub", 4711)),
                noted: Some(steerer(2, "lab", "app", 7)),
            }
        }),
        case_debug("tail_bytes", || WithTailOwned {
            kind: 3,
            rest: TailBytesOwned(vec![1, 2, 3]),
        }),
        case_debug("client_server.request.absolute_path", || {
            ww_client_server::RequestOwned {
                seq: UVlq32Backfill(0),
                priority: ww_client_server::Priority::NORMAL.to_wire(),
                context: None,
                path_kind: ww_client_server::PathKindOwned::Absolute {
                    path: ww_client_server::resource_path([3, 1, 1000]).to_vec(),
                },
                kind: ww_client_server::RequestKindOwned::Read,
            }
        }),
        case_debug("client_server.request.global_path", || {
            ww_client_server::RequestOwned {
                seq: UVlq32Backfill(0),
                priority: ww_client_server::Priority::NORMAL.to_wire(),
                context: None,
                path_kind: ww_client_server::PathKindOwned::GlobalCompact {
                    gid: wire_weaver::ww_version::CompactVersion::new(
                        wire_weaver::ww_version::GlobalTypeId::new(5),
                        0,
                        2,
                        1,
                    ),
                    path_from_trait: ww_client_server::resource_path([2, 0]).to_vec(),
                },
                kind: ww_client_server::RequestKindOwned::Call {
                    args: TailBytesOwned(vec![5]),
                },
            }
        }),
        // the priority's 3 bits and the reserved bit share the byte after seq with path_kind's discriminant (EVO-76)
        case_debug("client_server.request.urgent", || {
            ww_client_server::RequestOwned {
                seq: UVlq32Backfill(0),
                priority: ww_client_server::Priority::URGENT.to_wire(),
                context: None,
                path_kind: ww_client_server::PathKindOwned::Absolute {
                    path: ww_client_server::resource_path([3]).to_vec(),
                },
                kind: ww_client_server::RequestKindOwned::Read,
            }
        }),
        // the bit that was reserved is the flag of the request's context (SRV-47, EVO-84)
        case_debug("client_server.request.highest_reserved", || {
            context_request(
                ww_client_server::Priority::HIGHEST,
                ww_client_server::RequestContext {
                    trace: None,
                    deadline: Some(ww_si::Millis::new(UNib32(250))),
                    forwarded_for: None,
                    principal: None,
                },
            )
        }),
        case_debug("client_server.request.context_deadline", || {
            context_request(
                ww_client_server::Priority::NORMAL,
                ww_client_server::RequestContext {
                    trace: None,
                    deadline: Some(ww_si::Millis::new(UNib32(1500))),
                    forwarded_for: None,
                    principal: None,
                },
            )
        }),
        case_debug("client_server.request.context_trace", || {
            context_request(
                ww_client_server::Priority::NORMAL,
                ww_client_server::RequestContext {
                    trace: Some(wire_weaver::TraceContext {
                        trace_id: wire_weaver::TraceId([0x4b; 16]),
                        parent_id: wire_weaver::SpanId([0x0f; 8]),
                        flags: wire_weaver::TraceFlags::SAMPLED,
                    }),
                    deadline: None,
                    forwarded_for: None,
                    principal: None,
                },
            )
        }),
        // a mount forwarder names its client (SRV-79, EVO-85)
        case_debug("client_server.request.context_forwarded_unix", || {
            forwarded_request(ww_client_server::forwarded::ForwardedPeer::Unix {
                uid: ww_client_server::forwarded::UnixUid(UNib32(1000)),
                gid: ww_client_server::forwarded::UnixGid(UNib32(100)),
                pid: Some(ww_client_server::forwarded::UnixPid(UNib32(4242))),
            })
        }),
        case_debug("client_server.request.context_forwarded_addr", || {
            forwarded_request(ww_client_server::forwarded::ForwardedPeer::Addr {
                ip: ww_client_server::forwarded::IpBytes::V4([192, 168, 1, 20]),
                port: ww_client_server::forwarded::Port(7590),
            })
        }),
        case_debug("client_server.request.context_forwarded_unknown", || {
            forwarded_request(ww_client_server::forwarded::ForwardedPeer::Unknown)
        }),
        // the principal a trusted forwarder's hook named (SRV-95)
        case_debug("client_server.request.context_principal", || {
            context_request(
                ww_client_server::Priority::NORMAL,
                ww_client_server::RequestContext {
                    trace: None,
                    deadline: None,
                    forwarded_for: Some(ww_client_server::forwarded::ForwardedPeer::Unknown),
                    principal: Some(ww_client_server::forwarded::ForwardedPrincipal(7)),
                },
            )
        }),
        case_debug("client_server.request.cancel", || {
            ww_client_server::RequestOwned {
                seq: UVlq32Backfill(0),
                priority: ww_client_server::Priority::NORMAL.to_wire(),
                context: None,
                path_kind: ww_client_server::PathKindOwned::Absolute { path: vec![] },
                kind: ww_client_server::RequestKindOwned::Cancel { seq: UVlq32(5) },
            }
        }),
        case_debug("client_server.request.commit", || {
            staging_request(&[3], ww_client_server::RequestKindOwned::Commit)
        }),
        case_debug("client_server.request.at_write", || {
            let data = TailBytesOwned(vec![7]);
            staging_request(&[3], at(ww_client_server::RequestKindOwned::Write { data }))
        }),
        case_debug("client_server.request.at_commit", || {
            staging_request(&[], at(ww_client_server::RequestKindOwned::Commit))
        }),
        case_debug("client_server.request.hold_take", || {
            hold_request(HoldOpOwned::Take {
                token: HOLD_TOKEN,
                time: Some(hold_ms(500)),
                who: "bench".into(),
            })
        }),
        case_debug("client_server.request.hold_take_default", || {
            hold_request(HoldOpOwned::Take {
                token: HOLD_TOKEN,
                time: None,
                who: String::new(),
            })
        }),
        case_debug("client_server.request.hold_feed", || {
            hold_request(HoldOpOwned::Feed { token: HOLD_TOKEN })
        }),
        case_debug("client_server.request.hold_values", || {
            let write = |path: &[u32], value: &[u8]| hold::HeldWriteOwned {
                path: hold_path(path),
                value: value.to_vec(),
            };
            hold_request(HoldOpOwned::Values {
                token: HOLD_TOKEN,
                writes: vec![write(&[0], &[1]), write(&[1, 300], &[136, 19])],
            })
        }),
        case_debug("client_server.request.hold_end_lost", || {
            hold_request(HoldOpOwned::End {
                token: HOLD_TOKEN,
                how: hold::HoldEnd::Lost,
            })
        }),
        case_debug("client_server.request.hold_describe", || {
            hold_request(HoldOpOwned::Describe)
        }),
        case_debug("client_server.request.in_mount_call", || {
            let args = TailBytesOwned(vec![]);
            let call = ww_client_server::RequestKindOwned::Call { args };
            staging_request(&[3, 1, 2], call.in_mount(mount_tag(1)))
        }),
        case_debug("client_server.request.in_mount_write", || {
            let data = TailBytesOwned(vec![7]);
            let write = ww_client_server::RequestKindOwned::Write { data };
            staging_request(&[3, 1, 2], write.in_mount(mount_tag(1)))
        }),
        case_debug("client_server.request.in_two_mounts_write", || {
            let data = TailBytesOwned(vec![7]);
            let write = ww_client_server::RequestKindOwned::Write { data };
            let inner = write.in_mount(mount_tag(5));
            staging_request(&[3, 1, 2, 1, 4], inner.in_mount(mount_tag(1)))
        }),
        case_debug("client_server.request.at_in_mount_write", || {
            let data = TailBytesOwned(vec![7]);
            let write = ww_client_server::RequestKindOwned::Write { data };
            staging_request(&[3, 1, 2], at(write.in_mount(mount_tag(1))))
        }),
        case_debug("client_server.request.in_load_commit", || {
            let commit = ww_client_server::RequestKindOwned::Commit;
            let commit = commit.in_load(LoadCount(5)).in_mount(mount_tag(1));
            staging_request(&[3, 1], commit)
        }),
        case_debug("client_server.request.in_two_loads_commit", || {
            let commit = ww_client_server::RequestKindOwned::Commit;
            let inner = commit.in_load(LoadCount(7)).in_mount(mount_tag(5));
            let commit = inner.in_load(LoadCount(5)).in_mount(mount_tag(1));
            staging_request(&[3, 1, 1, 1], commit)
        }),
        case_debug("client_server.request.extended_unknown", || {
            let op = Box::new(ExtendedKindOwned::Unknown(1000));
            staging_request(&[3], ww_client_server::RequestKindOwned::Extended { op })
        }),
        case_debug("client_server.hold.granted", || hold::HoldGranted {
            time: hold_ms(500),
        }),
        case_debug("client_server.hold.held", || hold::HoldStateOwned::Held),
        case_debug("client_server.hold.ended", || {
            hold::HoldStateOwned::Ended {
                record: hold::HoldRecordOwned {
                    event: hold::HoldEvent::Lost,
                    who: "bench".into(),
                    ago: ww_si::Millis::new(UVlq32(1500)),
                    progress: hold::HoldProgress::Done,
                    failed: vec![hold::FailedWriteOwned {
                        path: hold_path(&[1, 300]),
                        declared: true,
                        error: ErrorOwned::new(2, ErrorKindOwned::OperationNotSupported),
                    }],
                    more: hold::ItemCount::new(UNib32(0)),
                },
            }
        }),
        case_debug("client_server.hold.values_kept", || {
            hold::ValuesKeptOwned {
                kept: hold::ItemCount::new(UNib32(3)),
                refused: vec![hold::RefusedWriteOwned {
                    index: ww_si::Index::new(UNib32(1)),
                    error: ErrorOwned::new(81, ErrorKindOwned::Overloaded),
                }],
                more: hold::ItemCount::new(UNib32(2)),
            }
        }),
        case_debug("client_server.hold.description", || {
            hold::HoldDescriptionOwned {
                terms: Some(hold::HoldTerms {
                    required: true,
                    keep_going: false,
                    time: hold_ms(500),
                    time_max: hold_ms(1000),
                    without_host: hold::WithoutHost::Stop,
                }),
                holder: Some("bench".into()),
                last: None,
                values: vec![hold::SafeWriteOwned {
                    event: hold::HoldEvent::Lost,
                    path: hold_path(&[0]),
                    value: vec![0],
                }],
            }
        }),
        case_debug("client_server.event.queued", || {
            ww_client_server::EventOwned {
                seq: UVlq32(5),
                result: Ok(ww_client_server::EventKindOwned::Queued {
                    wait: ww_si::Millis::new(UVlq32(151)),
                }),
            }
        }),
        case_debug("client_server.event.stream_data_path", || {
            ww_client_server::EventOwned {
                seq: UVlq32(0),
                result: Ok(ww_client_server::EventKindOwned::StreamData {
                    path: ww_client_server::resource_path([7, 300]).to_vec(),
                    data: TailBytesOwned(vec![1, 2]),
                }),
            }
        }),
        // the common error of an item (STD-16): every item can answer with one, the hub too
        case_debug("client_server.event.common_error", || {
            ww_client_server::EventOwned {
                seq: UVlq32(5),
                result: Err(ww_client_server::ErrorOwned::new(
                    2,
                    ww_client_server::ErrorKindOwned::Common(ww_error::CommonErrorOwned::InUse {
                        by: DetailOwned::text("USART2"),
                    }),
                )),
            }
        }),
        // a common error's detail (STD-138): a text keeps the bytes of the string it replaced, a device's typed value
        // and the protocol's raw bytes of it are one shape
        case(
            "common.detail.text",
            ww_error::CommonErrorOwned::<core::convert::Infallible>::InUse {
                by: DetailOwned::text("USART2"),
            },
        ),
        case(
            "common.detail.typed",
            ww_error::CommonErrorOwned::InUse {
                by: DetailOwned::Typed(Holder::Led { index: 3 }),
            },
        ),
        case(
            "common.detail.typed_unit",
            ww_error::CommonErrorOwned::Refused {
                reason: DetailOwned::Typed(Holder::Usb),
            },
        ),
        case(
            "common.detail.raw",
            ww_error::RawCommonErrorOwned::InUse {
                by: DetailOwned::Typed(ww_error::RawDetailOwned(
                    wire_weaver::shrink_wrap::RawUnsizedOwned(vec![0x10, 0x03]),
                )),
            },
        ),
        case_debug("client_server.multi_index.list", || {
            ww_client_server::MultiIndexOwned::List(
                ww_client_server::resource_path([0, 9, 70_000]).to_vec(),
            )
        }),
    ]
}

type FixedBounded =
    ww_si::Fixed<ww_si::units::Second, ww_si::prefix::Milli, u16, ww_si::Range<1, 5000>>;

fn fixed_bounded(ms: u16) -> FixedBounded {
    FixedBounded::try_new(ms).unwrap()
}

type FixedF32 = ww_si::Fixed<ww_si::units::Volt, ww_si::prefix::Milli, f32>;

fn fixed_f32(mv: f32) -> FixedF32 {
    FixedF32::try_new(mv).unwrap()
}

type FixedFinite = ww_si::Fixed<ww_si::units::Volt, ww_si::prefix::Milli, f32, ww_si::Finite>;

type FixedMaybeNan = ww_si::Fixed<ww_si::units::Volt, ww_si::prefix::Milli, f32, ww_si::MaybeNan>;

type QuantityRail = ww_si::Quantity<ww_si::units::Volt, ww_si::RangeDec<0, 33, -1>>;

fn quantity_rail(mv: u32) -> QuantityRail {
    QuantityRail::try_new(ww_si::Prefix::Milli, mv).unwrap()
}

fn rail_at(
    prefix: ww_si::Prefix,
    value: impl Into<ww_si::ww_numeric::NumericValue>,
) -> QuantityRail {
    QuantityRail::try_new(prefix, value).unwrap()
}

type PointCelsius = ww_si::Point<
    ww_si::origins::Celsius,
    ww_si::Fixed<ww_si::units::Kelvin, ww_si::prefix::Centi, i16>,
>;
type PointBounded = ww_si::Point<
    ww_si::origins::Celsius,
    ww_si::Fixed<ww_si::units::Kelvin, ww_si::prefix::Deci, i16, ww_si::Range<-400, 1250>>,
>;

fn point_bounded(dd: i16) -> PointBounded {
    PointBounded::new(ww_si::Fixed::try_new(dd).unwrap())
}

fn index_from_1(n: u8) -> ww_si::IndexFrom1<ww_si::units::Item, u8, ww_si::Range<1, 4>> {
    ww_si::IndexFrom1::try_new(n).unwrap()
}

/// `n`, then the one after it: 15 wraps to 0.
fn seq_wrap(n: u8) -> SeqPair {
    let last = ww_si::Seq::new(Nibble::new(n).unwrap());
    SeqPair {
        last,
        next: last.next(),
    }
}

fn dim(d: ww_si::Dim<'_>) -> ww_si::DimOwned {
    d.into()
}

/// The dimension with the whole exponents `exps` of s, m, kg, A, K, mol, cd and the distinguished bases `bases`
/// (crate, marker, whole exponent), sorted as the wire has them.
fn dim_of(exps: [i8; 7], bases: &[(&str, &str, i8)]) -> ww_si::DimOwned {
    ww_si::DimOwned::try_from(ww_si::DimWireOwned {
        system: marker_id("exact_units", "Si"),
        exps: exps.map(ww_si::Exp::int).to_vec(),
        bases: bases
            .iter()
            .map(|(crate_name, name, exp)| ww_si::BaseExpOwned {
                base: marker_id(crate_name, name),
                exp: ww_si::Exp::int(*exp),
            })
            .collect(),
    })
    .expect("a canonical dimension")
}

fn si_expr(e: &ww_si::UnitExpr) -> ww_si::SIExprOwned {
    e.into()
}

/// The identity of a marker of crate `crate_name`.
fn marker_id(crate_name: &str, name: &str) -> ww_si::exact_units::MarkerIdOwned {
    ww_si::exact_units::MarkerIdOwned {
        crate_name: crate_name.into(),
        name: name.into(),
    }
}

/// `exact_units`' definition of the unit `U`, as the walker puts it into the model.
fn unit_def<U: ww_si::Unit>() -> ww_si::exact_units::UnitDefOwned {
    (*U::EXPR.def().expect("a named unit")).into()
}

/// `exact_units`' definition of the quantity `Q`, as the walker puts it into the model: its parent by id.
fn quantity_def<Q: ww_si::QuantitySpec>() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Quantity((*Q::DEF).into())
}

/// A system of crate `my_api` other than SI (exact_units UNIT-9), small enough to read: three bases g, cm, s; the rule
/// maps s, m and kg (1 m is 100 cm, 1 kg is 1000 g), not the ampere; one row by quantity and one quantity the rule
/// doesn't bridge.
fn cgs_system() -> ww_self::MarkerDefOwned {
    let exps = |halves: &[i8]| halves.iter().map(|h| ww_si::Exp::from_halves(*h)).collect();
    let rule = |halves: &[i8], pow10: i8| {
        Some(ww_si::BaseRuleOwned {
            exps: exps(halves),
            factor: ww_si::Magnitude::new(1, 1, pow10, 0, 0),
        })
    };
    ww_self::MarkerDefOwned::System(ww_si::SystemDefOwned {
        id: marker_id("my_api", "Cgs"),
        bases: vec!["g".into(), "cm".into(), "s".into()],
        set_to_one: vec![ww_si::SetToOneOwned {
            symbol: "k".into(),
            si: ww_si::Magnitude::ONE,
        }],
        by_dim: vec![
            rule(&[0, 0, 2], 0),
            rule(&[0, 2], 2),
            rule(&[2], 3),
            None,
            None,
            None,
            None,
        ],
        by_quantity: vec![ww_si::BridgeDefOwned {
            si: marker_id("exact_units", "ElectricCharge"),
            here: marker_id("my_api", "CgsCharge"),
            factor: ww_si::Magnitude::new(1, 1, -1, 0, 0),
        }],
        no_rule: vec![marker_id("exact_units", "Frequency")],
    })
}

/// A user's `unit!(Rpm, "rpm", ..)` of crate `my_api`: rad/s times π/30.
fn rpm() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Unit(ww_si::exact_units::UnitDefOwned {
        id: marker_id("my_api", "Rpm"),
        names: ww_si::UnitNames::new("rpm", ww_si::PrefixPolicy::None).into(),
        dim: dim_of([-1, 0, 0, 0, 0, 0, 0], &[("exact_units", "Radian", 1)]),
        quantity: None,
        scale: ww_si::Magnitude::new(1, 30, 0, 0, 1),
        provenance: ww_si::exact_units::ProvenanceOwned::Defined,
    })
}

/// `unit!(InchOfMercury32f, .., conventional("NIST SP 811", 2008))`: a scale that is a value a source prints.
fn inch_of_mercury_32f() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Unit(ww_si::exact_units::UnitDefOwned {
        id: marker_id("exact_units", "InchOfMercury32f"),
        names: ww_si::UnitNames::new("inHg (32 °F)", ww_si::PrefixPolicy::None).into(),
        dim: dim(ww_si::Dim::new(-2, -1, 1, 0, 0, 0, 0)),
        quantity: None,
        scale: ww_si::Magnitude::ratio(338638, 100),
        provenance: ww_si::exact_units::ProvenanceOwned::Conventional {
            source: "NIST SP 811".into(),
            year: 2008,
        },
    })
}

/// `Ohm`'s `unit!` line with `quantity crate::quantities::Resistance`: a unit of a quantity of its own (STD-68,
/// UNIT-8), no `Per<Volt, Ampere>`.
fn ohm() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Unit(unit_def::<ww_si::units::Ohm>())
}

/// °C as `origin!` declares it, from 0 K: the unit's zero, no modulus.
fn celsius() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Origin(ww_self::OriginDefOwned {
        id: marker_id("exact_units", "Celsius"),
        unit: unit_def::<ww_si::units::Kelvin>(),
        symbol: "°C".into(),
        reference: ww_self::units::unit_zero(),
        offset: ww_si::Offset::decimal(27315, -2),
        modulus: None,
        step: ww_si::Magnitude::ONE,
        shown: ww_si::Offset::decimal(27315, -2),
    })
}

/// A G.711 μ-law byte (LVL-6), as `conformance_api`'s `coded_mu_law` is.
pub type MuLawByte = ww_si::codec::Coded<
    ww_si::codec::MuLaw,
    ww_si::Fixed<ww_si::units::Ratio, ww_si::prefix::Pow2<-13>, i16>,
    u8,
>;

/// A G.711 μ-law byte with 0x7F spare, as `conformance_api`'s `coded_mu_law_single_zero` is.
pub type SingleZeroByte = ww_si::codec::Coded<
    ww_si::codec::MuLawSingleZero,
    ww_si::Fixed<ww_si::units::Ratio, ww_si::prefix::Pow2<-13>, i16>,
    u8,
>;

/// `SingleZeroByte` or its spare code 0x7F as the niche, as `conformance_api`'s `niched_mu_law` is.
pub type NichedMuLaw =
    ww_si::exact_units::niche::Niched<SingleZeroByte, ww_si::exact_units::niche::Null<0x7F>, u8>;

/// A 10-bit narrow-range PQ code (STD-112), as `conformance_api`'s `coded_pq` is.
pub type PqCode = ww_si::codec::Coded<
    ww_si::codec::Transfer<ww_si::codec::video::Narrow10, ww_si::codec::video::Pq>,
    ww_si::codec::video::NarrowSignal10,
    u16,
>;

fn pq(raw: u16) -> PqCode {
    PqCode::try_from_raw(raw).unwrap()
}

/// PQ's `Curve::DEF` as the model holds it, through its own bytes.
fn pq_def() -> ww_self::MarkerDefOwned {
    let compiled = <ww_si::codec::video::Pq as ww_si::codec::Curve>::DEF;
    let mut buf = [0u8; 1024];
    let bytes =
        wire_weaver::shrink_wrap::SerializeShrinkWrap::to_ww_bytes(&compiled, &mut buf).unwrap();
    ww_self::MarkerDefOwned::Curve(
        <ww_si::codec::CurveDefOwned as wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned>::from_ww_bytes_owned(
            bytes,
        )
        .unwrap(),
    )
}

fn single_zero(raw: u8) -> SingleZeroByte {
    SingleZeroByte::try_from_raw(raw).unwrap()
}

/// `MuLaw`'s `Codec::DEF` as the model holds it.
fn mu_law_def() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Codec(ww_si::codec::CodecDefOwned {
        id: marker_id("exact_units", "MuLaw"),
        shape: ww_si::codec::CodecShapeOwned::MuLaw,
        spare: vec![],
        codes: ww_si::codec::CodeSpan::all::<u8>(),
        nominal: None,
        curve: None,
    })
}

/// `MuLawSingleZero`'s `Codec::DEF` as the model holds it: 0x7F spare.
fn mu_law_single_zero_def() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Codec(ww_si::codec::CodecDefOwned {
        id: marker_id("exact_units", "MuLawSingleZero"),
        shape: ww_si::codec::CodecShapeOwned::MuLaw,
        spare: vec![ww_si::codec::CodeSpan::one(0x7F)],
        codes: ww_si::codec::CodeSpan::all::<u8>(),
        nominal: None,
        curve: None,
    })
}

/// `Narrow8`'s `Codec::DEF` as the model holds it: an affine `CodecShape::Offset` with a nominal range (LVL-8,
/// STD-111).
fn narrow8_def() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Codec(ww_si::codec::CodecDefOwned {
        id: marker_id("exact_units", "Narrow8"),
        shape: ww_si::codec::CodecShapeOwned::Offset { zero: 16 },
        spare: vec![
            ww_si::codec::CodeSpan::one(0),
            ww_si::codec::CodeSpan::one(255),
        ],
        codes: ww_si::codec::CodeSpan::all::<u8>(),
        nominal: Some(ww_si::codec::CodeSpan { low: 16, high: 235 }),
        curve: None,
    })
}

/// A hand-authored `CodecDef::curve`, STD-111's `CurveDef` wire form: no concrete `Codec` in exact_units sets
/// `curve: Some(..)` yet (API-62's `Transfer<Q, C>` is the only place that does, and it isn't walkable), so this
/// is the only check that `curve`, every `CurveForm` and both kinds of `ExpBase` cross the wire right.
fn curve_def() -> ww_self::MarkerDefOwned {
    use ww_si::codec::{CurveForm, ExpBase, Referred, Segment};
    use ww_si::exact_units::Fraction;
    let segments = vec![
        Segment {
            from: Fraction::ZERO,
            form: CurveForm::Affine {
                gain: Fraction::new(1, 2),
                offset: Fraction::ZERO,
            },
        },
        Segment {
            from: Fraction::new(1, 4),
            form: CurveForm::Power {
                gain: Fraction::ONE,
                scale: Fraction::new(1, 2),
                shift: Fraction::new(1, 10),
                exponent: Fraction::int(2),
                offset: Fraction::ZERO,
            },
        },
        Segment {
            from: Fraction::new(1, 2),
            form: CurveForm::Exp {
                gain: Fraction::new(1, 3),
                base: ExpBase::E,
                scale: Fraction::ONE,
                shift: Fraction::new(1, 2),
                offset: Fraction::ZERO,
            },
        },
        Segment {
            from: Fraction::new(3, 4),
            form: CurveForm::Exp {
                gain: Fraction::ONE,
                base: ExpBase::Exactly(Fraction::new(11, 10)),
                scale: Fraction::ONE,
                shift: Fraction::ZERO,
                offset: Fraction::ZERO,
            },
        },
        Segment {
            from: Fraction::new(7, 8),
            form: CurveForm::RationalPower {
                m1: Fraction::new(2610, 16384),
                m2: Fraction::new(2523, 32),
                c1: Fraction::new(3424, 4096),
                c2: Fraction::new(2413, 128),
                c3: Fraction::new(2392, 128),
            },
        },
    ];
    ww_self::MarkerDefOwned::Codec(ww_si::codec::CodecDefOwned {
        id: marker_id("exact_units", "Narrow8"),
        shape: ww_si::codec::CodecShapeOwned::Offset { zero: 16 },
        spare: vec![
            ww_si::codec::CodeSpan::one(0),
            ww_si::codec::CodeSpan::one(255),
        ],
        codes: ww_si::codec::CodeSpan::all::<u8>(),
        nominal: Some(ww_si::codec::CodeSpan { low: 16, high: 235 }),
        curve: Some(ww_si::codec::CurveDefOwned {
            id: marker_id("doc", "Curve"),
            referred: Referred::Display,
            unit: marker_id("exact_units", "Nit"),
            scale: Fraction::int(10_000),
            low: Fraction::ZERO,
            high: Fraction::ONE,
            segments,
        }),
    })
}

/// The Unix epoch as `origin!` declares it (PT-4): on `PosixScale`, a time scale that counts days of 86400 s from an
/// agreed zero.
fn unix_epoch() -> ww_self::MarkerDefOwned {
    ww_self::MarkerDefOwned::Origin(ww_self::OriginDefOwned {
        id: marker_id("exact_units", "UnixEpoch"),
        unit: unit_def::<ww_si::units::Second>(),
        symbol: "s UTC".into(),
        reference: ww_self::ReferenceDefOwned::from(
            &<ww_si::origins::PosixScale as ww_si::Reference>::DEF,
        ),
        offset: ww_si::Offset::ZERO,
        modulus: None,
        step: ww_si::Magnitude::ONE,
        shown: ww_si::Offset::ZERO,
    })
}

fn micros(value: u32) -> ww_si::Second {
    ww_si::Second::from_parts(
        ww_si::Prefix::Micro,
        ww_si::ww_numeric::NumericValue::U32(value),
    )
}

fn steerer(id: u64, host: &str, program: &str, pid: u32) -> ww_timebase::SteererOwned {
    ww_timebase::SteererOwned {
        id: ww_timebase::InstanceId(id),
        host: host.into(),
        program: program.into(),
        pid,
    }
}

/// The terms of a program that arms a level (SRV-122).
fn arm_take(time: Option<u32>, who: &str) -> ww_arming::TakeOwned {
    ww_arming::TakeOwned {
        time: time.map(hold_ms),
        who: who.into(),
    }
}

fn arm_granted(time: u32, keeps_going: bool) -> ww_arming::Granted {
    ww_arming::Granted {
        time: hold_ms(time),
        keeps_going,
    }
}

/// An end after steps that took too long.
fn arm_end(why: ww_arming::Ended, done: bool, failed: u32) -> ww_arming::EndRecord {
    ww_arming::EndRecord {
        why,
        done,
        kept: false,
        steps: ww_arming::Steps::Late,
        failed: ww_si::Fixed::new(UNib32(failed)),
    }
}

fn steer_point(steerer: Option<ww_timebase::SteererOwned>) -> ww_timebase::SteerPointOwned {
    ww_timebase::SteerPointOwned {
        local: micros(1_000_000),
        shared: ww_timebase::UnixMicros::from_raw(1_700_000_000_000_000),
        rate: ww_timebase::Ppb::new(-9_900_990),
        error: ww_timebase::Micros::new(250),
        steerer,
    }
}

fn device_info(
    no_observe_samples: bool,
    user_api_wire: Option<ww_link::WireVersion>,
) -> ww_link::DeviceInfoOwned {
    // a fixed version, not LINK_VERSION: the golden bytes must not change with a release
    let version = ww_link::CompactVersion::new(ww_link::LINK_VERSION.gid, 0, 5, 0);
    ww_link::DeviceInfoOwned {
        dev_link_version: version,
        api_model_version: version,
        user_api_version: wire_weaver::ww_version::FullVersionOwned::new(
            "test".into(),
            wire_weaver::ww_version::VersionOwned::new(0, 1, 0),
        ),
        hash: wire_weaver::ww_version::ApiHashPairOwned {
            no_docs: wire_weaver::ww_version::ApiHashOwned { hash: vec![1, 2] },
            with_docs: wire_weaver::ww_version::ApiHashOwned { hash: vec![] },
        },
        dev_max_message_len: 2048,
        packet_accumulation_time_us: 1000,
        token: 7,
        image_facts: ww_link::ImageFacts { no_observe_samples },
        user_api_wire,
        request_context: false,
        rx_frames: 0,
    }
}

/// A stream open as a host sends it (API-55): `raw` asks for the items as they are.
/// A Read of `/3` with a request context (SRV-47).
fn context_request(
    priority: ww_client_server::Priority,
    context: ww_client_server::RequestContext,
) -> ww_client_server::RequestOwned {
    ww_client_server::RequestOwned {
        seq: UVlq32Backfill(0),
        priority: priority.to_wire(),
        context: Some(Box::new(context)),
        path_kind: ww_client_server::PathKindOwned::Absolute {
            path: ww_client_server::resource_path([3]).to_vec(),
        },
        kind: ww_client_server::RequestKindOwned::Read,
    }
}

/// A Read of `/3` that a mount forwarder sent on for `peer` (SRV-79).
fn forwarded_request(
    peer: ww_client_server::forwarded::ForwardedPeer,
) -> ww_client_server::RequestOwned {
    context_request(
        ww_client_server::Priority::NORMAL,
        ww_client_server::RequestContext {
            trace: None,
            deadline: None,
            forwarded_for: Some(peer),
            principal: None,
        },
    )
}

fn stream_open(raw: bool) -> ww_client_server::RequestKindOwned {
    ww_client_server::RequestKindOwned::StreamOpen {
        resume: None,
        max_age: None,
        raw,
        args: wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(vec![0x2a]),
    }
}

/// A device's answer to a stream open with the codec it declares (API-55), and a stream function's result.
fn stream_opened(
    codec: Option<ww_client_server::stream::StreamCodec>,
) -> ww_client_server::stream::StreamOpenedOwned {
    use wire_weaver::shrink_wrap::{UVlq32, UVlq64};
    ww_client_server::stream::StreamOpenedOwned {
        session: UVlq32(3),
        oldest: UVlq64(0),
        live_from: UVlq64(0),
        resume_from: None,
        capacity: None,
        max_age: None,
        codec,
        result: wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(vec![0x80]),
    }
}

fn link_setup(
    client_meta: Option<ww_link::ClientMetaOwned>,
    host_user_wire: Option<ww_link::WireVersion>,
) -> ww_link::LinkSetupOwned {
    ww_link::LinkSetupOwned {
        host_user_version: wire_weaver::ww_version::FullVersionOwned::new(
            "test".into(),
            wire_weaver::ww_version::VersionOwned::new(0, 1, 0),
        ),
        host_max_message_len: 4096,
        token: 7,
        client_meta,
        host_user_wire,
        host_model_wire: None,
    }
}

/// The Rust derive as a consumer of the corpus.
pub struct Derive(std::collections::HashMap<&'static str, Typed>);

impl Default for Derive {
    fn default() -> Self {
        Derive(
            table()
                .into_iter()
                .chain(crate::shape_values::owned())
                .map(|t| (t.name, t))
                .collect(),
        )
    }
}

impl Derive {
    pub fn get(&self, name: &str) -> Option<&Typed> {
        self.0.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.0.keys().copied()
    }
}

impl crate::Consumer for Derive {
    const NAME: &'static str = "derive";

    fn encode(&self, case: &crate::corpus::Case) -> Option<Result<Vec<u8>, String>> {
        Some((self.get(&case.name)?.encode)())
    }

    fn decode(&self, case: &crate::corpus::Case) -> Option<crate::DecodeResult> {
        Some(match (self.get(&case.name)?.decode)(&case.golden()) {
            Decoded::Equal => Ok(Ok(())),
            Decoded::Differs(e) => Ok(Err(e)),
            Decoded::Failed(e) => Err(e),
        })
    }
}

/// The tag of an API whose hash without docs is `first` and the numbers after it (SRV-129).
fn mount_tag(first: u8) -> ww_client_server::mount::ApiTag {
    use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned};
    let hash = ApiHashPairOwned {
        no_docs: ApiHashOwned {
            hash: (first..first + 8).collect(),
        },
        with_docs: ApiHashOwned { hash: vec![] },
    };
    ww_client_server::mount::ApiTag::of_owned(&hash).expect("a hash of 8 bytes")
}

/// A mount slot's presence with a backend mounted (SRV-76): crate, version, hashes, wire version and which load it is.
fn mount_up(
    load: Option<wire_weaver::ww_api::mount::LoadCount>,
) -> wire_weaver::ww_api::mount::MountPresenceOwned {
    use wire_weaver::ww_version::{
        ApiHashOwned, ApiHashPairOwned, FullVersionOwned, VersionOwned, WireVersion,
    };
    wire_weaver::ww_api::mount::MountPresenceOwned::Up {
        api: FullVersionOwned::new("hub_api".to_owned(), VersionOwned::new(0, 3, 1)),
        hash: ApiHashPairOwned {
            no_docs: ApiHashOwned {
                hash: vec![1, 2, 3, 4],
            },
            with_docs: ApiHashOwned { hash: vec![5, 6] },
        },
        wire: Some(WireVersion::new(1, 2)),
        load,
    }
}

/// A request of the staged and timed actions (API-66).
fn staging_request(
    path: &[u32],
    kind: ww_client_server::RequestKindOwned,
) -> ww_client_server::RequestOwned {
    let path = path
        .iter()
        .map(|index| ww_client_server::ResourceIndex::new(UNib32(*index)));
    ww_client_server::RequestOwned {
        seq: UVlq32Backfill(0),
        priority: ww_client_server::Priority::NORMAL.to_wire(),
        context: None,
        path_kind: ww_client_server::PathKindOwned::Absolute {
            path: path.collect(),
        },
        kind,
    }
}

/// The program's token in every hold case.
const HOLD_TOKEN: hold::HoldToken = hold::HoldToken::from_random(0x1122_3344_5566_7788);

/// A hold on the level `[3]` (SRV-118).
fn hold_request(op: HoldOpOwned) -> ww_client_server::RequestOwned {
    staging_request(&[3], ww_client_server::RequestKindOwned::from_hold(op))
}

fn hold_path(path: &[u32]) -> Vec<ww_client_server::ResourceIndex> {
    let ids = path.iter().map(|id| UNib32(*id));
    ids.map(ww_client_server::ResourceIndex::new).collect()
}

fn hold_ms(time: u32) -> ww_si::Millis<UNib32> {
    ww_si::Millis::new(UNib32(time))
}

/// `kind` at a fixed shared time.
fn at(kind: ww_client_server::RequestKindOwned) -> ww_client_server::RequestKindOwned {
    ww_client_server::RequestKindOwned::At {
        t: ww_si::origins::UnixMicros::from_raw(1_700_000_000_000_000),
        kind: Box::new(kind),
    }
}
