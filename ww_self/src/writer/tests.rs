use super::parts::{
    ArgRef, ArgumentList, EnumRef, ItemHead, MarkerRef, ParamRef, StructKind, StructRef, TypeRef,
};
use super::*;
use crate::{
    ApiBundle, ApiItemKind, Batching, Delivery, Field, Fields, FutureVersion, GenericParam,
    GenericParamKind, ItemEnum, ItemStruct, ItemStructExtra, Multiplicity, PropertyAccess, Repr,
    Type, Variant,
};
use shrink_wrap::ref_box::RefBox;
use ww_numeric::{NumericAnyType, NumericBaseType};
use ww_version::Version;

struct Two;

fn item(id: u32, ident: &'static str, docs: &'static [&'static str]) -> ApiItem<'static> {
    ApiItem {
        id: UNib32(id),
        kind: ApiItemKind::Property {
            ty: Type::OutOfLine {
                type_idx: UNib32(id),
            },
            access: PropertyAccess::ReadWrite { observe: false },
            write_err_ty: None,
            errors: None,
            batched: None,
        },
        multiplicity: Multiplicity::Flat,
        since: None,
        ident,
        docs: RefVec::Slice { slice: docs },
        optional: None,
        meta: None,
        identity: None,
    }
}

fn items() -> [ApiItem<'static>; 3] {
    let level = ApiItem {
        kind: ApiItemKind::StreamFn {
            ty: Type::OutOfLine {
                type_idx: UNib32(1),
            },
            delivery: Delivery::Counted,
            args: RefVec::Slice { slice: &[] },
            return_ty: None,
            errors: None,
            batched: Some(Batching::Untimed),
            batch_item_ty: None,
        },
        ..item(2, "level", &["Of the tank."])
    };
    [
        item(0, "led", &[]),
        item(1, "setpoint", &["Target.", "Of the oven."]),
        level,
    ]
}

fn types() -> [TypeLocation<'static>; 2] {
    let variant = |number, ident| Variant {
        docs: RefVec::Slice { slice: &[] },
        ident,
        fields: Fields::Unit,
        discriminant: UNib32(number),
        since: None,
    };
    let limited = ItemStruct {
        size: ElementSize::UnsizedFinalStructure,
        crate_idx: UNib32(0),
        docs: RefVec::Slice { slice: &[] },
        ident: "Limited",
        generics: RefVec::Slice {
            slice: Box::leak(Box::new([
                GenericParam {
                    ident: "T",
                    kind: GenericParamKind::Type,
                },
                GenericParam {
                    ident: "MIN",
                    kind: GenericParamKind::Const {
                        ty: Type::NumericAny(NumericAnyType::Base(NumericBaseType::I64)),
                    },
                },
                GenericParam {
                    ident: "EXP",
                    kind: GenericParamKind::Const {
                        ty: Type::NumericAny(NumericAnyType::Base(NumericBaseType::I8)),
                    },
                },
            ])),
        },
        fields: Fields::Named(RefVec::Slice {
            slice: Box::leak(Box::new([Field {
                ident: Some("value"),
                default: None,
                since: None,
                ty: Type::Param(UNib32(0)),
                docs: RefVec::Slice { slice: &[] },
                slot: None,
                series_opaque: false,
            }])),
        }),
        sparse: false,
        path: Some(RefVec::Slice { slice: &["parts"] }),
        instance_of: None,
        extra: Some(RefBox::new(Box::leak(Box::new(ItemStructExtra {
            transparent: true,
            marker: None,
        })))),
    };
    let mode = ItemEnum {
        size: ElementSize::SelfDescribing,
        repr: Repr::UNib32,
        crate_idx: UNib32(0),
        docs: RefVec::Slice { slice: &[] },
        ident: "Mode",
        generics: RefVec::Slice { slice: &[] },
        variants: RefVec::Slice {
            slice: Box::leak(Box::new([variant(0, "Off"), variant(1, "Heat")])),
        },
        path: None,
        instance_of: None,
        future_version: Some(FutureVersion::Off),
    };
    [Type::Struct(limited), Type::Enum(mode)].map(|ty| TypeLocation::InLine {
        ty,
        crate_idx: UNib32(0),
    })
}

impl BundleSource for Two {
    fn items(&self, list: &mut ItemList<'_, '_>) -> Result<(), ShrinkWrapError> {
        let mut property = |id, ident, docs| {
            let access = PropertyAccess::ReadWrite { observe: false };
            list.property(
                &ItemHead { id, ident, docs },
                &TypeRef::OutOfLine(id),
                access,
            )
        };
        property(0, "led", &[])?;
        property(1, "setpoint", &["Target.", "Of the oven."])?;
        let level = ItemHead {
            id: 2,
            ident: "level",
            docs: &["Of the tank."],
        };
        list.batched_stream(&level, &TypeRef::OutOfLine(1))
    }

    fn types(&self, list: &mut TypeList<'_, '_>) -> Result<(), ShrinkWrapError> {
        list.structure(&StructRef {
            crate_idx: 0,
            ident: "Limited",
            module: Some("parts"),
            generics: &[
                ParamRef::Type("T"),
                ParamRef::Int("MIN"),
                ParamRef::Int8("EXP"),
            ],
            kind: StructKind::Wrapper {
                field: "value",
                ty: TypeRef::Param(0),
            },
        })?;
        list.enumeration(&EnumRef {
            crate_idx: 0,
            ident: "Mode",
            variants: &["Off", "Heat"],
        })
    }
}

/// A bundle with every other part.
struct Everything;

impl BundleSource for Everything {
    fn items(&self, list: &mut ItemList<'_, '_>) -> Result<(), ShrinkWrapError> {
        let head = ItemHead {
            id: 0,
            ident: "run",
            docs: &["Heat."],
        };
        let mut arguments = |list: &mut ArgumentList<'_, '_>| {
            list.push("on", &TypeRef::Bool)?;
            list.push("name", &TypeRef::Text { len_max: 32 })?;
            let args = [
                ArgRef::Type(TypeRef::Number(&NumericBaseType::F32)),
                ArgRef::Int(-5),
                ArgRef::Int8(-2),
            ];
            list.push(
                "limit",
                &TypeRef::Instance {
                    type_idx: 1,
                    args: &args,
                },
            )
        };
        list.method(
            &head,
            &mut arguments,
            Some(&TypeRef::Number(&NumericBaseType::U8)),
        )?;
        list.method(
            &ItemHead {
                id: 1,
                ident: "stop",
                docs: &[],
            },
            &mut |_| Ok(()),
            None,
        )
    }

    fn types(&self, list: &mut TypeList<'_, '_>) -> Result<(), ShrinkWrapError> {
        use exact_units::units::{Kelvin, Second};
        use exact_units::{FixedScale, Unit, UnitExpr, prefix::Milli};
        let (UnitExpr::Named(second), UnitExpr::Named(kelvin)) = (Second::EXPR, Kelvin::EXPR)
        else {
            panic!("named units");
        };
        let markers = [
            MarkerRef::Unit(second),
            MarkerRef::Base(kelvin),
            MarkerRef::Scale(&<Milli as FixedScale>::DEF),
            MarkerRef::Unbounded,
            MarkerRef::Range,
            MarkerRef::RangeDec,
        ];
        markers.into_iter().try_for_each(|marker| {
            list.structure(&StructRef {
                crate_idx: 0,
                ident: "Marker",
                module: None,
                generics: &[],
                kind: StructKind::Marker(marker),
            })
        })
    }
}

/// The derived serializer writes what it reads from the bytes as the same bytes, and reads what was written.
#[test]
fn every_part_is_read_and_written_the_same() {
    let crates = [FullVersion::new("oven", Version::new(0, 1, 0))];
    let head = BundleHead {
        trait_name: "Oven",
        docs: &[],
        crates: &crates,
        wire: None,
    };
    let mut written = [0u8; 2048];
    let written = write_bundle(&mut written, &head, &Everything).unwrap();
    let read = ApiBundle::from_ww_bytes(written).unwrap();
    let mut again = [0u8; 2048];
    assert_eq!(read.to_ww_bytes(&mut again).unwrap(), written);

    let shown = format!("{read:?}");
    for part in [
        "Bool",
        "MaxLen",
        "Fixed(32)",
        "Instance",
        "Base(F32)",
        "Base(U8)",
        "I64(FFFFFFFFFFFFFFFB)",
        "Unit(UnitDef",
        "Base(UnitDef",
        "Scale(ScaleDef",
        "Unbounded",
        "Range",
        "RangeDec",
    ] {
        assert!(shown.contains(part), "{part} in {shown}");
    }
}

/// The bytes are those of the derived serializer, with and without a wire version.
#[test]
fn writes_what_the_derive_writes() {
    let crates = [FullVersion::new("oven", Version::new(0, 1, 0))];
    for wire in [None, Some(WireVersion::new(0, 1))] {
        for docs in [&[][..], &["An oven."][..]] {
            let bundle = ApiBundle {
                magic: MAGIC,
                ww_self_version: VERSION,
                root: ApiLevel {
                    docs: RefVec::Slice { slice: docs },
                    crate_idx: UNib32(0),
                    trait_name: "Oven",
                    items: RefVec::Slice { slice: &items() },
                    compact_id: None,
                    meta: None,
                },
                types: RefVec::Slice { slice: &types() },
                traits: RefVec::Slice { slice: &[] },
                ext_crates: RefVec::Slice { slice: &crates },
                root_omitted: None,
                wire,
                ext_wire: None,
                settings: None,
                moved_types: None,
                detail: None,
                short_name: None,
                bus: None,
            };
            let mut expected = [0u8; 512];
            let expected = bundle.to_ww_bytes(&mut expected).unwrap();
            let head = BundleHead {
                trait_name: "Oven",
                docs,
                crates: &crates,
                wire,
            };
            let mut written = [0u8; 512];
            assert_eq!(write_bundle(&mut written, &head, &Two).unwrap(), expected);
        }
    }
}

/// A buffer too short is an error at every length, never a panic or a short bundle.
#[test]
fn refuses_a_short_buffer() {
    let head = BundleHead {
        trait_name: "Oven",
        docs: &[],
        crates: &[],
        wire: None,
    };
    let mut buf = [0u8; 512];
    let len = write_bundle(&mut buf, &head, &Two).unwrap().len();
    for short in 0..len {
        assert!(
            write_bundle(&mut buf[..short], &head, &Two).is_err(),
            "{short}"
        );
    }
}
