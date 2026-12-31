//! The table's items as a `ww_self` model.
//!
//! The definitions of units, scales and origins go into the model whole, from the consts of `exact_units`, so a
//! client needs nothing but the device to show `21.5 °C`.

use exact_units::{
    MarkerId, OriginDef, QuantityDef, QuantityRef, ScaleDef, Unit, UnitDef, UnitExpr,
};
use shrink_wrap::prelude::*;
use wire_weaver::ww_version::{FullVersion, Version, WireVersion};
use ww_self::writer::parts::{
    ArgRef, ArgumentList, EnumRef, ItemHead, MarkerRef, ParamRef, StructKind, StructRef, TypeRef,
    scale_id,
};
use ww_self::writer::{BundleHead, BundleSource, ItemList, TypeList, write_bundle};
use ww_self::{NumericBaseType, PropertyAccess};

use crate::error::{SetupErrorKind, is_setup_error};
use crate::range::{Limits, NumberType};
use crate::registry::{Entry, Kind, Slot, Table};
use crate::value::{ChoiceDef, NumberShape, Quantity, Shape};

/// Different units, scales, origins, enums and generic types of one registry.
pub const TYPES_MAX: usize = 32;

/// The arguments of one method.
const ARGUMENTS_MAX: usize = 4;

/// Names of arguments without one.
const ARGUMENT_NAMES: [&str; ARGUMENTS_MAX] = ["arg0", "arg1", "arg2", "arg3"];

/// `crate_idx` of the registry itself and of `exact_units`.
const OWN_CRATE: u32 = 0;
const UNITS_CRATE: u32 = 1;

/// The version of the `exact_units` this crate is built with; a test compares it with `Cargo.lock`.
const EXACT_UNITS: FullVersion<'static> = FullVersion::new("exact_units", Version::new(0, 3, 1));

/// The unit and step of a plain number with a range: only a `Fixed` carries bounds that clients check.
const PLAIN: Quantity = Quantity {
    unit: match <exact_units::units::Ratio as Unit>::EXPR {
        UnitExpr::Named(def) => def,
        // spirit-level: allow(C0005) evaluated when the crate is built
        _ => panic!("a ratio is a named unit"),
    },
    is_base: false,
    scale: &<exact_units::prefix::One as exact_units::FixedScale>::DEF,
    origin: None,
};

