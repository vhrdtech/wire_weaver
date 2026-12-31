//! Evolution checker: compares a crate's traits and types with a snapshot of an earlier version of the same crate
//! (saved by `ww api save`), and tells which version position has to be bumped, following
//! [evolution rules](https://github.com/vhrdtech/wire_weaver/blob/master/docs/evolution/rules.md).
//!
//! * Breaking position (minor before 1.0, major after): a trait, resource or type is removed or renamed, a resource or
//!   type can't be used with the other version anymore in either direction (e.g. a field without `#[default]` is added,
//!   an enum gains a variant, an argument changes type), or a dependency crate is upgraded to an incompatible version.
//!   Renames don't change the wire, but they break Rust code, which is a SemVer break as well.
//! * Compatible position (patch before 1.0, minor after): anything else that changes, including doc comments only,
//!   as a released version's snapshot never changes.
//!
//! Resources are matched by id inside each trait, traits and types by name.
//!
//! The wire version (`[package.metadata.wire_weaver] wire = "w2.3"` in `Cargo.toml`, EVO-31) is
//! checked apart from the crate version, see [WireBump] (EVO-27):
//!
//! * A new line (`w2.3` -> `w3.0`): a change that breaks the wire, as above, but not one that only breaks Rust code
//!   (a rename, an argument added at the end with a default).
//! * A new revision (`w2.3` -> `w2.4`): a wire-compatible addition, e.g. a new method, a field or a trailing argument
//!   with a default, a dependency crate at a newer revision of its line.
//! * Nothing else needs a wire bump. A line bumped by hand for a change of meaning is always accepted.
//!
//! [diff] lists every difference instead, doc comments included, without classifying them.
//!
//! With the default `source` feature, [Check] parses an API crate from source and compares it with the snapshots in
//! its `api_snapshots/`, as `ww api check` does. An API crate runs it from a test of its own, so its lock file pins
//! the checker and `cargo test`, CI and a pre-commit hook all check the same way:
//!
//! ```no_run
//! // tests/evolution.rs of an API crate: `WW_API_SAVE=1 cargo test --test evolution` saves the current version's
//! // snapshot, plain `cargo test` fails without it
//! #[test]
//! fn api_evolution() {
//!     wire_weaver_evolution::Check::new(env!("CARGO_MANIFEST_DIR")).require_current(true).assert();
//! }
//! ```

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fmt;

use shrink_wrap::{ElementSize, SerializeShrinkWrapOwned};
use ww_self::errors::fmt_error_list;
use ww_self::visit_mut::VisitMut;
use ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, ApiLevelLocationOwned, ApiLevelOwned,
    BusApiOwned, ClaimMode, ErrorVariantOwned, FieldsOwned, FutureVersionOwned, MetaOwned,
    TrackLayout, TrackOwned, TypeLocationOwned, TypeOwned, VariantOwned,
};
use ww_version::{FullVersionOwned, VersionOwned, WireVersion};

use crate::compat::{
    Bounds, TypeCheck, Unwrapped, compare_items, field_name, fields, signature_change, type_name,
};
use crate::recorded::{Recorded, Unrecorded};
pub use compat::SignatureChange;
use ww_snapshots::Resolver;

#[cfg(feature = "source")]
mod check;
pub mod compat;
mod diff;
mod layout;
mod lifecycle;
mod moved;
#[cfg(feature = "source")]
pub mod pins;
pub mod recorded;
mod removed_types;
mod rule;
mod settings;
pub mod snapshot_files;
pub mod superseded;

#[cfg(feature = "source")]
pub use check::{
    Check, Comparison, CrateCache, NoSnapshot, Outcome, RemovedRoot, RootOutcome, RootsOutcome,
    SAVE_ENV, SaveStatus, Saved, SharedChange, UnitHint, UnreasonedSilence, missing_test_warning,
    unreasoned_message,
};
pub use compat::RootCause;
pub use diff::{Difference, diff};
use removed_types::RemovedWith;
pub use rule::{Finding, Rule};

/// `#[moved_from(w2.1, Thermo::self_test)]` on the new version's resource `Health::self_test` (EVO-40): the same
/// resource as `self_test` of `Thermo` at w2.1, moved across a wire break, see [compare_moved]. Read from the source,
/// not part of the API model (`wire_weaver_core::MovedFrom`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    /// The trait the resource is in on the new version, and its name there.
    pub trait_name: String,
    pub ident: String,
    /// The wire version named, on the line it moved from.
    pub wire: WireVersion,
    /// The trait it was in and its name there.
    pub from_trait: String,
    pub from_ident: String,
}

impl Move {
    /// `Thermo::self_test`.
    pub fn from_path(&self) -> String {
        format!("{}::{}", self.from_trait, self.from_ident)
    }
}

impl fmt::Display for Move {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#[moved_from({}, {})] on {}::{}",
            self.wire,
            self.from_path(),
            self.trait_name,
            self.ident
        )
    }
}

#[cfg(feature = "source")]
impl From<&wire_weaver_core::MovedFrom> for Move {
    fn from(moved: &wire_weaver_core::MovedFrom) -> Self {
        Move {
            trait_name: moved.trait_name.clone(),
            ident: moved.ident.clone(),
            wire: moved.wire,
            from_trait: moved.from_trait.clone(),
            from_ident: moved.from_ident.clone(),
        }
    }
}

const OLD: &str = "old version";
const NEW: &str = "new version";

/// Kind of change between two versions of a crate, from the least to the most severe.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// Traits and types are exactly the same, docs included.
    None,
    /// Only doc comments changed.
    DocsOnly,
    /// Wire and Rust compatible changes, e.g. new resources, new fields with `#[default]`, new types.
    Compatible,
    /// Old and new versions can't be used together.
    Breaking,
}

/// Version position that has to be bumped.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bump {
    None,
    /// Patch before 1.0, minor after.
    Compatible,
    /// Minor before 1.0, major after.
    Breaking,
}

/// Wire version position that has to be bumped (EVO-27), from the least to the most severe.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WireBump {
    /// Nothing on the wire changed: doc comments, renames, a `#[flatten]` promotion, error lists.
    None,
    /// A new revision on the line (`w2.3` -> `w2.4`): wire-compatible additions.
    Revision,
    /// A new line (`w2.3` -> `w3.0`): a wire break, peers of the two versions no longer talk.
    Line,
}

impl WireBump {
    /// The smallest wire version after `old` with this bump.
    pub fn apply(&self, old: WireVersion) -> WireVersion {
        match self {
            WireBump::None => old,
            WireBump::Revision => old.next_revision(),
            WireBump::Line => old.next_line(),
        }
    }

    /// Bump between two wire versions, [WireBump::None] when `new` is not newer.
    pub fn between(old: WireVersion, new: WireVersion) -> WireBump {
        if new.line.0 > old.line.0 {
            WireBump::Line
        } else if new > old {
            WireBump::Revision
        } else {
            WireBump::None
        }
    }
}

impl fmt::Display for WireBump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WireBump::None => "no wire bump",
            WireBump::Revision => "a new wire revision",
            WireBump::Line => "a new wire line",
        })
    }
}

impl Change {
    pub fn required_bump(&self) -> Bump {
        match self {
            Change::None => Bump::None,
            Change::DocsOnly | Change::Compatible => Bump::Compatible,
            Change::Breaking => Bump::Breaking,
        }
    }
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Change::None => "no changes",
            Change::DocsOnly => "doc comments only",
            Change::Compatible => "compatible changes",
            Change::Breaking => "breaking changes",
        })
    }
}

impl fmt::Display for Bump {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Bump::None => "no bump",
            Bump::Compatible => "compatible position (patch before 1.0, minor after)",
            Bump::Breaking => "breaking position (minor before 1.0, major after)",
        })
    }
}

/// Result of comparing two versions of a crate, see [compare].
#[derive(Debug)]
pub struct Report {
    pub old: FullVersionOwned,
    pub new: FullVersionOwned,
    pub change: Change,
    /// Why the change is breaking, with the rule each change breaks; empty if it isn't.
    pub breaking: Vec<Finding>,
    /// Additions and other compatible changes found.
    pub compatible: Vec<String>,
    /// Not affecting the verdict, e.g. an added resource without `#[since]`.
    pub warnings: Vec<String>,
    /// For information only: a dependency's trait or type the same on both sides with other doc comments (EVO-69).
    /// Its docs are its own crate's to bump for, never this crate's.
    pub notes: Vec<String>,
    /// Fields of the model that one of the snapshot files compared doesn't have (saved by an older wire_weaver), left
    /// out on both sides, see [compare_recorded].
    pub unrecorded: Vec<Unrecorded>,
    /// Wire versions of the crate on each side (EVO-24, EVO-26), `None` where it declares none.
    pub old_wire: Option<WireVersion>,
    pub new_wire: Option<WireVersion>,
    /// Wire position the changes need bumped (EVO-27), whether or not the crate declares a wire version.
    pub wire_bump: WireBump,
    /// Why [Self::wire_bump] is needed: the wire breaks (several caused by one dependency named once, EVO-21) for
    /// a new line, the wire-compatible additions for a new revision.
    pub wire_reasons: Vec<String>,
    /// Items, fields and variants with a `#[since]` newer than the new wire version: a host built with it refuses
    /// them on every device of this version, which [Self::check_wire] fails on.
    pub since_too_new: Vec<String>,
    /// The new version is on a later wire line than the old one: resources were matched by their path and by
    /// `#[moved_from]` (EVO-40), not by position.
    pub across_line: bool,
    /// Across a wire break, a resource added with the name of one removed from another place: the checker never
    /// takes it for the same one by itself, and suggests `#[moved_from]` where the signature is the same (EVO-40).
    pub proposals: Vec<String>,
    /// `#[moved_from]` attributes that name no resource of the old version, one whose signature differs, or a place
    /// on the same line: [Self::check_wire] fails on each.
    pub moved_from_errors: Vec<String>,
    /// `#[moved_from]` naming another line than the old version's, which this comparison can't check: an earlier
    /// break of a chain, or the break before the line compared within. [Check] verifies each against
    /// the snapshot of the line it names ([verify_move]) and empties this; a caller of [compare_moved] does the same.
    pub unverified_moves: Vec<Move>,
    /// Settings groups changed against a rule of stored settings (EVO-87, `docs/evolution/rules_settings.md`): a
    /// record a device stored outlives its firmware, so no version bump fixes one. [Self::check_settings] fails on
    /// each, except on w0.
    pub settings_errors: Vec<Finding>,
}

impl Report {
    /// Smallest version the new one has to be for the changes found.
    pub fn minimal_version(&self) -> VersionOwned {
        suggest(&self.old.version, self.change.required_bump())
    }

    /// Checks that the new version is bumped enough for the changes found. Otherwise, returns an error with the
    /// smallest sufficient version.
    pub fn check_version(&self) -> Result<(), String> {
        let (old, new) = (&self.old.version, &self.new.version);
        let required = self.change.required_bump();
        if triplet(new) < triplet(old) {
            return Err(format!(
                "new version {} is older than {}",
                display(new),
                display(old)
            ));
        }
        if bump(old, new) >= required {
            return Ok(());
        }
        Err(format!(
            "{} {} -> {} has {}, which requires a bump of the {}: {} or later",
            self.new.crate_id,
            display(old),
            display(new),
            self.change,
            required,
            display(&self.minimal_version())
        ))
    }

    /// Smallest wire version the new one has to be for the changes found, `None` when the old side declares none.
    pub fn minimal_wire(&self) -> Option<WireVersion> {
        self.old_wire.map(|old| self.wire_bump.apply(old))
    }

    /// Checks that the new wire version is bumped enough for the changes found (EVO-27) and that no `#[since]` is
    /// newer than it. A crate declaring no wire version on the old side has nothing to compare with, and passes; one
    /// that stops declaring it fails. Any bump beyond what is needed is accepted, e.g. a new line by hand for a
    /// change of meaning.
    pub fn check_wire(&self) -> Result<(), String> {
        let crate_id = &self.new.crate_id;
        let mut errors = vec![];
        match (self.old_wire, self.new_wire) {
            (None, _) => {}
            (Some(old), None) => errors.push(format!(
                "{crate_id} declared wire version {old}, the new version declares none"
            )),
            (Some(old), Some(new)) if new < old => {
                errors.push(format!("{crate_id} wire version {new} is older than {old}"))
            }
            // w0, the design line (EVO-41): breaks are accepted without a new line
            (Some(old), Some(new)) if old.is_design_line() && new.is_design_line() => {}
            (Some(old), Some(new)) if WireBump::between(old, new) < self.wire_bump => {
                errors.push(format!(
                    "{crate_id} wire {old} -> {new} has {}, which needs {}: {} or later",
                    self.wire_reasons_short(),
                    self.wire_bump,
                    self.wire_bump.apply(old)
                ))
            }
            _ => {}
        }
        for item in self.since_too_new.iter().chain(&self.moved_from_errors) {
            errors.push(item.clone());
        }
        match errors.is_empty() {
            true => Ok(()),
            false => Err(errors.join(".\n")),
        }
    }

    /// Checks that the settings groups keep the rules of stored settings ([Self::settings_errors], EVO-87). On w0,
    /// the design line, the differences are information: nothing stored there is promised to be read again.
    pub fn check_settings(&self) -> Result<(), String> {
        if self.new_wire.is_some_and(|w| w.is_design_line()) || self.settings_errors.is_empty() {
            return Ok(());
        }
        let errors: Vec<String> = self.settings_errors.iter().map(|f| f.to_string()).collect();
        Err(errors.join(".\n"))
    }

    /// [Self::wire_reasons], the first three and how many more.
    fn wire_reasons_short(&self) -> String {
        let mut short = self.wire_reasons[..self.wire_reasons.len().min(3)].join("; ");
        if self.wire_reasons.len() > 3 {
            short.push_str(&format!(" and {} more", self.wire_reasons.len() - 3));
        }
        short
    }

    /// The bumps needed, both in one line: `wire w1.0 -> w1.1 or later (a new wire revision), crate 0.1.0 -> 0.1.1 or
    /// later (compatible position ...)`.
    pub fn required(&self) -> String {
        let wire = match (self.old_wire, self.minimal_wire()) {
            _ if let Some(new) = self.new_wire.filter(|w| w.is_design_line()) => {
                format!("wire {new} (the design line: no wire bump)")
            }
            (Some(old), Some(_)) if self.wire_bump == WireBump::None => {
                format!("wire {old} (no wire bump)")
            }
            (Some(old), Some(min)) => format!("wire {old} -> {min} or later ({})", self.wire_bump),
            _ if self.wire_bump == WireBump::None => "no wire version declared".to_string(),
            _ => format!("no wire version declared ({} if it were)", self.wire_bump),
        };
        let required = self.change.required_bump();
        let crate_ = match required {
            Bump::None => format!("crate {} (no bump)", display(&self.old.version)),
            _ => format!(
                "crate {} -> {} or later ({required})",
                display(&self.old.version),
                display(&self.minimal_version())
            ),
        };
        format!("{wire}, {crate_}")
    }

    /// [Self::breaking] grouped by [Finding::root], in the order each root was first found: several items broken by
    /// the same dependency change are listed together instead of looking like unrelated breaks (EVO-21). Only roots
    /// reached by more than one finding are grouped; the rest (including every finding without one) come back as
    /// `rest`, in their original order.
    pub fn breaking_groups(&self) -> (Vec<(&RootCause, Vec<&Finding>)>, Vec<&Finding>) {
        let mut groups: Vec<(&RootCause, Vec<&Finding>)> = vec![];
        for finding in &self.breaking {
            let Some(root) = &finding.root else { continue };
            match groups.iter_mut().find(|(r, _)| *r == root) {
                Some((_, items)) => items.push(finding),
                None => groups.push((root, vec![finding])),
            }
        }
        groups.retain(|(_, items)| items.len() > 1);
        let grouped: Vec<*const Finding> = groups
            .iter()
            .flat_map(|(_, items)| items.iter().map(|f| *f as *const Finding))
            .collect();
        let rest = self
            .breaking
            .iter()
            .filter(|f| !grouped.contains(&(*f as *const Finding)))
            .collect();
        (groups, rest)
    }
}

/// What the new version's crate says about its removals and moves, which the API model has no place for.
#[derive(Clone, Copy)]
pub(crate) struct Declared<'a> {
    /// Its `#[moved_from]` attributes (EVO-40).
    moves: &'a [Move],
    /// The types that left with a removed variant (EVO-120).
    removed_with: &'a RemovedWith,
}

