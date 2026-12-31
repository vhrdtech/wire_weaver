//! Which evolution rule a breaking change breaks, with the docs page that explains it.

use std::fmt;

use crate::compat::RootCause;

/// An evolution rule, as written down in `docs/evolution/rules.md`, `rules_api.md` and a few other pages.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    /// Traits, resources and types are never removed: clients and code using them break.
    Removed,
    /// A rename keeps the wire, but breaks Rust code using the old name.
    Renamed,
    /// Resources are identified by their position in a trait: new ones go at the end.
    Moved,
    /// A resource moved to another place across a wire break (`#[moved_from]`, EVO-40): the same resource at a new
    /// path, which code using the old path doesn't find.
    MovedAcross,
    /// A trait's `ww_global` id never changes and is never removed.
    GlobalId,
    /// A resource of the old version and the same one of the new version work together, both ways.
    Resource,
    /// A type written by either version is read by the other one.
    Type,
    /// A max length (`MaxLen<T, N>`) is only raised or removed, never lowered or added.
    MaxLen,
    /// Named and unnamed fields are different Rust types.
    FieldKind,
    /// An `#[optional]` item stays optional and in its group.
    Optional,
    /// An enum's catch-all for variants from a newer version (`#[future_version]`) is part of its Rust type.
    CatchAll,
    /// A marker type argument of a generic type (a unit, a prefix or scale of `ww_si::Fixed`, an origin of a
    /// `Point`, `Wrapping`) is its meaning: the same bytes, but read as another quantity. Compared by value where the
    /// model defines it (EVO-17): lbf·s read as N·s.
    Meaning,
    /// A bound (`ww_si::Range` and friends) is part of the contract: values outside the reader's bound are refused.
    Bound,
    /// Arguments added at the end with a default, or promoted to a `#[flatten]` struct (EVO-22): the same bytes,
    /// but handlers and client calls take other parameters.
    Signature,
    /// An enum variant is never removed: Rust code using it breaks. The wire keeps with a catch-all (a reader of the
    /// new version takes an old writer's value as it), the type check finds the break of an enum without one.
    VariantRemoved,
    /// A type that only a removed variant used goes with it (EVO-120): Rust code naming it breaks, the wire keeps as
    /// it does without the variant.
    TypeOfRemovedVariant,
    /// How a recorder lays a stream out (`#[track]`, API-71) is the identity of its tracks: another layout, flags
    /// word or fewer dimensions is another track, which tapes of the two versions don't share.
    Track,
    /// A settings group's slot is what a stored record names its value by (EVO-87): a removed field's slot is
    /// retired, and a retired slot is never given to a field again or un-retired.
    SettingSlot,
    /// A settings slot's type changes only the way the type itself may evolve (EVO-87): firmware of either version
    /// reads the record the other one wrote.
    SettingType,
    /// A root's common-error detail type (`#[ww_api_root(detail = D)]`, API-80) is part of its handlers' and
    /// clients' Rust types: removing it keeps the wire, but code decoding the details breaks.
    Detail,
    /// A bus API's groups and sync points (`#[chorus_bus]`, CBUS-1) are named on the wire by position: new ones are
    /// appended, and a group's role, count and members and a sync point's staged items never change.
    Bus,
}