/// A definition of the model's type list.
#[derive(Clone, Copy)]
enum Definition {
    /// `exact_units::Fixed<U, P, T, B>`.
    Fixed,
    /// `exact_units::Point<O, F>`.
    Point,
    Unbounded,
    Range,
    RangeDec,
    Unit {
        def: &'static UnitDef<'static>,
        is_base: bool,
    },
    Quantity(&'static QuantityDef<'static>),
    Scale(&'static ScaleDef),
    Origin(&'static OriginDef),
    Choice(&'static ChoiceDef),
}

impl Definition {
    fn is(&self, other: &Definition) -> bool {
        use Definition::*;
        match (self, other) {
            (Fixed, Fixed)
            | (Point, Point)
            | (Unbounded, Unbounded)
            | (Range, Range)
            | (RangeDec, RangeDec) => true,
            (Unit { def: a, .. }, Unit { def: b, .. }) => a.id == b.id,
            (Quantity(a), Quantity(b)) => a.id == b.id,
            (Scale(a), Scale(b)) => a.id == b.id,
            (Origin(a), Origin(b)) => a.id == b.id,
            // two enums of one name are two types
            (Choice(a), Choice(b)) => a.name == b.name && a.variants == b.variants,
            _ => false,
        }
    }
}

/// What the items use, each once; its place is its `type_idx`.
struct Definitions {
    list: [Option<Definition>; TYPES_MAX],
    is_full: bool,
}

impl Definitions {
    fn of(entries: &Table) -> Self {
        let mut all = Definitions {
            list: [None; TYPES_MAX],
            is_full: false,
        };
        for entry in entries.iter().filter_map(Slot::entry) {
            match entry.kind {
                Kind::Property { source, limits, .. } => all.add_shape(source.shape(), &limits),
                Kind::Stream { source, .. } => all.add_shape(source.shape(), &Limits::None),
                Kind::Method { callee, .. } => {
                    for shape in (0..ARGUMENTS_MAX).map_while(|at| callee.argument(at)) {
                        all.add_shape(shape, &Limits::None);
                    }
                    if let Some(shape) = callee.returns() {
                        all.add_shape(shape, &Limits::None);
                    }
                }
            }
        }
        all
    }

    fn add_shape(&mut self, shape: Shape, limits: &Limits) {
        match shape {
            Shape::Bool | Shape::Text(_) => {}
            Shape::Choice(def) => self.add(Definition::Choice(def)),
            Shape::Number(number) => {
                let Some(quantity) = quantity_of(&number, limits) else {
                    return;
                };
                self.add(Definition::Fixed);
                self.add(Definition::Unit {
                    def: quantity.unit,
                    is_base: quantity.is_base,
                });
                self.add_quantity(quantity.unit.quantity);
                self.add(Definition::Scale(quantity.scale));
                self.add(bounds_definition(limits));
                if let Some(origin) = quantity.origin {
                    self.add(Definition::Point);
                    self.add(Definition::Origin(origin));
                }
            }
        }
    }

    /// A quantity and what it is a kind of: a client looks each up by its name.
    fn add_quantity(&mut self, quantity: Option<QuantityRef<'static>>) {
        let mut next = quantity;
        while let Some(QuantityRef::Def(def)) = next {
            self.add(Definition::Quantity(def));
            next = def.parent;
        }
    }

    fn add(&mut self, definition: Definition) {
        for place in &mut self.list {
            match place {
                Some(there) if there.is(&definition) => return,
                Some(_) => {}
                None => {
                    *place = Some(definition);
                    return;
                }
            }
        }
        self.is_full = true;
    }

    fn index(&self, definition: &Definition) -> u32 {
        let place = self
            .list
            .iter()
            .position(|there| matches!(there, Some(there) if there.is(definition)));
        // every shape was added before one is written
        place
            .and_then(|at| u32::try_from(at).ok())
            .unwrap_or(u32::MAX)
    }

    fn named(&self, definition: &Definition) -> ArgRef<'static> {
        ArgRef::Type(TypeRef::OutOfLine(self.index(definition)))
    }
}

fn base_type(number: NumberType) -> &'static NumericBaseType {
    match number {
        NumberType::U8 => &NumericBaseType::U8,
        NumberType::U16 => &NumericBaseType::U16,
        NumberType::U32 => &NumericBaseType::U32,
        NumberType::U64 => &NumericBaseType::U64,
        NumberType::I8 => &NumericBaseType::I8,
        NumberType::I16 => &NumericBaseType::I16,
        NumberType::I32 => &NumericBaseType::I32,
        NumberType::I64 => &NumericBaseType::I64,
        NumberType::F32 => &NumericBaseType::F32,
        NumberType::F64 => &NumericBaseType::F64,
    }
}

/// What `number` measures in the model: a plain one with a range is a ratio, see [PLAIN].
fn quantity_of(number: &NumberShape, limits: &Limits) -> Option<Quantity> {
    let is_bounded = !matches!(limits, Limits::None);
    number.quantity.or(is_bounded.then_some(PLAIN))
}

fn bounds_definition(limits: &Limits) -> Definition {
    match limits {
        Limits::None | Limits::Invalid => Definition::Unbounded,
        Limits::Int { .. } => Definition::Range,
        Limits::Decimal { .. } => Definition::RangeDec,
    }
}

type Write<'w> = &'w mut dyn FnMut(&TypeRef<'_>) -> Result<(), ShrinkWrapError>;

/// Build the type of `shape` on the stack and hand it to `write`.
fn with_type(
    definitions: &Definitions,
    shape: Shape,
    limits: &Limits,
    write: Write<'_>,
) -> Result<(), ShrinkWrapError> {
    match shape {
        Shape::Bool => write(&TypeRef::Bool),
        Shape::Text(len_max) => write(&TypeRef::Text { len_max }),
        Shape::Choice(def) => write(&TypeRef::OutOfLine(
            definitions.index(&Definition::Choice(def)),
        )),
        Shape::Number(number) => with_number(definitions, &number, limits, write),
    }
}

fn with_number(
    definitions: &Definitions,
    number: &NumberShape,
    limits: &Limits,
    write: Write<'_>,
) -> Result<(), ShrinkWrapError> {
    let base = TypeRef::Number(base_type(number.base));
    let Some(quantity) = quantity_of(number, limits) else {
        return write(&base);
    };
    let ends = match *limits {
        Limits::Int { min, max } => (min, max, 0),
        Limits::Decimal { min, max, decimals } => {
            (min, max, 0_i8.saturating_sub_unsigned(decimals))
        }
        Limits::None | Limits::Invalid => (0, 0, 0),
    };
    let ends = [
        ArgRef::Int(ends.0),
        ArgRef::Int(ends.1),
        ArgRef::Int8(ends.2),
    ];
    let bounds = bounds_definition(limits);
    let type_idx = definitions.index(&bounds);
    let bounds = match bounds {
        Definition::Range => TypeRef::Instance {
            type_idx,
            args: ends.get(..2).unwrap_or_default(),
        },
        Definition::RangeDec => TypeRef::Instance {
            type_idx,
            args: &ends,
        },
        _ => TypeRef::OutOfLine(type_idx),
    };
    let unit = Definition::Unit {
        def: quantity.unit,
        is_base: quantity.is_base,
    };
    let fixed = TypeRef::Instance {
        type_idx: definitions.index(&Definition::Fixed),
        args: &[
            definitions.named(&unit),
            definitions.named(&Definition::Scale(quantity.scale)),
            ArgRef::Type(base),
            ArgRef::Type(bounds),
        ],
    };
    let Some(origin) = quantity.origin else {
        return write(&fixed);
    };
    write(&TypeRef::Instance {
        type_idx: definitions.index(&Definition::Point),
        args: &[
            definitions.named(&Definition::Origin(origin)),
            ArgRef::Type(fixed),
        ],
    })
}

/// The table as [write_bundle] asks for it.
struct Items<'a> {
    entries: &'a Table,
    definitions: &'a Definitions,
    with_docs: bool,
    /// The properties can be observed: all but the text of a mistake.
    observe: bool,
}

impl Items<'_> {
    fn item(
        &self,
        list: &mut ItemList<'_, '_>,
        id: u32,
        entry: &Entry,
    ) -> Result<(), ShrinkWrapError> {
        let docs = [entry.doc];
        let head = ItemHead {
            id,
            ident: entry.name,
            docs: match self.with_docs && !entry.doc.is_empty() {
                true => &docs,
                false => &[],
            },
        };
        let none = Limits::None;
        match entry.kind {
            Kind::Property {
                source,
                limits,
                writable,
            } => {
                let observe = self.observe;
                let access = match writable {
                    true => PropertyAccess::ReadWrite { observe },
                    false => PropertyAccess::ReadOnly { observe },
                };
                with_type(self.definitions, source.shape(), &limits, &mut |ty| {
                    list.property(&head, ty, access)
                })
            }
            Kind::Stream { source, .. } => {
                with_type(self.definitions, source.shape(), &none, &mut |ty| {
                    list.batched_stream(&head, ty)
                })
            }
            Kind::Method {
                callee, arguments, ..
            } => {
                let mut push = |args: &mut ArgumentList<'_, '_>| {
                    for (at, default) in ARGUMENT_NAMES.into_iter().enumerate() {
                        let Some(shape) = callee.argument(at) else {
                            break;
                        };
                        let ident = arguments.get(at).copied().unwrap_or(default);
                        with_type(self.definitions, shape, &none, &mut |ty| {
                            args.push(ident, ty)
                        })?;
                    }
                    Ok(())
                };
                match callee.returns() {
                    Some(shape) => with_type(self.definitions, shape, &none, &mut |ty| {
                        list.method(&head, &mut push, Some(ty))
                    }),
                    None => list.method(&head, &mut push, None),
                }
            }
        }
    }
}