impl<'a> Declared<'a> {
    /// Only `moves`.
    pub(crate) fn moves(moves: &'a [Move]) -> Self {
        static NONE: RemovedWith = RemovedWith::new();
        Declared {
            moves,
            removed_with: &NONE,
        }
    }
}

/// [compare] of what both sides recorded: a field of the API model that either side's snapshot file doesn't have
/// (saved by a wire_weaver from before the field) is left out on both, so that upgrading wire_weaver alone never
/// shows up as a change (EVO-13). [Recorded::default] for a bundle loaded from source, which has every field.
///
/// `moves` are the new version's `#[moved_from]` attributes (EVO-40), see [compare_moved]. `definitions` are bundles
/// with other crates' definitions in-line (`wire_weaver_core::SourceNotes::definitions` of a side loaded from source):
/// a definition one side left out by a signature that no embedded snapshot holds is looked up there, and one crate
/// version defined differently on each side (changed without a version bump) is compared by its two definitions
/// (EVO-67). `&[]` for none.
pub fn compare_recorded(
    resolver: &Resolver,
    old: &ApiBundleOwned,
    old_recorded: &Recorded,
    new: &ApiBundleOwned,
    new_recorded: &Recorded,
    moves: &[Move],
    definitions: &[&ApiBundleOwned],
) -> Result<Report, String> {
    let sides = ((old, old_recorded), (new, new_recorded));
    compare_declared(resolver, sides, Declared::moves(moves), definitions)
}

/// One side of a comparison, with what its snapshot file recorded.
type Side<'a> = (&'a ApiBundleOwned, &'a Recorded);

/// [compare_recorded] of the old and the new version, with all the new one's crate declares.
pub(crate) fn compare_declared(
    resolver: &Resolver,
    ((old, old_recorded), (new, new_recorded)): (Side<'_>, Side<'_>),
    declared: Declared<'_>,
    definitions: &[&ApiBundleOwned],
) -> Result<Report, String> {
    let mut unrecorded = old_recorded.unrecorded();
    unrecorded.extend(new_recorded.unrecorded());
    if unrecorded.is_empty() {
        return compare_with(resolver, old, new, true, declared, definitions);
    }
    let old = Recorded::leave_out(old, &unrecorded)?;
    let new = Recorded::leave_out(new, &unrecorded)?;
    // a field signatures include is missing on one side: its signatures were made over other bytes
    let signatures = unrecorded
        .iter()
        .all(|u| !ww_self::signature::includes(&u.owner, &u.field));
    let mut report = compare_with(resolver, &old, &new, signatures, declared, definitions)?;
    report.unrecorded = unrecorded.into_iter().collect();
    Ok(report)
}

/// Compare an old version of a crate with a new one. Both are crate bundles, as loaded by
/// `wire_weaver_core::load_crate` and saved by `ww api save`. The snapshots of the crates they refer to come from
/// [Resolver::global]; [compare_recorded] takes the resolver to use.
pub fn compare(old: &ApiBundleOwned, new: &ApiBundleOwned) -> Result<Report, String> {
    compare_moved(old, new, &[])
}

/// [compare] with the new version's `#[moved_from]` attributes (EVO-40), which `wire_weaver_core` reads from the
/// source (`load_crate_with_notes`), as they are not part of the API model.
///
/// Within a wire line, a resource is its position in its trait, and `moves` are not used. Across a wire break (the
/// new version on a later line than the old one), resources are matched by their path (trait and name) and by
/// `moves` naming a resource of the old version's line: each must have exactly the same signature, and is
/// reported as a move instead of a removal and an addition. A resource added with the name of one removed elsewhere
/// is never taken for it, only proposed ([Report::proposals]).
pub fn compare_moved(
    old: &ApiBundleOwned,
    new: &ApiBundleOwned,
    moves: &[Move],
) -> Result<Report, String> {
    compare_with(
        Resolver::global(),
        old,
        new,
        true,
        Declared::moves(moves),
        &[],
    )
}

/// Verifies one `#[moved_from]` of `new` against `line`, a snapshot of the line it names (EVO-40), as
/// [compare_moved] does for the moves from the old version's line: for those [Report::unverified_moves] lists. The
/// errors found, each naming the attribute.
pub fn verify_move(
    resolver: &Resolver,
    line: &ApiBundleOwned,
    new: &ApiBundleOwned,
    moved: &Move,
) -> Result<(), Vec<String>> {
    let report = compare_with(
        resolver,
        line,
        new,
        true,
        Declared::moves(std::slice::from_ref(moved)),
        &[],
    )
    .map_err(|e| vec![e])?;
    let mut errors = report.moved_from_errors;
    if !report.unverified_moves.is_empty() {
        let wire = line.wire.map_or("none".to_string(), |w| w.to_string());
        errors.push(format!(
            "{moved}: the snapshot given is at wire {wire}, not on line {}",
            moved.wire.line.0
        ));
    }
    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors),
    }
}

/// [compare_moved], checking definitions one side left out by their signatures when `signatures`.
fn compare_with(
    resolver: &Resolver,
    old: &ApiBundleOwned,
    new: &ApiBundleOwned,
    signatures: bool,
    declared: Declared<'_>,
    definitions: &[&ApiBundleOwned],
) -> Result<Report, String> {
    let (Some(old_version), Some(new_version)) = (old.ext_crates.first(), new.ext_crates.first())
    else {
        return Err("not a crate snapshot, ext_crates[0] must be the crate itself".into());
    };
    if old_version.crate_id != new_version.crate_id {
        return Err(format!(
            "comparing different crates: {} and {}",
            old_version.crate_id, new_version.crate_id
        ));
    }
    // own traits and types are then from the same crate version on both sides, and only differences in the
    // definitions themselves are found
    let mut new = new.clone();
    new.ext_crates[0] = old_version.clone();
    // other crates' definitions by their shape: a dependency's doc fix is a note, never a change (EVO-69)
    let mut old = old.clone();
    let old_docs = compat::normalize_references(&mut old, definitions, resolver);
    let new_docs = compat::normalize_references(&mut new, definitions, resolver);
    let mut notes = docs_notes(&old_docs, &new_docs);
    let old = &old;
    // the format a snapshot was saved in is not part of the definitions
    new.ww_self_version = old.ww_self_version;
    let mut checker = Checker {
        old,
        new: &new,
        breaking: vec![],
        compatible: vec![],
        warnings: vec![],
        old_wire: old.wire,
        new_wire: new.wire,
        wire_additions: vec![],
        wire_lines: vec![],
        signatures,
        across: matches!((old.wire, new.wire), (Some(o), Some(n)) if n.line.0 > o.line.0),
        moves: declared.moves,
        removed_with: declared.removed_with,
        misdeclared: vec![],
        moved: vec![],
        removed: vec![],
        added: vec![],
        wire_breaks: vec![],
        proposals: vec![],
        moved_from_errors: vec![],
        unverified_moves: vec![],
        missing: vec![],
        definitions,
        resolver,
        settings_errors: vec![],
        settings_notes: vec![],
    };
    checker.compare_wire();
    checker.compare_detail();
    checker.compare_short_name();
    checker.compare_bus();
    checker.compare_traits();
    checker.compare_types();
    checker.compare_settings();
    checker.compare_dependency_wires();
    // a definition one side lacks makes the whole comparison impossible, never a breaking change of its own
    if !checker.missing.is_empty() {
        checker.missing.sort();
        checker.missing.dedup();
        return Err(format!(
            "{} {} can't be compared with {}: {}",
            old_version.crate_id,
            display(&old_version.version),
            display(&new_version.version),
            checker.missing.join("; ")
        ));
    }
    if !checker.misdeclared.is_empty() {
        return Err(checker.misdeclared.join("; "));
    }
    if old_version.version != new_version.version {
        notes.append(&mut checker.unused_removals());
    }
    let since_too_new = checker.since_not_newer();

    let change = if !checker.breaking.is_empty() {
        Change::Breaking
    } else if bytes(old, false)? != bytes(&new, false)? {
        if checker.compatible.is_empty() {
            checker
                .compatible
                .push("definitions changed, e.g. #[since], #[default] values, settings defaults, argument names or order of \
                 items".into());
        }
        Change::Compatible
    } else if bytes(old, true)? != bytes(&new, true)? {
        Change::DocsOnly
    } else {
        Change::None
    };
    notes.append(&mut checker.settings_notes);
    let (wire_bump, wire_reasons) = wire_bump(
        &checker.breaking,
        checker.wire_lines,
        checker.wire_breaks,
        checker.wire_additions,
    );
    Ok(Report {
        old: old_version.clone(),
        new: new_version.clone(),
        change,
        breaking: checker.breaking,
        compatible: checker.compatible,
        warnings: checker.warnings,
        notes,
        unrecorded: vec![],
        old_wire: old.wire,
        new_wire: new.wire,
        wire_bump,
        wire_reasons,
        since_too_new,
        across_line: checker.across,
        proposals: checker.proposals,
        moved_from_errors: checker.moved_from_errors,
        unverified_moves: checker.unverified_moves,
        settings_errors: checker.settings_errors,
    })
}

/// [Report::wire_bump] and [Report::wire_reasons]: a new line for any finding that breaks the wire (its rule doesn't
/// [keep it](Rule::keeps_wire)), a dependency on another line or a `wire_only` change (a resource at another
/// position across a break, EVO-40), several findings with one root named once, and
/// under the dependency's new line when the root is in that crate (EVO-21); else a new revision for any
/// wire-compatible addition.
fn wire_bump(
    breaking: &[Finding],
    lines: Vec<DependencyLine>,
    mut wire_only: Vec<String>,
    additions: Vec<String>,
) -> (WireBump, Vec<String>) {
    let mut roots: Vec<(&RootCause, usize)> = vec![];
    let mut plain = vec![];
    for finding in breaking.iter().filter(|f| !f.rule.keeps_wire()) {
        match &finding.root {
            Some(root) => match roots.iter_mut().find(|(r, _)| *r == root) {
                Some((_, n)) => *n += 1,
                None => roots.push((root, 1)),
            },
            None => plain.push(format!("a wire break ({})", finding.message)),
        }
    }
    let breaks = |n: usize| match n {
        1 => "a wire break".to_string(),
        n => format!("{n} wire breaks"),
    };
    let mut reasons = vec![];
    for line in &lines {
        let caused: Vec<String> = roots
            .iter()
            .filter(|(root, _)| root.crate_id == line.crate_id)
            .map(|(root, n)| format!("{} because {root} changed", breaks(*n)))
            .collect();
        reasons.push(match caused.is_empty() {
            true => line.message.clone(),
            false => format!("{} ({})", line.message, caused.join(", ")),
        });
    }
    for (root, n) in &roots {
        if !lines.iter().any(|line| line.crate_id == root.crate_id) {
            reasons.push(format!("{} because {root} changed", breaks(*n)));
        }
    }
    reasons.append(&mut plain);
    reasons.append(&mut wire_only);
    if !reasons.is_empty() {
        return (WireBump::Line, reasons);
    }
    match additions.is_empty() {
        true => (WireBump::None, vec![]),
        false => (WireBump::Revision, additions),
    }
}

/// A dependency crate on another wire line than before (EVO-27).
struct DependencyLine {
    crate_id: String,
    message: String,
}

struct Checker<'a> {
    old: &'a ApiBundleOwned,
    new: &'a ApiBundleOwned,
    breaking: Vec<Finding>,
    compatible: Vec<String>,
    warnings: Vec<String>,
    /// Wire versions of the compared crates (EVO-24, EVO-26), what `#[since]` names. `None` for a crate that declares
    /// none.
    old_wire: Option<WireVersion>,
    new_wire: Option<WireVersion>,
    /// Wire-compatible additions found, each a new wire revision (EVO-27), also listed in `compatible`.
    wire_additions: Vec<String>,
    /// Dependency crates on another wire line than before, each a new wire line (EVO-27).
    wire_lines: Vec<DependencyLine>,
    /// Definitions left out on one side are checked by their signatures, see [TypeCheck::compare_signatures].
    signatures: bool,
    /// The new version is on a later wire line: resources are matched by path and `moves` (EVO-40).
    across: bool,
    /// `#[moved_from]` of the new version.
    moves: &'a [Move],
    /// Where definitions left out by a signature no embedded snapshot holds are looked up, see [compare_recorded].
    definitions: &'a [&'a ApiBundleOwned],
    /// The moves verified, from the old place (trait, name) to the new one.
    moved: Vec<((String, String), (String, String))>,
    /// Across a break, resources removed and added (trait, name), for [Report::proposals].
    removed: Vec<(String, String)>,
    added: Vec<(String, String)>,
    /// Changes only the wire sees: a resource at another position across a break.
    wire_breaks: Vec<String>,
    proposals: Vec<String>,
    moved_from_errors: Vec<String>,
    unverified_moves: Vec<Move>,
    /// Generic definitions one side uses and has no definition of ([compat::TypeCheck::missing]): the versions
    /// can't be compared.
    missing: Vec<String>,
    /// [Declared::removed_with].
    removed_with: &'a RemovedWith,
    /// Types of [Self::removed_with] that something else still used in the old version: the crate must not say so.
    misdeclared: Vec<String>,
    /// Where the snapshots of the crates both sides refer to come from, see [compat::TypeCheck::resolver].
    resolver: &'a Resolver,
    /// [Report::settings_errors].
    settings_errors: Vec<Finding>,
    /// Settings defaults changed (EVO-87), for [Report::notes].
    settings_notes: Vec<String>,
}

impl<'a> Checker<'a> {
    /// A compatible change that the wire carries: a new wire revision (EVO-27).
    fn adds(&mut self, message: String) {
        self.wire_additions.push(message.clone());
        self.compatible.push(message);
    }

    fn breaks(&mut self, rule: Rule, message: String) {
        self.breaking.push(Finding::new(rule, message));
    }

    /// [Self::breaks] naming the dependency trait, type or marker whose own definition the checker found to
    /// differ, when it could tell (EVO-21).
    fn breaks_with_root(&mut self, rule: Rule, message: String, root: Option<RootCause>) {
        self.breaking.push(Finding::with_root(rule, message, root));
    }