impl Rule {
    /// The rule in one sentence.
    pub fn summary(&self) -> &'static str {
        match self {
            Rule::Removed => {
                "traits, resources and types are never removed, clients and code using them break"
            }
            Rule::Renamed => "a rename keeps the wire, but breaks Rust code using the old name",
            Rule::Moved => "resources are identified by position, new ones go at the end",
            Rule::MovedAcross => {
                "a resource moved to another place on a new wire line keeps its signature, but code and clients \
                 using its old path break"
            }
            Rule::GlobalId => "a trait's ww_global id never changes and is never removed",
            Rule::Resource => {
                "a resource works between the old and the new version, both ways (old client with a new device, \
                 new client with an old device)"
            }
            Rule::Type => "a type written by either version is read by the other one",
            Rule::MaxLen => "a max length is only raised or removed, never lowered or added",
            Rule::FieldKind => "named and unnamed fields are different Rust types",
            Rule::Optional => "an #[optional] item stays optional and in its group",
            Rule::CatchAll => {
                "an enum's catch-all for newer variants keeps the wire, but is part of its Rust type: it is \
                 never added, removed or renamed"
            }
            Rule::Meaning => {
                "a marker argument (unit, scale, origin) is what the bytes mean: changing its value keeps the \
                 bytes, but a reader takes one quantity for another (µs for ms, lbf·s for N·s)"
            }
            Rule::Bound => {
                "a bound is part of the contract: narrowed, the new version refuses what the old one writes; \
                 widened, the old version refuses what the new one writes"
            }
            Rule::Signature => {
                "arguments added at the end with a default, or promoted to a #[flatten] struct, keep the wire, \
                 but change the Rust signatures of handlers and client calls"
            }
            Rule::VariantRemoved => {
                "an enum variant is never removed: Rust code using it breaks, and a newer reader takes an older \
                 writer's value as the catch-all"
            }
            Rule::TypeOfRemovedVariant => {
                "a type is never removed: Rust code using it breaks, but only the removed variant brought it onto \
                 the wire"
            }
            Rule::Track => {
                "a stream's #[track] layout and flags never change and its dims are only added: recorders of the two \
                 versions would write tracks a reader can't put together"
            }
            Rule::SettingSlot => {
                "a settings slot names a stored value for good: a removed field's slot is retired, and a retired \
                 slot is never used again or un-retired"
            }
            Rule::SettingType => {
                "a settings slot's type changes only the way the type may evolve, as firmware of either version \
                 reads the record the other one stored"
            }
            Rule::Detail => {
                "a root's common-error detail type is never removed: the wire keeps, but handlers returning \
                 typed details and clients decoding them break"
            }
            Rule::Bus => {
                "a bus API's groups and sync points are named by position, new ones are appended: a group's role, \
                 count and members and a sync point's staged items never change, or nodes of the two versions \
                 take a message differently"
            }
        }
    }

    /// Docs page and section explaining the rule, relative to the repository root.
    pub fn doc(&self) -> &'static str {
        match self {
            Rule::Removed | Rule::Moved | Rule::Resource => {
                "docs/evolution/rules_api.md#adding-and-removing-resources"
            }
            Rule::MovedAcross => {
                "docs/evolution/rules_api.md#moving-a-resource-across-a-line-break"
            }
            Rule::Renamed => "docs/evolution/rules.md",
            Rule::GlobalId => "docs/nomicon/addressing_global_compact.md",
            Rule::Type => "docs/evolution/rules.md",
            Rule::MaxLen => "docs/evolution/rules.md#maximum-lengths",
            Rule::FieldKind => "docs/evolution/rules.md#unsized-types",
            Rule::Optional => "docs/evolution/rules_api.md#optional-items",
            Rule::CatchAll => "docs/evolution/rules.md#unsized-types",
            Rule::Meaning => "docs/evolution/units_by_meaning.md",
            Rule::Bound => "docs/evolution/rules.md#bounds",
            Rule::Signature => "docs/evolution/rules_api.md#arguments",
            Rule::VariantRemoved | Rule::TypeOfRemovedVariant => {
                "docs/evolution/rules.md#unsized-types"
            }
            Rule::Track => "docs/evolution/rules_api.md#attributes-that-only-describe",
            Rule::SettingSlot => "docs/evolution/rules_settings.md#adding-and-removing-fields",
            Rule::SettingType => "docs/evolution/rules_settings.md#changing-a-field-s-type",
            Rule::Detail => "docs/evolution/rules_api.md#the-common-error-detail-type",
            Rule::Bus => "docs/evolution/rules_api.md#a-bus-api",
        }
    }

    /// The rule is about Rust code, recorders or stored settings only: a change breaking it keeps every byte on the
    /// wire, devices and hosts of the two versions still work together.
    pub fn keeps_wire(&self) -> bool {
        matches!(
            self,
            Rule::Renamed
                | Rule::FieldKind
                | Rule::Optional
                | Rule::CatchAll
                | Rule::Signature
                | Rule::VariantRemoved
                | Rule::TypeOfRemovedVariant
                | Rule::Track
                | Rule::SettingSlot
                | Rule::SettingType
                | Rule::Detail
        )
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.summary(), self.doc())
    }
}

/// A breaking change found, and the rule it breaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: Rule,
    /// What changed, e.g. `Api::led_on removed`.
    pub message: String,
    /// The dependency trait, type or marker whose own definition actually changed, when the checker could tell
    /// (EVO-21): several findings with the same root are listed together, naming it once.
    pub root: Option<RootCause>,
}

impl Finding {
    pub fn new(rule: Rule, message: impl Into<String>) -> Self {
        Finding {
            rule,
            message: message.into(),
            root: None,
        }
    }

    pub fn with_root(rule: Rule, message: impl Into<String>, root: Option<RootCause>) -> Self {
        Finding {
            rule,
            message: message.into(),
            root,
        }
    }

    /// Whether the message contains `s`.
    pub fn contains(&self, s: &str) -> bool {
        self.message.contains(s)
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n    rule: {}", self.message, self.rule)
    }
}