impl BundleSource for Items<'_> {
    fn items(&self, list: &mut ItemList<'_, '_>) -> Result<(), ShrinkWrapError> {
        (0..)
            .zip(self.entries.iter().filter_map(Slot::entry))
            .try_for_each(|(id, entry)| self.item(list, id, entry))
    }

    fn types(&self, list: &mut TypeList<'_, '_>) -> Result<(), ShrinkWrapError> {
        self.definitions
            .list
            .iter()
            .flatten()
            .try_for_each(|definition| push_definition(list, definition))
    }
}

fn push_definition(
    list: &mut TypeList<'_, '_>,
    definition: &Definition,
) -> Result<(), ShrinkWrapError> {
    use ParamRef::{Int, Int8, Type};
    let of_exact_units = |ident, generics, kind| StructRef {
        crate_idx: UNITS_CRATE,
        ident,
        module: None,
        generics,
        kind,
    };
    let wrapper = |field, ty| StructKind::Wrapper {
        field,
        ty: TypeRef::Param(ty),
    };
    let item = match *definition {
        Definition::Fixed => of_exact_units(
            "Fixed",
            &[Type("U"), Type("P"), Type("T"), Type("B")],
            wrapper("value", 2),
        ),
        Definition::Point => of_exact_units("Point", &[Type("O"), Type("F")], wrapper("coord", 1)),
        Definition::Unbounded => {
            of_exact_units("Unbounded", &[], StructKind::Marker(MarkerRef::Unbounded))
        }
        Definition::Range => of_exact_units(
            "Range",
            &[Int("MIN"), Int("MAX")],
            StructKind::Marker(MarkerRef::Range),
        ),
        Definition::RangeDec => of_exact_units(
            "RangeDec",
            &[Int("MIN"), Int("MAX"), Int8("EXP")],
            StructKind::Marker(MarkerRef::RangeDec),
        ),
        Definition::Unit { def, is_base } => {
            let marker = match is_base {
                true => MarkerRef::Base(def),
                false => MarkerRef::Unit(def),
            };
            marked(def.id, "units", marker)
        }
        Definition::Quantity(def) => marked(def.id, "quantities", MarkerRef::Quantity(def)),
        Definition::Scale(def) => marked(scale_id(def), "prefix", MarkerRef::Scale(def)),
        Definition::Origin(def) => marked(def.id, "origins", MarkerRef::Origin(def)),
        Definition::Choice(def) => {
            return list.enumeration(&EnumRef {
                crate_idx: OWN_CRATE,
                ident: def.name,
                variants: def.variants,
            });
        }
    };
    list.structure(&item)
}