    fn compare_traits(&mut self) {
        let old_traits = own_traits(self.old);
        let new_traits = own_traits(self.new);
        self.check_moves(&old_traits, &new_traits);
        for (name, old_level) in &old_traits {
            match new_traits.get(name) {
                Some(new_level) => self.compare_levels(name, old_level, new_level),
                None => {
                    self.breaks(Rule::Removed, format!("trait {name} removed"));
                    for item in &old_level.items {
                        if !self.moved_away(name, &item.ident) {
                            self.removed.push((name.to_string(), item.ident.clone()));
                        }
                    }
                }
            }
        }
        for (name, new_level) in &new_traits {
            if !old_traits.contains_key(name) {
                self.adds(format!("trait {name} added"));
                for item in &new_level.items {
                    if !self.moved_here(name, &item.ident) {
                        self.added.push((name.to_string(), item.ident.clone()));
                    }
                }
            }
        }
        for ((from_trait, from_ident), (to_trait, to_ident)) in self.moved.clone() {
            let item = |traits: &BTreeMap<&str, &'a ApiLevelOwned>, name: &str, ident: &str| {
                traits[name].items.iter().find(|i| i.ident == ident)
            };
            let (Some(old_item), Some(new_item)) = (
                item(&old_traits, &from_trait, &from_ident),
                item(&new_traits, &to_trait, &to_ident),
            ) else {
                continue;
            };
            let from = format!("{from_trait}::{from_ident}");
            self.breaks(
                Rule::MovedAcross,
                format!(
                    "{from} moved to {to_trait}::{to_ident} (#[moved_from], the same signature)"
                ),
            );
            self.compare_pair(&from, old_item, new_item);
        }
        self.propose(&old_traits, &new_traits);
    }

    /// Checks each `#[moved_from]` on a resource of the new version's own traits (EVO-40), and reports what doesn't
    /// hold in [Self::moved_from_errors], never dropping one quietly:
    ///
    /// * two naming one place of one line, one naming its own place, a place on the new version's line or a later
    ///   one (within a line a resource is its position), a place still there on the new version;
    /// * across a break from the old version's line: the revision named must not be newer than the old version, the
    ///   resource must be in the old version with exactly the same signature and not added after that revision, and
    ///   is then [Self::moved];
    /// * one naming another line than the old version's (an earlier break of a chain, or the break before the line
    ///   compared within) can't be checked against this old version: [Report::unverified_moves], which
    ///   [Check] verifies against that line's snapshot.
    fn check_moves(
        &mut self,
        old_traits: &BTreeMap<&str, &'a ApiLevelOwned>,
        new_traits: &BTreeMap<&str, &'a ApiLevelOwned>,
    ) {
        let item = |traits: &BTreeMap<&str, &'a ApiLevelOwned>, name: &str, ident: &str| {
            traits
                .get(name)
                .and_then(|level| level.items.iter().find(|i| i.ident == ident))
        };
        let mut claimed: Vec<&Move> = vec![];
        for moved in self.moves {
            let Some(new_item) = item(new_traits, &moved.trait_name, &moved.ident) else {
                // not in this API root: another root's, or none's, which Check reports
                continue;
            };
            let mut errors = vec![];
            if let Some(other) = claimed
                .iter()
                .find(|m| m.wire.same_line(&moved.wire) && m.from_path() == moved.from_path())
            {
                errors.push(format!(
                    "{}::{} names {} of line {} too: one resource can't become two",
                    other.trait_name,
                    other.ident,
                    moved.from_path(),
                    moved.wire.line.0
                ));
            }
            claimed.push(moved);
            let own_place = moved.from_trait == moved.trait_name && moved.from_ident == moved.ident;
            if own_place {
                errors.push(
                    "names its own place: across a break a resource at the same place is matched by its path \
                     anyway, remove the attribute"
                        .to_string(),
                );
            }
            match self.new_wire {
                None => errors.push(
                    "the API declares no wire version, and a move is from an earlier wire line".into(),
                ),
                Some(new_wire) if moved.wire.line.0 >= new_wire.line.0 => errors.push(format!(
                    "the API is at {new_wire}: within a line a resource is its position, so it can't have moved \
                     there; a move is from an earlier line"
                )),
                Some(_) => {}
            }
            if !own_place && item(new_traits, &moved.from_trait, &moved.from_ident).is_some() {
                errors.push(format!(
                    "{} is still there on the new version: a resource that stayed can't have moved too; remove \
                     the attribute, or the old resource",
                    moved.from_path()
                ));
            }
            if !errors.is_empty() {
                for e in errors {
                    self.moved_from_errors.push(format!("{moved}: {e}"));
                }
                continue;
            }
            let Some(old_wire) = self
                .old_wire
                .filter(|old| self.across && old.same_line(&moved.wire))
            else {
                self.unverified_moves.push(moved.clone());
                continue;
            };
            let mut error = |e: String| self.moved_from_errors.push(format!("{moved}: {e}"));
            if moved.wire > old_wire {
                error(format!(
                    "{} is newer than {old_wire}, the version compared with: name a revision {} had",
                    moved.wire,
                    moved.from_path()
                ));
                continue;
            }
            let Some(old_item) = item(old_traits, &moved.from_trait, &moved.from_ident) else {
                error(format!(
                    "{old_wire}, compared with, has no {}",
                    moved.from_path()
                ));
                continue;
            };
            if let Some(since) = old_item.since.filter(|since| *since > moved.wire) {
                error(format!(
                    "{} was added in {since} (#[since]), after {}",
                    moved.from_path(),
                    moved.wire
                ));
                continue;
            }
            let signature = self.same_signature(old_item, new_item);
            match signature {
                Ok(()) => self.moved.push((
                    (moved.from_trait.clone(), moved.from_ident.clone()),
                    (moved.trait_name.clone(), moved.ident.clone()),
                )),
                Err(e) => self.moved_from_errors.push(format!(
                    "{moved}: not the same signature as {} at {old_wire}, {e}; a resource that changed is a new \
                     one, without the attribute",
                    moved.from_path()
                )),
            }
        }
    }

    /// Whether `old_item` and `new_item` are the same resource but for their place: they work together both ways,
    /// with the same Rust signature, the same max lengths and types (the crate's own by name).
    fn same_signature(
        &self,
        old_item: &ApiItemOwned,
        new_item: &ApiItemOwned,
    ) -> Result<(), String> {
        let mut bounds = Bounds {
            strict_writer: Some(self.old),
            skip_signatures: !self.signatures,
            own_types_by_name: true,
            definitions: self.definitions,
            resolver: self.resolver,
            ..Bounds::default()
        };
        compare_items(
            (self.old, old_item, OLD),
            (self.new, new_item, NEW),
            &mut bounds,
        )?;
        compare_items(
            (self.new, new_item, NEW),
            (self.old, old_item, OLD),
            &mut bounds,
        )?;
        if let Some(change) = signature_change(&old_item.kind, &new_item.kind) {
            return Err(change.message);
        }
        if let Some(narrower) = bounds.narrower.first() {
            return Err(format!("max length changed ({narrower})"));
        }
        if let Some(unwrapped) = bounds.unwrapped.first() {
            return Err(unwrapped.describe(OLD));
        }
        if let Some(gained) = bounds.observe_gained.first() {
            return Err(format!("{gained} gained +observe"));
        }
        Ok(())
    }

    /// The old version's `name::ident` is a verified move to another place.
    fn moved_away(&self, name: &str, ident: &str) -> bool {
        self.moved.iter().any(|((t, i), _)| t == name && i == ident)
    }

    /// The new version's `name::ident` is a verified move from another place.
    fn moved_here(&self, name: &str, ident: &str) -> bool {
        self.moved.iter().any(|(_, (t, i))| t == name && i == ident)
    }

    /// Across a break, [Report::proposals]: each resource added with the name of one removed from another place.
    fn propose(
        &mut self,
        old_traits: &BTreeMap<&str, &'a ApiLevelOwned>,
        new_traits: &BTreeMap<&str, &'a ApiLevelOwned>,
    ) {
        let (Some(old_wire), true) = (self.old_wire, self.across) else {
            return;
        };
        let item = |traits: &BTreeMap<&str, &'a ApiLevelOwned>,
                    (name, ident): &(String, String)| {
            traits[name.as_str()]
                .items
                .iter()
                .find(|i| i.ident == *ident)
        };
        for added in &self.added {
            for removed in self
                .removed
                .iter()
                .filter(|r| r.1 == added.1 && r.0 != added.0)
            {
                let (Some(new_item), Some(old_item)) =
                    (item(new_traits, added), item(old_traits, removed))
                else {
                    continue;
                };
                let (to, from) = (
                    format!("{}::{}", added.0, added.1),
                    format!("{}::{}", removed.0, removed.1),
                );
                self.proposals.push(match self.same_signature(old_item, new_item) {
                    Ok(()) => format!(
                        "{to} is named like {from} of {old_wire}, removed: if it is the same resource, mark it \
                         #[moved_from({old_wire}, {from})]; a resource of the same name is never taken for the \
                         same one by itself"
                    ),
                    Err(e) => format!(
                        "{to} is named like {from} of {old_wire}, removed, but its signature differs ({e}): a new \
                         resource, which #[moved_from] can't name"
                    ),
                });
            }
        }
    }

    fn compare_levels(&mut self, name: &str, old: &'a ApiLevelOwned, new: &'a ApiLevelOwned) {
        // ww_global ids (API-20): hosts and devices of both versions must mean the same trait by the same number
        match (old.compact_id, new.compact_id) {
            (Some(old_id), Some(new_id)) if old_id != new_id => self.breaks(Rule::GlobalId, format!(
                "trait {name}: ww_global id changed from {} to {} (ids never change, a renamed trait keeps its id \
                 through `aliases` in wire_weaver_gid.json)",
                old_id.0, new_id.0
            )),
            (Some(old_id), None) => self.breaks(Rule::GlobalId, format!(
                "trait {name}: ww_global id {} gone (ids are never removed, a removed trait is marked `retired`)",
                old_id.0
            )),
            (None, Some(new_id)) => {
                self.adds(format!("trait {name}: ww_global id {} assigned", new_id.0))
            }
            _ => {}
        }
        self.compare_meta(
            &format!("trait {name}"),
            old.meta.as_ref(),
            new.meta.as_ref(),
        );
        match self.across {
            true => self.compare_items_by_path(name, old, new),
            false => self.compare_items_by_position(name, old, new),
        }
    }

    /// Within a line: a resource is its position in the trait (its id on the wire).
    fn compare_items_by_position(
        &mut self,
        name: &str,
        old: &'a ApiLevelOwned,
        new: &'a ApiLevelOwned,
    ) {
        let new_items: HashMap<u32, &ApiItemOwned> =
            new.items.iter().map(|item| (item.id.0, item)).collect();
        for old_item in &old.items {
            let path = format!("{name}::{}", old_item.ident);
            let Some(new_item) = new_items.get(&old_item.id.0) else {
                self.breaks(Rule::Removed, format!("{path} removed"));
                continue;
            };
            if old_item.ident != new_item.ident {
                if let Some(moved) = new.items.iter().find(|i| i.ident == old_item.ident) {
                    self.breaks(Rule::Moved, format!(
                        "{path} moved from id {} to {} (resources are identified by position, add new ones at the end)",
                        old_item.id.0, moved.id.0
                    ));
                    continue;
                }
                self.breaks(
                    Rule::Renamed,
                    format!(
                        "{path} renamed to {} (wire-compatible, but breaks Rust code)",
                        new_item.ident
                    ),
                );
            }
            self.compare_keyed(&path, (old, old_item), (new, new_item));
            self.compare_pair(&path, old_item, new_item);
        }
        for new_item in &new.items {
            // moved ones are already reported
            let is_new = |old_item: &ApiItemOwned| {
                old_item.id != new_item.id && old_item.ident != new_item.ident
            };
            if old.items.iter().all(is_new) {
                let path = format!("{name}::{}", new_item.ident);
                self.adds(format!("{path} added"));
                self.check_since(&path, new_item.since);
            }
        }
    }

    /// Across a break (EVO-40): a resource is its path, the trait and its name, unless `#[moved_from]` moved it
    /// ([Self::moved]); its position on the new line is a wire change only.
    fn compare_items_by_path(
        &mut self,
        name: &str,
        old: &'a ApiLevelOwned,
        new: &'a ApiLevelOwned,
    ) {
        // the resources that keep their place on each side, moves being matched by their attribute
        // `keyed!` companions are matched by their arrays, after them
        let companion = |i: &ApiItemOwned| matches!(i.kind, ApiItemKindOwned::Keys { .. });
        let old_items: Vec<&'a ApiItemOwned> = old
            .items
            .iter()
            .filter(|i| !self.moved_away(name, &i.ident) && !companion(i))
            .collect();
        let new_items: Vec<&'a ApiItemOwned> = new
            .items
            .iter()
            .filter(|i| !self.moved_here(name, &i.ident) && !companion(i))
            .collect();
        for old_item in &old_items {
            let path = format!("{name}::{}", old_item.ident);
            let Some(new_item) = new_items.iter().find(|i| i.ident == old_item.ident) else {
                self.breaks(Rule::Removed, format!("{path} removed"));
                self.removed
                    .push((name.to_string(), old_item.ident.clone()));
                continue;
            };
            if old_item.id != new_item.id {
                self.wire_breaks.push(format!(
                    "{path} at position {} on the new line, was {}",
                    new_item.id.0, old_item.id.0
                ));
            }
            self.compare_pair(&path, old_item, new_item);
        }
        for new_item in &new_items {
            if !old_items.iter().any(|i| i.ident == new_item.ident) {
                let path = format!("{name}::{}", new_item.ident);
                self.adds(format!("{path} added"));
                self.check_since(&path, new_item.since);
                self.added.push((name.to_string(), new_item.ident.clone()));
            }
        }
        self.compare_keyed_by_array(name, old, new);
    }

    /// Within a line, `old_item` and `new_item` at one position of the levels `old` and `new`, as `keyed!` companions
    /// (EVO-78): both key the array at one position.
    fn compare_keyed(
        &mut self,
        path: &str,
        (old, old_item): (&ApiLevelOwned, &ApiItemOwned),
        (new, new_item): (&ApiLevelOwned, &ApiItemOwned),
    ) {
        if let (Some(old_array), Some(new_array)) = (
            compat::keyed_array(old, old_item),
            compat::keyed_array(new, new_item),
        ) && old_array.id != new_array.id
        {
            self.breaks(
                Rule::Resource,
                format!(
                    "{path}: keys {} on the {OLD}, {} on the {NEW}",
                    old_array.ident, new_array.ident
                ),
            );
        }
    }

    /// Across a break, the `keyed!` companions of the trait `name` (EVO-78): each is the companion of its array,
    /// matched as any resource is (its path or `#[moved_from]`), so it follows the array wherever it moved, under
    /// the name it takes from it. One whose array has no companion on the other side is removed or added.
    fn compare_keyed_by_array(
        &mut self,
        name: &str,
        old: &'a ApiLevelOwned,
        new: &'a ApiLevelOwned,
    ) {
        let keyed = |level: &'a ApiLevelOwned| {
            level
                .items
                .iter()
                .filter_map(move |item| Some((item, compat::keyed_array(level, item)?)))
                .collect::<Vec<_>>()
        };
        let (old_keyed, new_keyed) = (keyed(old), keyed(new));
        // the array of the new version an old one is, the same trait here since `keyed!` keys its own trait's array
        let same = |old_array: &ApiItemOwned, new_array: &ApiItemOwned| {
            let moved = self
                .moved
                .iter()
                .find(|((t, i), _)| t == name && *i == old_array.ident);
            match moved {
                Some((_, (to_t, to_i))) => to_t == name && *to_i == new_array.ident,
                None => {
                    old_array.ident == new_array.ident && !self.moved_here(name, &new_array.ident)
                }
            }
        };
        let pairs: Vec<_> = old_keyed
            .iter()
            .map(|(old_item, old_array)| {
                let new_item = new_keyed.iter().find(|(_, a)| same(old_array, a));
                (*old_item, *old_array, new_item.map(|(item, _)| *item))
            })
            .collect();
        let mut matched = vec![];
        for (old_item, old_array, new_item) in pairs {
            let path = format!("{name}::{}", old_item.ident);
            let Some(new_item) = new_item else {
                self.breaks(
                    Rule::Removed,
                    format!(
                        "{path} removed (the keyed! companion of {})",
                        old_array.ident
                    ),
                );
                continue;
            };
            matched.push(new_item.id);
            if old_item.id != new_item.id {
                self.wire_breaks.push(format!(
                    "{path} at position {} on the new line, was {}",
                    new_item.id.0, old_item.id.0
                ));
            }
            self.compare_pair(&path, old_item, new_item);
        }
        for (new_item, new_array) in &new_keyed {
            if !matched.contains(&new_item.id) {
                let path = format!("{name}::{}", new_item.ident);
                self.adds(format!(
                    "{path} added (the keyed! companion of {})",
                    new_array.ident
                ));
                self.check_since(&path, new_item.since);
            }
        }
    }

    /// `old_item` and `new_item`, matched as the same resource, compared: both ways, their Rust signatures, error
    /// lists, `#[optional]` and meta.
    fn compare_pair(&mut self, path: &str, old_item: &'a ApiItemOwned, new_item: &'a ApiItemOwned) {
        // both ways: old client with a new server, and new client with an old server; a lowered max length
        // breaks what the old version writes, a raised one is compatible
        let mut bounds = Bounds {
            strict_writer: Some(self.old),
            skip_signatures: !self.signatures,
            own_types_by_name: self.across,
            definitions: self.definitions,
            resolver: self.resolver,
            ..Bounds::default()
        };
        let result = compare_items(
            (self.old, old_item, OLD),
            (self.new, new_item, NEW),
            &mut bounds,
        )
        .and_then(|_| {
            compare_items(
                (self.new, new_item, NEW),
                (self.old, old_item, OLD),
                &mut bounds,
            )
        });
        if !bounds.missing.is_empty() {
            self.missing.append(&mut bounds.missing);
            return;
        }
        if let Err(e) = result {
            let rule = match bounds.rule {
                Some(rule) => rule,
                None if bounds.lowered => Rule::MaxLen,
                None => Rule::Resource,
            };
            self.breaks_with_root(rule, format!("{path}: {e}"), bounds.root.clone());
        } else if let Some(change) = signature_change(&old_item.kind, &new_item.kind) {
            // EVO-22: the wire is fine, the Rust signatures are not
            self.breaks(Rule::Signature, format!("{path}: {}", change.message));
            if change.arguments_changed {
                self.wire_additions
                    .push(format!("{path}: arguments added or removed at the end"));
            }
        }
        self.bounds_raised(path, bounds.narrower);
        self.unwrapped(path, &bounds.unwrapped);
        self.observe_gained(path, new_item, &bounds.observe_gained);
        self.compare_error_lists(path, old_item, new_item);
        self.compare_optional(path, old_item, new_item);
        self.compare_meta(path, old_item.meta.as_ref(), new_item.meta.as_ref());
        self.compare_track(path, old_item, new_item);
    }

    /// `#[track]` (API-71) of a stream: what a recorder writes. Not on the wire, but the identity of the stream's
    /// tracks on a tape: another layout or flags word, or a dimension dropped, breaks [Rule::Track]; a dimension
    /// added is compatible, a writer of the old version simply never gives it. No `#[track]` is `points` without
    /// dimensions and flags.
    fn compare_track(&mut self, path: &str, old: &ApiItemOwned, new: &ApiItemOwned) {
        let points = TrackOwned {
            layout: TrackLayout::Points,
            dims: vec![],
            flags: false,
        };
        let track = |item: &ApiItemOwned| {
            item.meta
                .as_ref()
                .and_then(|m| m.track.clone())
                .unwrap_or_else(|| points.clone())
        };
        let (old, new) = (track(old), track(new));
        if old.layout != new.layout {
            self.breaks(
                Rule::Track,
                format!(
                    "{path}: #[track({})] became #[track({})] (recorders lay it out differently)",
                    old.layout, new.layout
                ),
            );
        }
        if old.flags != new.flags {
            let change = if new.flags { "added" } else { "removed" };
            self.breaks(
                Rule::Track,
                format!("{path}: #[track] flags {change} (its items' flags word on a tape)"),
            );
        }
        let dropped: Vec<&str> = old
            .dims
            .iter()
            .filter(|d| !new.dims.contains(d))
            .map(String::as_str)
            .collect();
        if !dropped.is_empty() {
            self.breaks(
                Rule::Track,
                format!(
                    "{path}: #[track] dims drops {} (a writer giving it is refused)",
                    dropped.join(", ")
                ),
            );
        }
        let added: Vec<&str> = new
            .dims
            .iter()
            .filter(|d| !old.dims.contains(d))
            .map(String::as_str)
            .collect();
        if !added.is_empty() {
            self.compatible
                .push(format!("{path}: #[track] dims adds {}", added.join(", ")));
        }
    }

    /// An `#[errors(..)]` list (API-32) of a method, stream function or property changing is compatible: nothing on the wire changes and the device
    /// never checks it. Reported, since a client of the old version warns about the variants the new one adds.
    fn compare_error_lists(&mut self, path: &str, old: &ApiItemOwned, new: &ApiItemOwned) {
        let (old_list, new_list) = (old.kind.error_list(), new.kind.error_list());
        if old_list == new_list {
            return;
        }
        let entries = |list: Option<&[ErrorVariantOwned]>| -> Vec<String> {
            list.unwrap_or_default()
                .iter()
                .flat_map(|v| v.entries())
                .collect()
        };
        let change = match (old_list, new_list) {
            (None, Some(list)) => format!("#[errors({})] added", fmt_error_list(list)),
            (Some(_), None) => "#[errors(..)] removed, any variant can be returned".to_string(),
            _ => {
                let (old_entries, new_entries) = (entries(old_list), entries(new_list));
                let added: Vec<_> = new_entries
                    .iter()
                    .filter(|e| !old_entries.contains(e))
                    .map(String::as_str)
                    .collect();
                let removed: Vec<_> = old_entries
                    .iter()
                    .filter(|e| !new_entries.contains(e))
                    .map(String::as_str)
                    .collect();
                let mut parts = vec![];
                if !added.is_empty() {
                    parts.push(format!(
                        "adds {} (clients of the old version warn about them)",
                        added.join(", ")
                    ));
                }
                if !removed.is_empty() {
                    parts.push(format!("drops {}", removed.join(", ")));
                }
                if parts.is_empty() {
                    parts.push("reordered".into());
                }
                format!("#[errors(..)] {}", parts.join(", "))
            }
        };
        self.compatible.push(format!("{path}: {change}"));
    }

    /// `#[claim]`, `#[shares]` and `#[label]` (SRV-34) are not on the wire and a server doesn't use them: a change is
    /// compatible, reported for what the hub, `ww` and GUIs see.
    fn compare_meta(&mut self, path: &str, old: Option<&MetaOwned>, new: Option<&MetaOwned>) {
        let none = MetaOwned::default();
        let (old, new) = (old.unwrap_or(&none), new.unwrap_or(&none));
        let claim = |mode: Option<ClaimMode>| match mode {
            Some(mode) => format!("#[claim({})]", mode.name()),
            None => "not claimable".to_string(),
        };
        if old.claim != new.claim {
            self.compatible.push(format!(
                "{path}: {} became {}",
                claim(old.claim),
                claim(new.claim)
            ));
        }
        if old.shares != new.shares {
            self.compatible.push(format!("{path}: #[shares] changed"));
        }
        if old.labels != new.labels {
            self.compatible.push(format!("{path}: #[label] changed"));
        }
        self.compare_lifecycle(path, old, new);
    }

    /// `#[optional]` / `#[optional(group)]` (API-16, API-54) is not on the wire, but a server leaves items out by name
    /// or group (`omit = [..]`): a change that makes such a server lack a handler is a break of its Rust code.
    fn compare_optional(&mut self, path: &str, old: &ApiItemOwned, new: &ApiItemOwned) {
        let group = |g: &Option<String>| match g {
            Some(g) => format!("#[optional({g})]"),
            None => "#[optional]".to_string(),
        };
        match (&old.optional, &new.optional) {
            (None, None) => {}
            (None, Some(o)) => self.compatible.push(format!(
                "{path}: made {} (a device may leave it out, a client gets Unimplemented)",
                group(&o.group)
            )),
            (Some(_), None) => self.breaks(Rule::Optional, format!(
                "{path}: no longer #[optional] (a server leaving it out with omit = [..] no longer compiles)"
            )),
            (Some(o), Some(n)) if o.group == n.group => {}
            (Some(o), Some(n)) if o.group.is_none() => self.compatible.push(format!(
                "{path}: #[optional] became {} (omit by its name still works)",
                group(&n.group)
            )),
            (Some(o), Some(n)) => self.breaks(Rule::Optional, format!(
                "{path}: {} became {} (a server leaving out its group with omit = [..] no longer leaves it out)",
                group(&o.group),
                group(&n.group)
            )),
        }
    }

    fn compare_types(&mut self) {
        let old_types = own_types(self.old);
        let new_types = own_types(self.new);
        let renamed = renamed_types(self.old, self.new);
        let mut removed = vec![];
        let mut variants_gone = vec![];
        for (name, old_ty) in &old_types {
            let new_ty = match new_types.get(name) {
                Some(new_ty) => new_ty,
                None => match renamed
                    .get(name)
                    .and_then(|new| Some((new, new_types.get(new)?)))
                {
                    // the same type under its new name (EVO-97): compared by its shape
                    Some((new_name, new_ty)) => {
                        self.breaks(
                            Rule::Renamed,
                            format!(
                                "type {name} renamed to {new_name} (#[moved_from], wire-compatible, but breaks \
                                 Rust code)"
                            ),
                        );
                        new_ty
                    }
                    None => {
                        removed.push((name, *old_ty));
                        continue;
                    }
                },
            };
            let missing = self.missing.len();
            let path = format!("type {name}");
            // an enum only sets hold evolves as a set (INT-27): its uses are checked so, and the type the same way
            let as_set = |ty: &TypeOwned| TypeOwned::EnumSet(Box::new(ty.clone()));
            let (finding, raised) = if ww_self::enum_set::is_set_only(self.old, old_ty)
                && ww_self::enum_set::is_set_only(self.new, new_ty)
            {
                self.check_both_ways(&path, &as_set(old_ty), &as_set(new_ty))
            } else {
                self.check_both_ways(&path, old_ty, new_ty)
            };
            if self.missing.len() > missing {
                continue;
            }
            self.bounds_raised(&path, raised);
            if finding.as_ref().is_none_or(|f| f.rule.keeps_wire())
                && let (TypeOwned::Enum(old), TypeOwned::Enum(new)) = (*old_ty, *new_ty)
            {
                let gone = variants_removed(old, new);
                variants_gone.extend(gone.map(|variant| (type_index(self.old, old_ty), variant)));
            }
            self.breaking.extend(finding);
            self.compare_idents(name, old_ty, new_ty);
        }
        self.types_removed(&removed, &variants_gone);
        for name in new_types.keys() {
            let renamed_to = |old: &String| !new_types.contains_key(old) && renamed[old] == *name;
            if !old_types.contains_key(name) && !renamed.keys().any(renamed_to) {
                self.adds(format!("type {name} added"));
            }
        }
    }

    /// `removed` are types only the old version has, `variants_gone` the variants it took out of enums a new reader
    /// still reads, by the index of the enum.
    fn types_removed(
        &mut self,
        removed: &[(&String, &TypeOwned)],
        variants_gone: &[(usize, &VariantOwned)],
    ) {
        let indices = removed.iter().map(|(_, ty)| type_index(self.old, ty));
        let indices = indices.collect();
        let mut with = std::collections::BTreeSet::new();
        for (name, types) in self.removed_with {
            let variant = removed_types::enum_of(self.old, name).and_then(|(_, variant)| variant);
            let is_gone = |gone: &VariantOwned| variant.is_some_and(|v| std::ptr::eq(v, gone));
            if variants_gone.iter().any(|(_, gone)| is_gone(gone)) {
                let gone = removed.iter().filter(|(name, _)| types.contains(name));
                with.extend(gone.map(|(_, ty)| type_index(self.old, ty)));
            }
        }
        let kept = removed_types::only_in_variants(self.old, &indices, variants_gone, &with);
        for (name, _) in removed.iter().filter(|(_, ty)| {
            let idx = type_index(self.old, ty);
            with.contains(&idx) && !kept.contains(&idx)
        }) {
            self.misdeclared.push(format!(
                "[package.metadata.wire_weaver.removed_with]: the type `{name}` was also used elsewhere, so removing \
                 it breaks the wire"
            ));
        }
        for (name, ty) in removed {
            match kept.contains(&type_index(self.old, ty)) {
                true => self.breaks(
                    Rule::TypeOfRemovedVariant,
                    format!(
                        "type {name} removed with the only variant that used it (breaks Rust code)"
                    ),
                ),
                false => self.breaks(Rule::Removed, format!("type {name} removed")),
            }
        }
    }

    /// A note for each entry of [Self::removed_with] whose variant neither version has.
    fn unused_removals(&self) -> Vec<String> {
        let has = |bundle, name: &String| {
            removed_types::enum_of(bundle, name).is_some_and(|(_, variant)| variant.is_some())
        };
        let unused = |name: &&String| !has(self.old, name) && !has(self.new, name);
        let note = |name: &String| {
            format!(
                "removed_with: `{name}` is gone in the older version already, so the entry in Cargo.toml has no use here. \
                 It can go once no saved snapshot has the variant"
            )
        };
        self.removed_with.keys().filter(unused).map(note).collect()
    }

    /// A type written by the old version and read by the new one, and the other way around: the break found, as a
    /// finding with its rule and root, `None` when both ways work or a definition is missing (then in
    /// [Self::missing]); and the max lengths the new version raised. Transparent wrappers are reported as compatible
    /// changes of `path`.
    fn check_both_ways(
        &mut self,
        path: &str,
        old_ty: &TypeOwned,
        new_ty: &TypeOwned,
    ) -> (Option<Finding>, Vec<String>) {
        let mut old_to_new = TypeCheck::new(self.old, self.new, OLD, NEW)
            .strict_bounds(true)
            .writer_older(true)
            .compare_signatures(self.signatures)
            .definitions(self.definitions)
            .resolver(self.resolver);
        let mut new_to_old = TypeCheck::new(self.new, self.old, NEW, OLD)
            .compare_signatures(self.signatures)
            .definitions(self.definitions)
            .resolver(self.resolver);
        let result = old_to_new
            .check(old_ty, new_ty)
            .and_then(|_| new_to_old.check(new_ty, old_ty));
        if !old_to_new.missing.is_empty() || !new_to_old.missing.is_empty() {
            self.missing.append(&mut old_to_new.missing);
            self.missing.append(&mut new_to_old.missing);
            return (None, vec![]);
        }
        old_to_new.unwrapped.append(&mut new_to_old.unwrapped);
        self.unwrapped(path, &old_to_new.unwrapped);
        let Err(e) = result else {
            return (None, new_to_old.narrower);
        };
        let rule = match old_to_new.rule.or(new_to_old.rule) {
            Some(rule) => rule,
            None if old_to_new.lowered => Rule::MaxLen,
            None => Rule::Type,
        };
        let root = old_to_new.root.clone().or_else(|| new_to_old.root.clone());
        (Some(Finding::with_root(rule, e, root)), new_to_old.narrower)
    }

    /// Max lengths the new version raised (or removed): compatible, everything the old version writes is still
    /// read, but values the new version writes beyond the old bound are rejected by the old version.
    fn bounds_raised(&mut self, path: &str, narrower: Vec<String>) {
        for msg in narrower {
            self.adds(format!("{path}: max length raised ({msg})"));
        }
    }

    /// Properties that gained `+observe` (EVO-118): `item` itself, or ones in the trait it implements. Compatible, a
    /// device of the old version refuses to observe them and does the rest.
    fn observe_gained(&mut self, path: &str, item: &ApiItemOwned, gained: &[String]) {
        for property in gained {
            let place = match &item.kind {
                ApiItemKindOwned::Property { .. } => path.to_string(),
                _ => format!("{path}::{property}"),
            };
            self.adds(format!(
                "{place}: +observe added (an older device refuses to observe it, reading it works)"
            ));
        }
    }

    /// A type became a transparent wrapper of it (DER-18, `u64` -> `ww_si::Fixed<..., u64, ...>`) or the other way
    /// around: compatible, the same bytes. Found in both directions, reported once, from the old version to the new.
    fn unwrapped(&mut self, path: &str, unwrapped: &[Unwrapped]) {
        for u in unwrapped {
            let msg = format!("{path}: {}", u.describe(OLD));
            if !self.compatible.contains(&msg) {
                self.compatible.push(msg);
            }
        }
    }

    /// Wire compatibility doesn't depend on field and variant names, but Rust code does.
    fn compare_idents(&mut self, name: &str, old: &TypeOwned, new: &TypeOwned) {
        match (old, new) {
            (TypeOwned::Struct(old), TypeOwned::Struct(new)) => {
                let unsized_ = matches!(new.size, ElementSize::Unsized);
                self.compare_fields(name, unsized_, &old.fields, &new.fields);
            }
            (TypeOwned::Enum(old), TypeOwned::Enum(new)) => {
                let unsized_ = matches!(new.size, ElementSize::Unsized);
                // not recorded in a model from before EVO-10
                if let (Some(old_fv), Some(new_fv)) = (&old.future_version, &new.future_version)
                    && old_fv != new_fv
                {
                    let describe = |fv: &FutureVersionOwned| match fv {
                        FutureVersionOwned::Off => "none".to_string(),
                        FutureVersionOwned::Variant { ident, bits } => {
                            format!("{ident}(u{})", bits.unwrap_or(32))
                        }
                    };
                    self.breaks(
                        Rule::CatchAll,
                        format!(
                            "{name}: catch-all for newer variants changed from {} to {} (wire-compatible, but \
                             breaks Rust code)",
                            describe(old_fv),
                            describe(new_fv)
                        ),
                    );
                }
                for new_variant in &new.variants {
                    let path = format!("{name}::{}", new_variant.ident);
                    match old
                        .variants
                        .iter()
                        .find(|v| v.discriminant == new_variant.discriminant)
                    {
                        Some(old_variant) => {
                            if old_variant.ident != new_variant.ident {
                                self.breaks(Rule::Renamed, format!(
                                    "{name}::{} renamed to {} (wire-compatible, but breaks Rust code)",
                                    old_variant.ident, new_variant.ident
                                ));
                            }
                            self.compare_fields(
                                &path,
                                unsized_,
                                &old_variant.fields,
                                &new_variant.fields,
                            );
                        }
                        None => {
                            self.adds(format!("{path} added"));
                            self.check_since(&path, new_variant.since)
                        }
                    }
                }
                // the wire side is the type check's: with a catch-all, a reader of the new version takes an old
                // writer's value as it, without one the type check finds a break of its own
                for old_variant in variants_removed(old, new) {
                    self.breaks(
                        Rule::VariantRemoved,
                        format!("{name}::{} removed (breaks Rust code)", old_variant.ident),
                    );
                }
            }
            _ => {}
        }
    }

    /// Fields can be added in between old ones, into unused padding bits, and at the end for `Unsized` types
    /// (checked for the wire by [TypeCheck]).
    fn compare_fields(&mut self, name: &str, unsized_: bool, old: &FieldsOwned, new: &FieldsOwned) {
        let kind = |fields: &FieldsOwned| match fields {
            FieldsOwned::Named(_) => "named fields",
            FieldsOwned::Unnamed(_) => "unnamed fields",
            FieldsOwned::Unit => "no fields",
        };
        // Unit -> Named is fine as long as all the new fields have defaults, which is checked for the wire
        let (old_kind, new_kind) = (kind(old), kind(new));
        if old_kind != new_kind && !matches!(old, FieldsOwned::Unit) {
            self.breaks(
                Rule::FieldKind,
                format!("{name}: {old_kind} changed to {new_kind} (breaks Rust code)"),
            );
            return;
        }
        let (old, new) = (fields(old), fields(new));
        if old.len() < new.len()
            && let Some(last_old) = layout::last_old_field(old, new)
            && (!unsized_ || last_old + 1 != old.len())
        {
            for (i, new_field) in new.iter().enumerate() {
                if !old.iter().any(|f| f.ident == new_field.ident) {
                    let path = format!("{name}: field {}", field_name(i, new_field));
                    if i < last_old {
                        self.adds(format!("{path} added into unused padding bits"));
                    } else {
                        self.adds(format!("{path} added"));
                    }
                    self.check_since(&path, new_field.since);
                }
            }
            return;
        }
        for (i, (old_field, new_field)) in old.iter().zip(new).enumerate() {
            if old_field.ident != new_field.ident {
                self.breaks(
                    Rule::Renamed,
                    format!(
                        "{name}: field {} renamed to {} (wire-compatible, but breaks Rust code)",
                        field_name(i, old_field),
                        field_name(i, new_field)
                    ),
                );
            }
        }
        for (i, new_field) in new.iter().enumerate().skip(old.len()) {
            let path = format!("{name}: field {}", field_name(i, new_field));
            self.adds(format!("{path} added"));
            self.check_since(&path, new_field.since);
        }
    }

    /// The crate's wire version (EVO-24, EVO-26), when either side has one, listed. Whether it is bumped enough, or
    /// goes back, is [Report::check_wire]'s.
    fn compare_wire(&mut self) {
        match (self.old_wire, self.new_wire) {
            (Some(old), Some(new)) if old != new => {
                self.compatible.push(format!("wire version {old} -> {new}"))
            }
            (None, Some(new)) => self.compatible.push(format!("wire version {new} declared")),
            _ => {}
        }
    }

    /// The root's common-error detail type (API-80): declaring one is compatible (older clients show the details'
    /// bytes), a changed one is read both ways like any type, removing it breaks handlers and clients, not the wire.
    fn compare_detail(&mut self) {
        let path = "common-error detail type";
        match (&self.old.detail, &self.new.detail) {
            (None, None) => {}
            (None, Some(new)) => {
                let name = type_name(self.new, new);
                self.compatible.push(format!("{path} {name} declared"));
            }
            (Some(old), None) => {
                let name = type_name(self.old, old);
                self.breaks(Rule::Detail, format!("{path} {name} removed"));
            }
            (Some(old), Some(new)) => {
                let (finding, narrower) = self.check_both_ways(path, old, new);
                if let Some(mut finding) = finding {
                    finding.message = format!("{path}: {}", finding.message);
                    self.breaking.push(finding);
                }
                self.bounds_raised(path, narrower);
            }
        }
    }

    /// The device's short product name (API-81), listed when it changes: no wire break, though apps that name devices
    /// from it (`pw0`) name them differently.
    fn compare_short_name(&mut self) {
        let path = "short name";
        match (&self.old.short_name, &self.new.short_name) {
            (None, Some(new)) => self.compatible.push(format!("{path} `{new}` declared")),
            (Some(old), None) => self.compatible.push(format!("{path} `{old}` removed")),
            (Some(old), Some(new)) if old != new => {
                self.compatible.push(format!("{path} `{old}` -> `{new}`"))
            }
            _ => {}
        }
    }

    /// The bus API of a `#[chorus_bus]` root (CBUS-1): its groups and sync points are numbered by position on the
    /// wire, so new ones are appended. A changed role, count, members or staged list makes nodes of the two versions
    /// take one message differently; a rename only breaks Rust code.
    fn compare_bus(&mut self) {
        let (old, new) = match (&self.old.bus, &self.new.bus) {
            (None, None) => return,
            (None, Some(_)) => {
                self.compatible.push("bus API declared".to_string());
                return;
            }
            (Some(_), None) => {
                self.breaks(Rule::Bus, "bus API removed".to_string());
                return;
            }
            (Some(old), Some(new)) => (old, new),
        };
        for (i, old_group) in old.groups.iter().enumerate() {
            let path = format!("bus group `{}`", old_group.ident);
            let Some(new_group) = new.groups.get(i) else {
                self.breaks(Rule::Bus, format!("{path} removed"));
                continue;
            };
            if old_group.ident != new_group.ident {
                self.breaks(
                    Rule::Renamed,
                    format!("{path} renamed to `{}`", new_group.ident),
                );
            }
            for (what, old_value, new_value) in [
                ("role (item id)", old_group.role, new_group.role),
                ("count", old_group.count, new_group.count),
                ("members", old_group.members, new_group.members),
            ] {
                if old_value != new_value {
                    self.breaks(
                        Rule::Bus,
                        format!("{path}: {what} {} -> {}", old_value.0, new_value.0),
                    );
                }
            }
        }
        for added in new.groups.iter().skip(old.groups.len()) {
            self.compatible
                .push(format!("bus group `{}` added", added.ident));
        }
        for (i, old_point) in old.sync_points.iter().enumerate() {
            let path = format!("sync point `{}`", old_point.ident);
            let Some(new_point) = new.sync_points.get(i) else {
                self.breaks(Rule::Bus, format!("{path} removed"));
                continue;
            };
            if old_point.ident != new_point.ident {
                self.breaks(
                    Rule::Renamed,
                    format!("{path} renamed to `{}`", new_point.ident),
                );
            }
            if old_point.staged != new_point.staged {
                self.breaks(Rule::Bus, format!("{path}: staged items changed"));
            }
        }
        for added in new.sync_points.iter().skip(old.sync_points.len()) {
            self.compatible
                .push(format!("sync point `{}` added", added.ident));
        }
        self.compare_liveliness(old, new);
        self.compare_schedule(old, new);
    }

    /// The schedule of a bus (CBUS-23): each node computes the slots from its own version, so with any difference two
    /// nodes send at the same time. Adding or removing it breaks too: nodes without it send in the others' slots.
    fn compare_schedule(&mut self, old: &BusApiOwned, new: &BusApiOwned) {
        let (old, new) = match (&old.schedule, &new.schedule) {
            (None, None) => return,
            (None, Some(new)) => {
                return self.breaks(Rule::Bus, format!("bus schedule `{}` added", new.ident));
            }
            (Some(old), None) => {
                return self.breaks(Rule::Bus, format!("bus schedule `{}` removed", old.ident));
            }
            (Some(old), Some(new)) => (old, new),
        };
        let path = format!("bus schedule `{}`", old.ident);
        if old.ident != new.ident {
            self.breaks(Rule::Renamed, format!("{path} renamed to `{}`", new.ident));
        }
        if old.every != new.every {
            self.breaks(
                Rule::Bus,
                format!("{path}: every {} -> {}", old.every, new.every),
            );
        }
        if (old.nominal, old.data) != (new.nominal, new.data) {
            self.breaks(Rule::Bus, format!("{path}: bit rates changed"));
        }
        if old.items != new.items {
            self.breaks(Rule::Bus, format!("{path}: items changed"));
        }
    }

    /// The periods the roles of a bus publish within (CBUS-10), by role. No message changes with them, but a node keeps
    /// what its own version declares: a host flags a node of the old version when the period is new or shorter.
    fn compare_liveliness(&mut self, old: &BusApiOwned, new: &BusApiOwned) {
        for new_entry in new.liveliness() {
            let role = new_entry.role.0;
            let old_entry = old.liveliness().iter().find(|e| e.role.0 == role);
            let path = format!("liveliness of role (item id) {role}");
            match old_entry {
                None => self
                    .compatible
                    .push(format!("{path} declared: within {}", new_entry.within)),
                Some(old_entry) if old_entry.within != new_entry.within => {
                    self.compatible.push(format!(
                        "{path}: within {} -> {}",
                        old_entry.within, new_entry.within
                    ))
                }
                Some(_) => {}
            }
        }
        for old_entry in old.liveliness() {
            let role = old_entry.role.0;
            if !new.liveliness().iter().any(|e| e.role.0 == role) {
                self.compatible
                    .push(format!("liveliness of role (item id) {role} removed"));
            }
        }
    }

    /// Dependency crates (by crate id) whose wire version moved (EVO-26, EVO-27): to another line, a new wire line of
    /// this crate too, even where no trait or type compared found the break; to a newer revision of the same line, a
    /// new revision, as what this crate's devices carry grew. A dependency that declares none on either side is
    /// compared by its crate version, in the traits and types using it.
    fn compare_dependency_wires(&mut self) {
        for (new_idx, new_crate) in self.new.ext_crates.iter().enumerate().skip(1) {
            let Some(old_idx) = self
                .old
                .ext_crates
                .iter()
                .skip(1)
                .position(|c| c.crate_id == new_crate.crate_id)
            else {
                continue;
            };
            let (Some(old), Some(new)) = (
                self.old.crate_wire(old_idx as u32 + 1),
                self.new.crate_wire(new_idx as u32),
            ) else {
                continue;
            };
            let crate_id = &new_crate.crate_id;
            let line = |message: String| DependencyLine {
                crate_id: crate_id.clone(),
                message,
            };
            match WireBump::between(old, new) {
                WireBump::Line => self.wire_lines.push(line(format!(
                    "{crate_id} on a new wire line, {old} -> {new}"
                ))),
                WireBump::Revision => self.adds(format!("{crate_id} wire {old} -> {new}")),
                WireBump::None if !old.same_line(&new) => self.wire_lines.push(line(format!(
                    "{crate_id} on an older wire line, {old} -> {new}"
                ))),
                WireBump::None => {}
            }
        }
    }

    /// Additions are expected to be marked with `#[since]` naming the wire revision they first appeared in (EVO-24):
    /// the new wire version, which must then be newer than the old one. One newer than the new wire version is
    /// reported by [Self::since_not_newer], for every item. Without a wire version on the new side (a crate that
    /// declares none), only a missing `#[since]` is reported.
    fn check_since(&mut self, path: &str, since: Option<WireVersion>) {
        let expected = match (self.old_wire, self.new_wire) {
            (Some(old), Some(new)) if new <= old => Some((old.next_revision(), " and a wire bump")),
            (_, Some(new)) => Some((new, "")),
            (_, None) => None,
        };
        match (since, expected) {
            (None, Some((expected, bump))) => self
                .warnings
                .push(format!("{path} is added without #[since = \"{expected}\"]{bump}")),
            (None, None) => self.warnings.push(format!("{path} is added without #[since]")),
            (Some(since), Some((expected, bump)))
                if self.old_wire.is_some_and(|old| since <= old) =>
            {
                self.warnings.push(format!(
                    "{path} is added with #[since = \"{since}\"], expected #[since = \"{expected}\"]{bump}"
                ))
            }
            (Some(_), _) => {}
        }
    }

    /// A `#[since]` newer than the API's wire version, on any of its resources, fields or variants, added or not: a
    /// host built with it refuses that item on every device of this version, so [Report::check_wire] fails on each
    /// one returned. Markers are never rewritten on a new wire line, an older one counts as present
    /// (`wire_weaver_client`'s `has_since`).
    fn since_not_newer(&mut self) -> Vec<String> {
        let mut marked: Vec<(String, Option<WireVersion>)> = vec![];
        for (name, level) in own_traits(self.new) {
            for item in &level.items {
                marked.push((format!("{name}::{}", item.ident), item.since));
            }
        }
        let with_fields = |marked: &mut Vec<_>, prefix: &str, f: &FieldsOwned| {
            for (i, field) in fields(f).iter().enumerate() {
                marked.push((
                    format!("{prefix}: field {}", field_name(i, field)),
                    field.since,
                ));
            }
        };
        for (name, ty) in own_types(self.new) {
            match ty {
                TypeOwned::Struct(s) => with_fields(&mut marked, &name, &s.fields),
                TypeOwned::Enum(e) => {
                    for variant in &e.variants {
                        let path = format!("{name}::{}", variant.ident);
                        marked.push((path.clone(), variant.since));
                        with_fields(&mut marked, &path, &variant.fields);
                    }
                }
                _ => {}
            }
        }
        let Some(new) = self.new_wire else {
            return vec![];
        };
        marked
            .into_iter()
            .filter_map(|(path, since)| {
                let since = since.filter(|since| *since > new)?;
                Some(format!(
                    "{path} has #[since = \"{since}\"], newer than the API's wire version {new}"
                ))
            })
            .collect()
    }
}