/// A named marker: one of `exact_units` in its `module`, or one the firmware declared.
fn marked(
    id: MarkerId<'static>,
    module: &'static str,
    marker: MarkerRef<'static>,
) -> StructRef<'static> {
    let is_known = id.crate_name == "exact_units";
    StructRef {
        crate_idx: if is_known { UNITS_CRATE } else { OWN_CRATE },
        ident: id.name,
        module: is_known.then_some(module),
        generics: &[],
        kind: StructKind::Marker(marker),
    }
}

/// Whether a client gets more with the docs than without: a doc of the API or of an item.
pub(crate) fn has_docs(doc: &str, entries: &Table) -> bool {
    !doc.is_empty()
        || entries
            .iter()
            .filter_map(Slot::entry)
            .any(|entry| !entry.doc.is_empty())
}

/// Write the model of `entries` into `buf`, with the docs of the items when there is a `doc`, and return its length.
pub(crate) fn write_model(
    buf: &mut [u8],
    version: &FullVersion<'static>,
    doc: Option<&'static str>,
    entries: &Table,
) -> Result<usize, SetupErrorKind> {
    let definitions = Definitions::of(entries);
    if definitions.is_full {
        return Err(SetupErrorKind::TooManyTypes);
    }
    let docs = [doc.unwrap_or_default()];
    let crates = [*version, EXACT_UNITS];
    let head = BundleHead {
        trait_name: "Api",
        docs: if docs == [""] { &[] } else { &docs },
        crates: &crates,
        wire: Some(WIRE),
    };
    let source = Items {
        entries,
        definitions: &definitions,
        with_docs: doc.is_some(),
        observe: cfg!(feature = "live") && !is_setup_error(entries),
    };
    write_bundle(buf, &head, &source)
        .map(<[u8]>::len)
        .map_err(|_| SetupErrorKind::ModelTooLong)
}

/// The wire version of every registry's API: a line that promises nothing between two versions of a firmware.
pub(crate) const WIRE: WireVersion = WireVersion::new(0, 1);

#[cfg(test)]
mod tests {
    use super::*;

    /// The model names the crate of its units by the version they were built from.
    #[test]
    fn exact_units_is_named_by_its_version() {
        let lock = include_str!("../../../../Cargo.lock");
        let (_, package) = lock
            .split_once("name = \"exact_units\"\nversion = \"")
            .expect("in the lockfile");
        let (version, _) = package.split_once('"').expect("a version");
        let Version {
            major,
            minor,
            patch,
            ..
        } = EXACT_UNITS.version;
        assert_eq!(version, format!("{}.{}.{}", major.0, minor.0, patch.0));
    }
}