/// In-line traits defined in the crate itself, by name.
fn own_traits(bundle: &ApiBundleOwned) -> BTreeMap<&str, &ApiLevelOwned> {
    bundle
        .traits
        .iter()
        .filter_map(|location| match location {
            ApiLevelLocationOwned::InLine { level, crate_idx } if crate_idx.0 == 0 => {
                Some((level.trait_name.as_str(), level))
            }
            _ => None,
        })
        .collect()
}

/// In-line structs and enums defined in the crate itself, by name, or by their path in the crate where two share a
/// name (`geometry::Point` and `other::Point`, API-46): two types of one name are two definitions, never one.
fn own_types(bundle: &ApiBundleOwned) -> BTreeMap<String, &TypeOwned> {
    own_type_paths(bundle)
        .into_iter()
        .map(|(key, (_, ty))| (key, ty))
        .collect()
}

/// The index of `def`, one of `bundle`'s own definitions.
fn type_index(bundle: &ApiBundleOwned, def: &TypeOwned) -> usize {
    let is_def = |location: &TypeLocationOwned| matches!(location, TypeLocationOwned::InLine { ty, .. } if std::ptr::eq(ty, def));
    let found = bundle.types.iter().position(is_def);
    found.expect("own types are borrowed from the bundle")
}

/// The variants of `old` whose discriminant `new` doesn't have.
fn variants_removed<'a>(
    old: &'a ww_self::ItemEnumOwned,
    new: &'a ww_self::ItemEnumOwned,
) -> impl Iterator<Item = &'a VariantOwned> {
    old.variants.iter().filter(|v| {
        !new.variants
            .iter()
            .any(|n| n.discriminant == v.discriminant)
    })
}

/// The own types of `old` that `new` has under another name, by their [own_types] names: a struct or enum of `new`
/// whose `#[moved_from(crate::Old)]` (EVO-97, [ApiBundleOwned::moved_types]) names one of `old`'s by its path in the
/// crate.
fn renamed_types(old: &ApiBundleOwned, new: &ApiBundleOwned) -> BTreeMap<String, String> {
    let (Some(moved), Some(own_crate)) = (&new.moved_types, new.ext_crates.first()) else {
        return BTreeMap::new();
    };
    let old_paths = own_type_paths(old);
    let new_paths = own_type_paths(new);
    let mut renamed = BTreeMap::new();
    for moved in moved.iter().filter(|m| {
        moved::rust_crate(&m.crate_version.crate_id) == moved::rust_crate(&own_crate.crate_id)
    }) {
        let Some(new_key) = new_paths
            .iter()
            .find_map(|(key, (path, _))| (*path == moved.name).then_some(key))
        else {
            continue;
        };
        for from in moved
            .from
            .iter()
            .filter(|f| moved::rust_crate(&f.crate_id) == moved::rust_crate(&own_crate.crate_id))
        {
            if let Some(old_key) = old_paths
                .iter()
                .find_map(|(key, (path, _))| (*path == from.name).then_some(key))
            {
                renamed.insert(old_key.clone(), new_key.clone());
            }
        }
    }
    renamed
}

/// [own_types], each with its path in the crate (`common::Sample`, [ww_self::qualified_name]) also where its name
/// alone is unique.
fn own_type_paths(bundle: &ApiBundleOwned) -> BTreeMap<String, (String, &TypeOwned)> {
    let defs: Vec<(&str, String, &TypeOwned)> = bundle
        .types
        .iter()
        .filter_map(|location| match location {
            TypeLocationOwned::InLine { ty, crate_idx } if crate_idx.0 == 0 => match ty {
                TypeOwned::Struct(s) => Some((s.ident.as_str(), s.qualified_name(), ty)),
                TypeOwned::Enum(e) => Some((e.ident.as_str(), e.qualified_name(), ty)),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let mut by_ident: BTreeMap<&str, usize> = BTreeMap::new();
    for (ident, _, _) in &defs {
        *by_ident.entry(ident).or_default() += 1;
    }
    defs.into_iter()
        .map(|(ident, path, ty)| {
            let key = if by_ident[ident] > 1 {
                path.clone()
            } else {
                ident.to_string()
            };
            (key, (path, ty))
        })
        .collect()
}

/// The bytes of `bundle`'s definitions, renumbered in [canonical order](ww_self::order::canonical_order): two
/// bundles with the same definitions are equal wherever the source declared them (types moved into a `pub mod`,
/// EVO-75), so only a changed definition makes them differ.
fn bytes(bundle: &ApiBundleOwned, with_docs: bool) -> Result<Vec<u8>, String> {
    let mut bundle = bundle.clone();
    ww_self::order::canonical_order(&mut bundle);
    if !with_docs {
        ww_self::signature::drop_docs(&mut bundle);
    }
    bundle.to_ww_bytes_owned().map_err(|e| format!("{e:?}"))
}

/// [Report::notes]: the dependencies' traits and types both sides refer to by the same shape whose docs differ. One
/// whose shape differs too is no docs note: its definitions are compared by the evolution rules.
fn docs_notes(
    old: &std::collections::HashMap<compat::Referenced, ww_self::signature::Signatures>,
    new: &std::collections::HashMap<compat::Referenced, ww_self::signature::Signatures>,
) -> Vec<String> {
    let mut notes: Vec<String> = old
        .iter()
        .filter(|(key, old)| {
            new.get(*key)
                .is_some_and(|new| new.shape == old.shape && new.with_docs != old.with_docs)
        })
        .map(|((kind, version, name), _)| {
            format!(
                "{} {}::{name} {}: doc comments changed since the old version was saved, the definition is the same",
                kind.name(),
                version.crate_id,
                display(&version.version)
            )
        })
        .collect();
    notes.sort();
    notes
}

/// Removes all doc comments from a bundle.
pub struct DropDocs;

impl VisitMut for DropDocs {
    fn visit_docs(&mut self, docs: &mut Vec<String>) {
        docs.clear();
    }
}

fn triplet(v: &VersionOwned) -> (u32, u32, u32) {
    (v.major.0, v.minor.0, v.patch.0)
}

fn display(v: &VersionOwned) -> String {
    format!("{}.{}.{}", v.major.0, v.minor.0, v.patch.0)
}

/// Position bumped between two versions.
fn bump(old: &VersionOwned, new: &VersionOwned) -> Bump {
    // (breaking position, compatible position)
    let positions = |v: &VersionOwned| match triplet(v) {
        (0, minor, patch) => ((0, minor), patch),
        (major, minor, _) => ((major, 0), minor),
    };
    let ((old_breaking, old_compatible), (new_breaking, new_compatible)) =
        (positions(old), positions(new));
    match new_breaking.cmp(&old_breaking) {
        Ordering::Greater => Bump::Breaking,
        Ordering::Equal if new_compatible > old_compatible => Bump::Compatible,
        _ => Bump::None,
    }
}

/// Smallest version with the required position bumped.
fn suggest(old: &VersionOwned, required: Bump) -> VersionOwned {
    let (major, minor, patch) = triplet(old);
    match (required, major) {
        (Bump::None, _) => VersionOwned::new(major, minor, patch),
        (Bump::Compatible, 0) => VersionOwned::new(0, minor, patch + 1),
        (Bump::Compatible, _) => VersionOwned::new(major, minor + 1, 0),
        (Bump::Breaking, 0) => VersionOwned::new(0, minor + 1, 0),
        (Bump::Breaking, _) => VersionOwned::new(major + 1, 0, 0),
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    mod args;
    mod both_bumps;
    mod bus;
    mod by_meaning;
    mod detail;
    mod foreign_wrapper;
    mod in_place;
    mod keyed;
    mod lifecycle;
    mod mount;
    mod moved_from;
    mod moved_type;
    mod observe_gained;
    mod older_format;
    mod removed_types;
    mod root_cause;
    mod settings;
    mod short_name;
    mod staged;
    mod superseded;
    mod trait_identity;
    mod transparent;
    mod verbatim;
    mod wire_lines;
    mod ww_si_fixed;

    /// [compare], through [crate::compat::tests::workspace_resolver] instead of [Resolver::global]: a test's own
    /// scratch crates are never in any `Cargo.lock`, so the host's unlocked `CARGO_HOME` scan found nothing for
    /// them and paid for it every time regardless (TEST-27). Shadows the crate-level `compare` for every test
    /// module below (they reach it through `use super::*;`), while the real API still leans on `Resolver::global`.
    fn compare(old: &ApiBundleOwned, new: &ApiBundleOwned) -> Result<Report, String> {
        compare_moved(old, new, &[])
    }

    /// [compare_moved], through [resolver].
    fn compare_moved(
        old: &ApiBundleOwned,
        new: &ApiBundleOwned,
        moves: &[Move],
    ) -> Result<Report, String> {
        compare_with(resolver(), old, new, true, Declared::moves(moves), &[])
    }

    /// Built once per process and shared by every test: the scan it skips ([CargoScan::unlocked] off) is what makes
    /// the difference, not the resolver's own (cheap) construction.
    fn resolver() -> &'static Resolver {
        static RESOLVER: std::sync::LazyLock<Resolver> =
            std::sync::LazyLock::new(crate::compat::tests::workspace_resolver);
        &RESOLVER
    }

    /// A crate of the ww_base repository, from the checkout `Cargo.lock` pins.
    fn base_dir(name: &str) -> PathBuf {
        let mut sources = ww_snapshots::cargo::CargoSources::default();
        sources.entry_dir = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        sources.locked_package_dir(name).unwrap()
    }

    /// Load a crate bundle from source, as `ww api save` would, by writing a throwaway crate.
    fn load(version: &str, lib_rs: &str) -> ApiBundleOwned {
        load_with(version, lib_rs, "")
    }

    /// [load] with `dependencies`, lines of the `[dependencies]` section.
    /// The API crate of `lib_rs` with `dependencies`, loaded from source once per test: a load parses its
    /// dependencies' source too (~0.3 s with `ww_si`), and tests compare the same version in both directions.
    fn load_with(version: &str, lib_rs: &str, dependencies: &str) -> ApiBundleOwned {
        thread_local! {
            static LOADED: std::cell::RefCell<std::collections::HashMap<(String, String, String), ApiBundleOwned>> =
                Default::default();
        }
        let key = (
            version.to_string(),
            lib_rs.to_string(),
            dependencies.to_string(),
        );
        if let Some(bundle) = LOADED.with(|l| l.borrow().get(&key).cloned()) {
            return bundle;
        }
        let bundle = load_uncached(version, lib_rs, dependencies);
        LOADED.with(|l| l.borrow_mut().insert(key, bundle.clone()));
        bundle
    }

    fn load_uncached(version: &str, lib_rs: &str, dependencies: &str) -> ApiBundleOwned {
        load_with_notes(version, lib_rs, dependencies).0
    }

    /// [load_with], not cached, with what the load noted besides the bundle (the other crates' definitions).
    fn load_with_notes(
        version: &str,
        lib_rs: &str,
        dependencies: &str,
    ) -> (ApiBundleOwned, wire_weaver_core::SourceNotes) {
        try_load_with_notes(version, lib_rs, dependencies).unwrap()
    }

    /// [load_with_notes], with the error of a source the walker refuses, all its context in one line.
    fn try_load_with_notes(
        version: &str,
        lib_rs: &str,
        dependencies: &str,
    ) -> Result<(ApiBundleOwned, wire_weaver_core::SourceNotes), String> {
        // under the workspace, so the walker finds its Cargo.lock and [patch]es for git dependencies (exact_units)
        let dir: PathBuf = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/ww_evolution_tests")
            .join(format!(
                "{version}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"test_api\"\nversion = \"{version}\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\n{dependencies}"
            ),
        )
        .unwrap();
        let lib_rs = format!("use ww_api::prelude::*;\n\n{lib_rs}");
        std::fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
        let loaded = wire_weaver_core::load_crate_with_notes(&dir).map_err(|e| format!("{e:#}"));
        std::fs::remove_dir_all(&dir).unwrap();
        loaded
    }

    /// Another crate, `name` 0.1.0 with `lib_rs`, written under the workspace (a directory per content, kept for the
    /// API crates that depend on it): the `[dependencies]` line naming it, and its snapshot as `ww api save` saves it.
    fn dep_crate(name: &str, lib_rs: &str) -> (String, ApiBundleOwned) {
        let (line, snapshot, _) = dep_crate_with(name, lib_rs, "");
        (line, snapshot)
    }

    /// [dep_crate] with `dependencies`, lines of its `[dependencies]` section, and what its load noted besides the
    /// snapshot (the other crates' definitions).
    fn dep_crate_with(
        name: &str,
        lib_rs: &str,
        dependencies: &str,
    ) -> (String, ApiBundleOwned, wire_weaver_core::SourceNotes) {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (lib_rs, dependencies).hash(&mut hasher);
        let dir: PathBuf = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/ww_evolution_tests")
            .join(format!(
                "{name}-{}-{:?}-{:x}",
                std::process::id(),
                std::thread::current().id(),
                hasher.finish()
            ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\n{dependencies}"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("src/lib.rs"), lib_rs).unwrap();
        let (snapshot, notes) = wire_weaver_core::load_crate_with_notes(&dir).unwrap();
        (format!("{name} = {{ path = {dir:?} }}\n"), snapshot, notes)
    }

    /// `src` with its API root at wire version `wire` instead of `w1.0`.
    fn wire(src: &str, wire: &str) -> String {
        src.replace("wire = \"w1.0\"", &format!("wire = \"{wire}\""))
    }

    fn report(old: &str, new: &str) -> Report {
        compare(&load("0.1.0", old), &load("0.1.0", new)).unwrap()
    }

    /// A removed variant breaks Rust code using it (EVO-28, found by the dual-driver bench); with a catch-all the
    /// wire keeps, a new reader takes an old writer's value as it. Without one, the type check finds the wire break.
    #[test]
    fn removed_variant_breaks_rust_code() {
        let v1 = r#"
            #[ww_api_root(wire = "w1.0")]
            #[effect(edit)]
            pub trait Api { property!(rw mode: Mode); }
            #[derive_shrink_wrap(ww_repr = u4)]
            pub enum Mode { Idle, Continuous, Triggered }
        "#;
        let v2 = v1.replace(", Triggered", "");
        let report = self::report(v1, &v2);
        assert_breaking(&report, "Mode::Triggered removed (breaks Rust code)");
        assert_eq!(report.wire_bump, WireBump::None, "{report:?}");

        let sized = v1.replace("ww_repr = u4", "sized, ww_repr = u4");
        let report = self::report(&sized, &sized.replace(", Triggered", ""));
        assert_breaking(&report, "Mode::Triggered removed (breaks Rust code)");
        assert_eq!(report.wire_bump, WireBump::Line, "{report:?}");
    }

    /// A `char` is a type of its own: a change to or from any other type breaks, the `UNib32` of the same bytes
    /// included, as a method argument, a property and a struct field.
    #[test]
    fn char_is_incompatible_with_every_other_type() {
        let api = |ty: &str| {
            format!(
                r#"
                #[ww_api_root(wire = "w1.0")]
                #[effect(edit)]
                pub trait Api {{
                    fn set(c: {ty});
                    property!(rw letter: {ty});
                    property!(rw sample: Sample);
                }}
                #[derive_shrink_wrap]
                pub struct Sample {{
                    pub c: {ty},
                }}
            "#
            )
        };
        let char_api = api("char");
        assert_eq!(report(&char_api, &char_api).change, Change::None);
        for other in ["UNib32", "u32", "u8", "bool"] {
            let other_api = api(other);
            for (old, new) in [(&char_api, &other_api), (&other_api, &char_api)] {
                let report = report(old, new);
                assert_breaking(&report, "char");
                for path in ["argument `c`", "letter", "Sample"] {
                    assert!(
                        report.breaking.iter().any(|r| r.contains(path)),
                        "{other}: no finding for {path} in {:?}",
                        report.breaking
                    );
                }
            }
        }
    }

    #[test]
    fn enum_set_takes_variants_added_at_the_end() {
        let api = |variants: &str| {
            format!(
                r#"
                use enumset::EnumSet;
                #[ww_api_root(wire = "w1.0")]
                #[effect(edit)]
                pub trait Api {{
                    fn set(modes: EnumSet<Mode>);
                    property!(rw enabled: EnumSet<Mode>);
                    property!(rw sample: Sample);
                }}
                #[derive_shrink_wrap]
                pub struct Sample {{
                    pub modes: EnumSet<Mode>,
                }}
                #[derive(EnumSetType)]
                pub enum Mode {{ {variants} }}
            "#
            )
        };
        let old = api("A, B, C");
        assert_eq!(report(&old, &old).change, Change::None);
        let added = report(&old, &api("A, B, C, D"));
        assert_ne!(added.change, Change::Breaking, "{added:?}");
        for (new, reason) in [
            ("A, B", "variant C removed"),
            ("A, C", "bit 1 is B"),
            ("A, C, B", "bit 1 is B"),
            ("A, X, C", "bit 1 is B"),
            ("A, B, C = 4, D = 3", "variant C removed"),
        ] {
            let report = report(&old, &api(new));
            assert_breaking(&report, reason);
            // the argument and the property break with the type, found once (its root)
            for path in ["EnumSet<Mode>", "Sample"] {
                assert!(
                    report.breaking.iter().any(|r| r.contains(path)),
                    "{new}: no finding for {path} in {:?}",
                    report.breaking
                );
            }
        }
        // a variant between the old ones, in a gap of their discriminants
        let gap = api("A, B, D = 3");
        assert_breaking(
            &report(&gap, &api("A, B, C, D = 3")),
            "is not after the variants",
        );
        // a set is no enum, and no number of the same bytes
        assert_breaking(&report(&old, &api_with("Mode")), "EnumSet<");
        assert_breaking(&report(&old, &api_with("UNib32")), "EnumSet<");
    }

    /// [enum_set_takes_variants_added_at_the_end]'s API with `ty` in place of the set.
    fn api_with(ty: &str) -> String {
        format!(
            r#"
            #[ww_api_root(wire = "w1.0")]
            #[effect(edit)]
            pub trait Api {{
                fn set(modes: {ty});
                property!(rw enabled: {ty});
                property!(rw sample: Sample);
            }}
            #[derive_shrink_wrap]
            pub struct Sample {{
                pub modes: {ty},
            }}
            #[derive_shrink_wrap(ww_repr = u4, final_structure)]
            pub enum Mode {{ A, B, C }}
        "#
        )
    }

    fn assert_breaking(report: &Report, reason_contains: &str) {
        assert_eq!(report.change, Change::Breaking, "{report:?}");
        assert!(
            report.breaking.iter().any(|r| r.contains(reason_contains)),
            "{:?} does not contain '{reason_contains}'",
            report.breaking
        );
    }

    /// API-20: an id is part of what a trait is to hosts and devices, it may be assigned but never changed or removed.
    #[test]
    fn ww_global_id_change_is_breaking() {
        let with_id = |id: Option<u32>| {
            let mut bundle = load("0.1.0", API);
            for location in &mut bundle.traits {
                if let ApiLevelLocationOwned::InLine { level, .. } = location {
                    level.compact_id = id.map(shrink_wrap::UNib32);
                }
            }
            bundle
        };
        let check = |old, new| compare(&with_id(old), &with_id(new)).unwrap();
        assert_breaking(
            &check(Some(70), Some(71)),
            "ww_global id changed from 70 to 71",
        );
        assert_breaking(&check(Some(70), None), "ww_global id 70 gone");
        let assigned = check(None, Some(70));
        assert_eq!(assigned.change, Change::Compatible, "{assigned:?}");
        assert!(
            assigned
                .compatible
                .iter()
                .any(|c| c.contains("ww_global id 70 assigned"))
        );
        assert_eq!(check(Some(70), Some(70)).change, Change::None);
        let differences = diff::diff(&with_id(Some(70)), &with_id(Some(71))).unwrap();
        assert!(
            differences.iter().any(|d| matches!(
                d,
                diff::Difference::Changed {
                    what: "ww_global id",
                    ..
                }
            )),
            "{differences:?}"
        );
    }

    const API: &str = r#"
        #[ww_api_root(wire = "w1.0")]
        #[effect(edit)]
        pub trait Api {
            /// Turn on
            fn led_on();
            fn set(c: Coord);
        }

        #[derive_shrink_wrap]
        pub struct Coord {
            pub x: u8,
            pub y: u8,
        }

        #[derive_shrink_wrap(ww_repr = u4)]
        pub enum Mode {
            A,
            B(u8),
        }
    "#;

    #[test]
    fn no_changes() {
        let report = report(API, API);
        assert_eq!(report.change, Change::None);
        assert!(report.check_version().is_ok());
    }

    const GENERIC: &str = r#"
        #[derive_shrink_wrap]
        pub struct Timed<T> {
            pub t: u32,
            pub value: T,
        }

        #[derive_shrink_wrap]
        pub struct Window<const N: usize> {
            pub samples: [u16; N],
        }
    "#;

    /// API-43: parameters are compared by position and kind, their names don't matter.
    #[test]
    fn generic_definitions() {
        assert_eq!(report(GENERIC, GENERIC).change, Change::None);
        let renamed = GENERIC
            .replace("Timed<T>", "Timed<V>")
            .replace("value: T", "value: V");
        assert_ne!(report(GENERIC, &renamed).change, Change::Breaking);
        let more = GENERIC
            .replace("Timed<T>", "Timed<T, U>")
            .replace("pub t: u32", "pub t: U");
        assert_breaking(&report(GENERIC, &more), "parameters <T> vs <T, U>");
        let other_kind = GENERIC.replace("const N: usize", "const N: u8");
        assert_breaking(&report(GENERIC, &other_kind), "parameters");
        let fixed = GENERIC
            .replace("Window<const N: usize>", "Window")
            .replace("[u16; N]", "[u16; 4]");
        assert_breaking(&report(GENERIC, &fixed), "parameters");
    }

    #[test]
    fn docs_only_need_a_compatible_bump() {
        let new = API.replace("/// Turn on", "/// Turn the LED on");
        let report = report(API, &new);
        assert_eq!(report.change, Change::DocsOnly);
        let err = report.check_version().unwrap_err();
        assert!(err.contains("0.1.1 or later"), "{err}");

        let report = compare(&load("0.1.0", API), &load("0.1.1", &new)).unwrap();
        assert_eq!(report.change, Change::DocsOnly);
        assert!(report.check_version().is_ok());
    }

    #[test]
    fn new_resource_is_compatible() {
        let new = wire(
            &API.replace(
                "fn set(c: Coord);",
                "fn set(c: Coord);\n#[since = \"w1.1\"]\nfn led_off();",
            ),
            "w1.1",
        );
        let report = compare(&load("0.1.0", API), &load("0.1.1", &new)).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert_eq!(
            report.compatible,
            ["wire version w1.0 -> w1.1", "Api::led_off added"]
        );
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.check_version().is_ok());

        let unmarked = new.replace("#[since = \"w1.1\"]", "");
        let report = compare(&load("0.1.0", API), &load("0.1.1", &unmarked)).unwrap();
        assert_eq!(report.change, Change::Compatible);
        assert_eq!(
            report.warnings,
            ["Api::led_off is added without #[since = \"w1.1\"]"]
        );

        // the wire revision not bumped: the marker that is expected, and the bump
        let not_bumped = unmarked.replace("wire = \"w1.1\"", "wire = \"w1.0\"");
        let report = compare(&load("0.1.0", API), &load("0.1.1", &not_bumped)).unwrap();
        assert_eq!(
            report.warnings,
            ["Api::led_off is added without #[since = \"w1.1\"] and a wire bump"]
        );
        let old_marker = new.replace("w1.1", "w1.0");
        let report = compare(&load("0.1.0", API), &load("0.1.1", &old_marker)).unwrap();
        assert_eq!(
            report.warnings,
            [
                "Api::led_off is added with #[since = \"w1.0\"], expected #[since = \"w1.1\"] and a wire bump"
            ]
        );
    }

    /// A `#[since]` above the API's wire version is reported on every item, added or kept; one from an older line
    /// is fine after the API moved to a new line (markers are never rewritten).
    #[test]
    fn since_newer_than_the_wire_version() {
        let marked = |item: &str, field: &str, variant: &str| {
            API.replace("fn led_on();", &format!("{item}\nfn led_on();"))
                .replace(
                    "pub y: u8,",
                    &format!("pub y: u8,\n{field}\n#[default = 0]\npub z: u8,"),
                )
                .replace("B(u8),", &format!("B(u8),\n{variant}\nC,"))
        };
        let old = wire(
            &marked(
                "#[since = \"w1.1\"]",
                "#[since = \"w1.2\"]",
                "#[since = \"w1.2\"]",
            ),
            "w1.2",
        );
        // w1.2 -> w2.0: older markers stay as they are, no warnings
        let report = compare(
            &load("0.5.2", &old),
            &load("0.6.0", &old.replace("wire = \"w1.2\"", "wire = \"w2.0\"")),
        )
        .unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(
            report.since_too_new.is_empty(),
            "{:?}",
            report.since_too_new
        );
        report.check_wire().unwrap();

        let new = wire(
            &marked(
                "#[since = \"w2.1\"]",
                "#[since = \"w2.2\"]",
                "#[since = \"w3.0\"]",
            ),
            "w2.0",
        );
        let report = compare(&load("0.5.2", &old), &load("0.6.0", &new)).unwrap();
        let mut too_new = report.since_too_new.clone();
        too_new.sort();
        assert_eq!(
            too_new,
            [
                "Api::led_on has #[since = \"w2.1\"], newer than the API's wire version w2.0",
                "Coord: field `z` has #[since = \"w2.2\"], newer than the API's wire version w2.0",
                "Mode::C has #[since = \"w3.0\"], newer than the API's wire version w2.0",
            ]
        );
        // EVO-27: each one fails the check
        let e = report.check_wire().unwrap_err();
        assert!(e.contains("Mode::C has #[since = \"w3.0\"]"), "{e}");

        // an addition marked newer than the new wire version: reported once
        let added = wire(
            &API.replace(
                "fn set(c: Coord);",
                "fn set(c: Coord);\n#[since = \"w1.2\"]\nfn led_off();",
            ),
            "w1.1",
        );
        let report = compare(&load("0.1.0", API), &load("0.1.1", &added)).unwrap();
        assert_eq!(
            report.since_too_new,
            ["Api::led_off has #[since = \"w1.2\"], newer than the API's wire version w1.1"]
        );
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.check_wire().is_err());
    }

    #[test]
    fn max_length_raised_is_compatible_lowered_is_breaking() {
        let api = |data: &str, name: &str, field: &str| {
            format!(
                r#"
                #[ww_api_root(wire = "w1.0")]
                #[effect(edit)]
                pub trait Api {{
                    fn write(data: {data}) -> {name};
                    property!(rw label: MaxLen<&'i str, 4>);
                }}

                #[derive_shrink_wrap]
                pub struct Piece<'i> {{
                    pub data: {field},
                }}
            "#
            )
        };
        let bytes = |n: u32| format!("MaxLen<RefVec<'i, u8>, {n}>");
        let name = |n: u32| format!("MaxLen<&'i str, {n}>");
        let old = api(&bytes(8), &name(8), &bytes(8));
        assert_eq!(report(&old, &old).change, Change::None);

        // argument, return value and struct field raised: what the old version writes is still read
        let raised = api(&bytes(16), &name(16), &bytes(16));
        let report_raised = report(&old, &raised);
        assert_eq!(
            report_raised.change,
            Change::Compatible,
            "{report_raised:?}"
        );
        let compatible = report_raised.compatible.join("\n");
        assert!(
            compatible.contains("Api::write: max length raised"),
            "{compatible}"
        );
        assert!(
            compatible.contains("type Piece: max length raised"),
            "{compatible}"
        );
        // removing a bound is raising it to none
        let removed = api("RefVec<'i, u8>", "&'i str", "RefVec<'i, u8>");
        assert_eq!(report(&old, &removed).change, Change::Compatible);

        // lowered: the old version writes values the new one rejects
        for lowered in [
            api(&bytes(4), &name(8), &bytes(8)),
            api(&bytes(8), &name(4), &bytes(8)),
            api(&bytes(8), &name(8), &bytes(4)),
        ] {
            assert_breaking(
                &report(&old, &lowered),
                "longer values the old version writes",
            );
        }
        // adding a bound is lowering it from none
        assert_breaking(&report(&removed, &old), "no max length on the old version");
    }

    #[test]
    fn changed_series_element_is_breaking() {
        let api = |ty: &str| {
            format!(
                r#"
                #[ww_api_root(wire = "w1.0")]
                #[effect(edit)]
                pub trait Api {{
                    fn samples() -> {ty};
                }}
            "#
            )
        };
        // the codecs are picked per column when writing, they are not part of the type
        let old = api("Series<'i, u32>");
        assert_eq!(report(&old, &old).change, Change::None);
        assert_eq!(report(&old, &api("SeriesOwned<u32>")).change, Change::None);
        for (new, reason) in [
            ("Series<'i, u64>", "u64"),
            ("Series<'i, i32>", "i32"),
            ("RefVec<'i, u32>", "Vec"),
        ] {
            assert_breaking(&report(&old, &api(new)), reason);
        }
        let old = api("Series<'i, f32>");
        assert_breaking(&report(&old, &api("Series<'i, f64>")), "f64");
    }

    #[test]
    fn removed_or_renamed_resource_is_breaking() {
        let new = API.replace("fn set(c: Coord);", "");
        assert_breaking(&report(API, &new), "Api::set removed");

        let new = API.replace("fn led_on();", "fn led_off();");
        let report = compare(&load("0.1.0", API), &load("0.1.1", &new)).unwrap();
        assert_breaking(&report, "Api::led_on renamed to led_off");
        let err = report.check_version().unwrap_err();
        assert!(err.contains("0.2.0 or later"), "{err}");
        let report = compare(&load("0.1.0", API), &load("0.2.0", &new)).unwrap();
        assert!(report.check_version().is_ok());
    }

    #[test]
    fn inserted_resource_moves_the_rest() {
        let new = API.replace(
            "fn led_on();",
            "fn led_on();\n#[since = \"w1.1\"]\nfn led_off();",
        );
        let report = self::report(API, &new);
        assert_eq!(
            report.breaking,
            [Finding::new(
                Rule::Moved,
                "Api::set moved from id 1 to 2 (resources are identified by position, add new ones at the end)"
            )]
        );
    }

    #[test]
    fn changed_argument_is_breaking() {
        let new = API.replace("fn set(c: Coord);", "fn set(c: u8);");
        assert_breaking(&report(API, &new), "Api::set: argument `c`");
    }

    #[test]
    fn struct_fields() {
        let with_default = wire(
            &API.replace(
                "pub y: u8,",
                "pub y: u8,\n#[default = None]\n#[since = \"w1.1\"]\npub z: Option<u8>,",
            ),
            "w1.1",
        );
        let report = compare(&load("0.1.0", API), &load("0.1.1", &with_default)).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);

        let no_default = API.replace("pub y: u8,", "pub y: u8,\npub z: Option<u8>,");
        assert_breaking(
            &self::report(API, &no_default),
            "struct Coord: field `z` is not sent by the old version and has no #[default]",
        );

        let renamed = API.replace("pub y: u8,", "pub yy: u8,");
        assert_breaking(
            &self::report(API, &renamed),
            "Coord: field `y` renamed to `yy`",
        );
    }

    #[test]
    fn sized_struct_fields_in_padding() {
        let v1 = r#"
            #[derive_shrink_wrap(sized)]
            pub struct S {
                pub a: u8,
                pub f: bool,
                pub b: u8,
            }
        "#;
        // 7 bits of padding after `f`, wherever S starts, as `a` is byte-aligned
        let v2 = wire(
            &v1.replace(
                "pub f: bool,",
                "pub f: bool,\n#[since = \"w1.1\"]\npub g: u3,",
            ),
            "w1.1",
        );
        let report = compare(&load("0.1.0", v1), &load("0.1.1", &v2)).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert_eq!(
            report.compatible,
            ["S: field `g` added into unused padding bits"]
        );
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);

        // fills all 7 bits
        let v2 = v1.replace("pub f: bool,", "pub f: bool,\npub g: u7,");
        assert_eq!(self::report(v1, &v2).change, Change::Compatible);
        // one bit too many
        let v2 = v1.replace("pub f: bool,", "pub f: bool,\npub g: u8,");
        assert_breaking(
            &self::report(v1, &v2),
            "doesn't fit into unused padding bits",
        );
        // at the end, shifts whatever follows S in a parent
        let v2 = v1.replace("pub b: u8,", "pub b: u8,\npub g: bool,");
        assert_breaking(
            &self::report(v1, &v2),
            "doesn't fit into unused padding bits",
        );

        // only 2 bits of padding when S starts at bit offset 5
        let v1 = "#[derive_shrink_wrap(sized)]\npub struct S { pub a: bool, pub b: u8 }";
        let v2 = "#[derive_shrink_wrap(sized)]\npub struct S { pub a: bool, pub c: u3, pub b: u8 }";
        assert_breaking(&self::report(v1, v2), "starting at bit offset 5");
    }

    #[test]
    fn sized_to_self_describing() {
        // same bytes: neither gets a size slot from its parent
        let v1 = r#"
            #[derive_shrink_wrap(sized, ww_repr = u2)]
            pub enum E { A, B(u8) }
            #[derive_shrink_wrap(sized)]
            pub struct S { pub a: u8 }
        "#;
        let v2 = v1.replace("sized", "self_describing");
        let report = self::report(v1, &v2);
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        let report = self::report(&v2, v1);
        assert_eq!(report.change, Change::Compatible, "{report:?}");

        // a size slot appears or goes away
        let v2 = v1.replace("sized, ww_repr = u2", "ww_repr = u2");
        assert_breaking(&self::report(v1, &v2), "Sized { size_bits: 0 } vs Unsized");
        // FinalStructure is a promise about the fields, kept apart
        let v2 = v1.replace("(sized)", "(final_structure)");
        assert_breaking(&self::report(v1, &v2), "vs UnsizedFinalStructure");
    }

    #[test]
    fn unsized_struct_fields_in_padding() {
        let v1 = r#"
            #[derive_shrink_wrap]
            pub struct U {
                pub f: bool,
                pub b: u8,
                pub s: String,
            }
        "#;
        // Unsized types always start at a byte boundary, 7 bits of padding after `f`
        let v2 = wire(
            &v1.replace(
                "pub f: bool,",
                "pub f: bool,\n#[since = \"w1.1\"]\npub g: u7,",
            ),
            "w1.1",
        );
        let report = compare(&load("0.1.0", v1), &load("0.1.1", &v2)).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert_eq!(
            report.compatible,
            ["U: field `g` added into unused padding bits"]
        );

        let too_big = v1.replace("pub f: bool,", "pub f: bool,\npub g: u8,");
        assert_breaking(
            &self::report(v1, &too_big),
            "new field `g` doesn't fit into unused padding bits",
        );

        // in between and at the end at the same time
        let both = v2.replace(
            "pub s: String,",
            "pub s: String,\n#[default = None]\n#[since = \"w1.1\"]\npub z: Option<u8>,",
        );
        let report = compare(&load("0.1.0", v1), &load("0.1.1", &both)).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert_eq!(
            report.compatible,
            [
                "U: field `g` added into unused padding bits",
                "U: field `z` added"
            ]
        );
        let no_default = both.replace("#[default = None]", "");
        assert_breaking(
            &self::report(v1, &no_default),
            "field `z` is not sent by the old version and has no #[default]",
        );
    }

    #[test]
    fn enum_variants() {
        let new = API.replace("B(u8),", "Bb(u8),");
        assert_breaking(&report(API, &new), "Mode::B renamed to Bb");
    }

    /// EVO-10: an older reader gets a variant appended to an enum with the catch-all (SW-47) as `Unknown(n)`.
    #[test]
    fn enum_variant_appended_to_the_catch_all() {
        // Mode is Unsized, it has Unknown(u32)
        for appended in ["C,", "C(u16),", "C { a: u8 },"] {
            let new = API.replace("B(u8),", &format!("B(u8),\n{appended}"));
            let report = compare(&load("0.1.0", API), &load("0.1.1", &new)).unwrap();
            assert_eq!(report.change, Change::Compatible, "{appended}: {report:?}");
            assert!(report.check_version().is_ok(), "patch before 1.0");
        }
        let named =
            |api: &str| api.replace("ww_repr = u4)", "ww_repr = u4, future_version = Newer)");
        let new = named(&API.replace("B(u8),", "B(u8),\nC,"));
        assert_eq!(report(&named(API), &new).change, Change::Compatible);
        let written = |api: &str| {
            api.replace("ww_repr = u4)", "ww_repr = u4, self_describing)")
                .replace("B(u8),", "B(u8),\n#[future_version]\nLater(u32),")
        };
        let new = written(API).replace("B(u8),", "B(u8),\nC,");
        assert_eq!(report(&written(API), &new).change, Change::Compatible);

        // the old version reads Mode::B as the new C
        let inserted = API.replace("A,", "A,\nC(u8),");
        assert_breaking(&report(API, &inserted), "variant B moved");
        let reordered = API.replace(
            "A,\n            B(u8),",
            "B(u8),\n            A,\n            C,",
        );
        assert_breaking(&report(API, &reordered), "variant A moved");
        // a self_describing enum can't skip a newer variant's fields
        let new = written(API).replace("B(u8),", "B(u8),\nC(u8),");
        assert_breaking(
            &report(&written(API), &new),
            "its catch-all Later(u32) can't skip the variant's fields",
        );
        // DER-25: a u8 catch-all holds a newer discriminant up to 255
        let narrow = |api: &str, ty: &str| {
            api.replace("ww_repr = u4)", "ww_repr = unib32, self_describing)")
                .replace(
                    "B(u8),",
                    &format!("B(u8),\n#[future_version]\nLater({ty}),"),
                )
        };
        let old = narrow(API, "u8");
        let new = old.replace("B(u8),", "B(u8),\nC = 255,");
        assert_eq!(report(&old, &new).change, Change::Compatible);
        let new = old.replace("B(u8),", "B(u8),\nC = 256,");
        assert_breaking(
            &report(&old, &new),
            "its discriminant 256 doesn't fit the catch-all Later(u8)",
        );
        assert_breaking(
            &report(&old, &narrow(API, "u16")),
            "from Later(u8) to Later(u16)",
        );
    }

    #[test]
    fn enum_variant_appended_without_the_catch_all() {
        let without = [
            ("ww_repr = u4)", "ww_repr = u4, no_future_version)"),
            ("ww_repr = u4)", "ww_repr = u4, self_describing)"),
        ];
        for (from, to) in without {
            let old = API.replace(from, to).replace("B(u8),", "B(u8),\nC,");
            let new = old.replace("C,", "C,\nD,");
            assert_breaking(
                &report(&old, &new),
                "variant D is unknown to the old version, which has no catch-all for it",
            );
        }
        // a model from before EVO-10 doesn't say whether the old version has the catch-all
        let new = API.replace("B(u8),", "B(u8),\nC,");
        let mut old = load("0.1.0", API);
        for location in &mut old.types {
            if let TypeLocationOwned::InLine {
                ty: TypeOwned::Enum(e),
                ..
            } = location
            {
                e.future_version = None;
            }
        }
        let report = compare(&old, &load("0.1.0", &new)).unwrap();
        assert_breaking(
            &report,
            "the API model is from before EVO-10, save its snapshot again",
        );
    }

    #[test]
    fn catch_all_changed_breaks_rust_code() {
        let off = API.replace("ww_repr = u4)", "ww_repr = u4, no_future_version)");
        let named = API.replace("ww_repr = u4)", "ww_repr = u4, future_version = Newer)");
        assert_breaking(
            &report(API, &off),
            "Mode: catch-all for newer variants changed from Unknown(u32) to none",
        );
        assert_breaking(
            &report(&off, API),
            "Mode: catch-all for newer variants changed from none to Unknown(u32)",
        );
        assert_breaking(&report(API, &named), "from Unknown(u32) to Newer(u32)");
        // the fourth variant of a u2 takes the last discriminant, there is none left for Unknown
        let three = API
            .replace("ww_repr = u4)", "ww_repr = u2)")
            .replace("B(u8),", "B(u8),\nC,");
        let four = three.replace("C,", "C,\nD,");
        assert_breaking(
            &report(&three, &four),
            "Mode: catch-all for newer variants changed from Unknown(u32) to none",
        );
    }

    #[test]
    fn types_added_and_removed() {
        let new = format!("{API}\n#[derive_shrink_wrap]\npub struct Extra {{ pub a: u8 }}");
        let report = self::report(API, &new);
        assert_eq!(report.change, Change::Compatible);
        assert_eq!(report.compatible, ["type Extra added"]);
        assert_breaking(&self::report(&new, API), "type Extra removed");
    }

    #[test]
    fn version_positions() {
        let v = VersionOwned::new;
        assert_eq!(bump(&v(0, 1, 0), &v(0, 1, 1)), Bump::Compatible);
        assert_eq!(bump(&v(0, 1, 0), &v(0, 2, 0)), Bump::Breaking);
        assert_eq!(bump(&v(0, 1, 3), &v(1, 0, 0)), Bump::Breaking);
        assert_eq!(
            bump(&v(1, 1, 0), &v(1, 1, 1)),
            Bump::None,
            "patch after 1.0"
        );
        assert_eq!(bump(&v(1, 1, 0), &v(1, 2, 0)), Bump::Compatible);
        assert_eq!(bump(&v(1, 1, 0), &v(2, 0, 0)), Bump::Breaking);
        assert_eq!(triplet(&suggest(&v(1, 1, 3), Bump::Compatible)), (1, 2, 0));
        assert_eq!(triplet(&suggest(&v(0, 1, 3), Bump::Breaking)), (0, 2, 0));
    }

    #[test]
    fn diff_lists_every_change() {
        assert_eq!(diff(&load("0.1.0", API), &load("0.1.0", API)).unwrap(), []);

        let new = API
            .replace("/// Turn on", "/// Turn the LED on\n/// and keep it on")
            .replace(
                "fn set(c: Coord);",
                "fn set(c: Coord) -> u8;\n#[since = \"w1.1\"]\nfn led_off();",
            )
            .replace("pub x: u8,", "/// Horizontal\npub x: u16,")
            .replace(
                "pub y: u8,",
                "pub y: u8,\n#[default = None]\npub z: Option<u8>,",
            )
            .replace("B(u8),", "Bb(u8),")
            .replace("ww_repr = u4", "ww_repr = u8");
        let diff = diff(&load("0.1.0", API), &load("0.1.1", &new)).unwrap();
        let changed = |path: &str, what, old: &str, new: &str| Difference::Changed {
            path: path.into(),
            what,
            old: old.into(),
            new: new.into(),
        };
        let lines = |lines: &[&str]| lines.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        assert_eq!(
            diff,
            [
                Difference::Docs {
                    path: "Api::led_on".into(),
                    old: lines(&["Turn on"]),
                    new: lines(&["Turn the LED on", "and keep it on"]),
                },
                changed(
                    "Api::set",
                    "signature",
                    "fn set(c: Coord)",
                    "fn set(c: Coord) -> u8"
                ),
                Difference::Added {
                    path: "Api::led_off".into(),
                    definition: "fn led_off()".into()
                },
                changed("Coord: field `x`", "type", "u8", "u16"),
                Difference::Docs {
                    path: "Coord: field `x`".into(),
                    old: vec![],
                    new: lines(&["Horizontal"]),
                },
                Difference::Added {
                    path: "Coord: field `z`".into(),
                    definition: "z: Option<u8>".into()
                },
                changed(
                    "type Mode",
                    "kind",
                    "enum Mode (unsized, repr u4)",
                    "enum Mode (unsized, repr u8)"
                ),
                changed("Mode::B", "name", "B", "Bb"),
            ]
        );
    }

    /// `Api` with `items` and the error enums of [error_lists].
    fn error_list_api(items: &str) -> String {
        format!(
            r#"
                #[ww_api_root(wire = "w1.0")]
                #[effect(edit)]
                pub trait Api {{
                    {items}
                }}

                #[derive_shrink_wrap(ww_repr = u4)]
                pub enum ReadError {{
                    Common(Inner),
                    Nack,
                    Overrun,
                }}

                #[derive_shrink_wrap(ww_repr = u4)]
                pub enum Inner {{
                    Busy,
                    InUse,
                }}
                "#
        )
    }

    /// Making an item or a `ww_impl!` optional is compatible, making it required again or moving it to another group
    /// breaks servers that leave it out (API-16, API-54).
    #[test]
    fn optional_items_and_traits() {
        let api = |diag: &str, read: &str| {
            format!(
                r#"
                #[ww_api_root(wire = "w1.0")]
                pub trait Api {{
                    {diag}
                    ww_impl!(diag: Diag);
                }}

                #[ww_trait]
                #[effect(edit)]
                pub trait Diag {{
                    {read}
                    fn read() -> u8;
                }}
                "#
            )
        };
        let report = report(&api("", ""), &api("#[optional]", "#[optional]"));
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert_eq!(
            report.compatible,
            [
                "Api::diag: made #[optional] (a device may leave it out, a client gets Unimplemented)",
                "Diag::read: made #[optional] (a device may leave it out, a client gets Unimplemented)"
            ]
        );
        let report = self::report(&api("#[optional]", ""), &api("#[optional(debug)]", ""));
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert_breaking(
            &self::report(&api("#[optional]", ""), &api("", "")),
            "Api::diag: no longer #[optional]",
        );
        assert_breaking(
            &self::report(&api("#[optional(a)]", ""), &api("#[optional(b)]", "")),
            "Api::diag: #[optional(a)] became #[optional(b)]",
        );
    }

    /// `#[claim]`, `#[shares]` and `#[label]` (SRV-34) changing is compatible and reported.
    #[test]
    fn meta_changes_are_compatible() {
        let api = |port: &str, trait_attr: &str| {
            format!(
                r#"
                #[ww_api_root(wire = "w1.0")]
                pub trait Api {{
                    {port}
                    ww_impl!(port: Port);
                }}

                #[ww_trait]
                #[effect(edit)]
                {trait_attr}
                pub trait Port {{
                    fn write();
                }}
                "#
            )
        };
        let report = report(
            &api("", ""),
            &api(
                "#[claim(shared)] #[shares(pins = \"PA9\")] #[label(\"Debug\")]",
                "#[claim]",
            ),
        );
        assert_eq!(report.change, Change::Compatible, "{report:?}");
        assert_eq!(
            report.compatible,
            [
                "Api::port: not claimable became #[claim(shared)]",
                "Api::port: #[shares] changed",
                "Api::port: #[label] changed",
                "trait Port: not claimable became #[claim(exclusive)]",
            ]
        );
    }

    /// `#[track]` (API-71): a dimension added is compatible; another layout, flags word or a dimension dropped
    /// breaks [Rule::Track] without touching the wire; none is `points` without dims.
    #[test]
    fn track_changes() {
        let api = |attr: &str| {
            format!(
                r#"
                #[ww_api_root(wire = "w1.0")]
                pub trait Api {{
                    {attr}
                    stream!(events: u8);
                }}
                "#
            )
        };
        let same = report(&api(""), &api("#[track(points)]"));
        assert!(same.breaking.is_empty(), "{same:?}");
        let added = report(
            &api("#[track(spans, dims(input))]"),
            &api("#[track(spans, dims(producer, input))]"),
        );
        assert_eq!(added.change, Change::Compatible, "{added:?}");
        assert_eq!(
            added.compatible,
            ["Api::events: #[track] dims adds producer"]
        );
        for (old, new, expected) in [
            (
                "",
                "#[track(spans)]",
                "#[track(points)] became #[track(spans)]",
            ),
            (
                "#[track(series)]",
                "#[track(points)]",
                "#[track(series)] became #[track(points)]",
            ),
            (
                "#[track(spans)]",
                "#[track(state)]",
                "#[track(spans)] became #[track(state)]",
            ),
            (
                "#[track(points)]",
                "#[track(points, flags)]",
                "#[track] flags added",
            ),
            (
                "#[track(points, dims(a, b))]",
                "#[track(points, dims(b))]",
                "dims drops a",
            ),
        ] {
            let r = report(&api(old), &api(new));
            assert_eq!(r.change, Change::Breaking, "{old} -> {new}: {r:?}");
            assert_eq!(r.breaking.len(), 1, "{r:?}");
            assert_eq!(r.breaking[0].rule, Rule::Track);
            assert!(r.breaking[0].contains(expected), "{}", r.breaking[0]);
            assert_eq!(
                r.wire_bump,
                WireBump::None,
                "{old} -> {new}: the wire keeps"
            );
        }
    }

    /// An `#[errors(..)]` list of a stream function or a property changing is compatible and reported, as for
    /// methods (API-32).
    #[test]
    fn error_lists_of_streams_and_properties() {
        let compatible = |old: &str, new: &str| {
            let report = report(&error_list_api(old), &error_list_api(new));
            assert_eq!(report.change, Change::Compatible, "{report:?}");
            report.compatible
        };
        let stream = "#[stream(u8)] fn samples() -> Result<(), ReadError>;";
        assert_eq!(
            compatible(stream, &format!("#[errors(Nack)] {stream}")),
            ["Api::samples: #[errors(Nack)] added"]
        );
        let property = "property!(rw mode: u8, ReadError);";
        assert_eq!(
            compatible(
                &format!("#[errors(Nack)] {property}"),
                &format!("#[errors(Nack, Overrun)] {property}")
            ),
            ["Api::mode: #[errors(..)] adds Overrun (clients of the old version warn about them)"]
        );
    }

    /// A method's `#[errors(..)]` list changing is compatible and reported (API-32).
    #[test]
    fn error_lists() {
        let api = |errors: &str| {
            format!(
                r#"
                #[ww_api_root(wire = "w1.0")]
                #[effect(edit)]
                pub trait Api {{
                    {errors}
                    fn read() -> Result<u8, ReadError>;
                }}

                #[derive_shrink_wrap(ww_repr = u4)]
                pub enum ReadError {{
                    Common(Inner),
                    Nack,
                    Overrun,
                }}

                #[derive_shrink_wrap(ww_repr = u4)]
                pub enum Inner {{
                    Busy,
                    InUse,
                }}
                "#
            )
        };
        let compatible = |old: &str, new: &str| {
            let report = report(&api(old), &api(new));
            assert_eq!(report.change, Change::Compatible, "{report:?}");
            report.compatible
        };
        assert_eq!(
            compatible("", "#[errors(Nack)]"),
            ["Api::read: #[errors(Nack)] added"]
        );
        assert_eq!(
            compatible("#[errors(Nack)]", ""),
            ["Api::read: #[errors(..)] removed, any variant can be returned"]
        );
        assert_eq!(
            compatible(
                "#[errors(Common(Busy), Nack)]",
                "#[errors(Common(Busy, InUse))]"
            ),
            [
                "Api::read: #[errors(..)] adds Common(InUse) (clients of the old version warn about them), drops Nack"
            ]
        );
        assert_eq!(
            compatible("#[errors(Nack, Overrun)]", "#[errors(Overrun, Nack)]"),
            ["Api::read: #[errors(..)] reordered"]
        );

        let diff = diff(
            &load("0.1.0", &api("#[errors(Nack)]")),
            &load("0.1.1", &api("#[errors(Common, Nack)]")),
        )
        .unwrap();
        assert_eq!(
            diff,
            [Difference::Changed {
                path: "Api::read".into(),
                what: "#[errors]",
                old: "#[errors(Nack)]".into(),
                new: "#[errors(Common, Nack)]".into(),
            }]
        );
    }
}
