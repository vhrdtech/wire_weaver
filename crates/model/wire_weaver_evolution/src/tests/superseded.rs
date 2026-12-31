//! EVO-68: a dependency's trait whose definition changed in place, and whose snapshot was refreshed in place. The
//! shape of `tests/thermo_api`'s frozen API lines after `ww_error` 0.1.0 (not published) made `CommonError`'s `arg` a
//! typed index, the same bytes: the lines embed `ww_indication::Indication`, whose method returns a `CommonError`, and
//! name it by its signature. Once both snapshots were refreshed in place, the old definitions were known nowhere, and
//! a same-bytes change read as a wire break needing a new wire line. `ww api save` keeps what a refresh replaces, and
//! the checker compares a trait changed in place by its two definitions, as EVO-67 does a type.

use super::*;
use crate::compat::tests::{add_known, add_superseded};
use crate::superseded::{Superseded, keep_superseded, superseded};
use std::path::Path;
use ww_snapshots::Resolver;

/// `err_dep` 0.1.0, with `arg` of `InvalidArgument` as `arg`.
fn err_dep(arg: &str) -> String {
    format!(
        r#"
        use ww_api::prelude::*;

        #[derive_shrink_wrap(transparent)]
        pub struct ArgIndex(pub u8);

        #[derive_shrink_wrap(ww_repr = u4)]
        pub enum CommonError {{
            Busy,
            InvalidArgument {{ arg: {arg} }},
        }}
    "#
    )
}

/// `ind_dep` 0.1.0: a trait of its own whose method returns `err_dep`'s error.
const IND_DEP: &str = r#"
    use ww_api::prelude::*;
    use err_dep::CommonError;

    #[ww_trait]
    #[effect(edit)]
    pub trait Indication {
        fn identify(times: u8) -> Result<(), CommonError>;
    }
"#;

/// An API line embedding the dependency's trait.
const API: &str = r#"
    #[ww_api_root(wire = "w1.0")]
    #[effect(edit)]
    pub trait Api {
        fn read() -> u32;
        ww_impl!(indication: ind_dep::Indication);
    }
"#;

/// The two dependencies at `arg`: the `[dependencies]` line of `ind_dep`, its snapshot and the definitions its walk
/// saw, and `err_dep`'s snapshot and definitions.
struct Deps {
    line: String,
    ind: (ApiBundleOwned, wire_weaver_core::SourceNotes),
    err: (ApiBundleOwned, wire_weaver_core::SourceNotes),
}

fn deps(arg: &str) -> Deps {
    let (err_line, err, err_notes) = dep_crate_with("err_dep", &err_dep(arg), "");
    let (line, ind, ind_notes) = dep_crate_with("ind_dep", IND_DEP, &err_line);
    Deps {
        line: format!("{line}{err_line}"),
        ind: (ind, ind_notes),
        err: (err, err_notes),
    }
}

/// The API's line snapshot saved against the dependencies with `u8`, and the API from source against them changed in
/// place to `ArgIndex`, with the definitions its walk saw. The embedded snapshots are the refreshed ones, as after
/// `just save-snapshots`; `keep` says whether what the refreshes replaced was kept, as `ww api save` does now.
fn refreshed_in_place(
    keep: bool,
) -> (
    ApiBundleOwned,
    ApiBundleOwned,
    wire_weaver_core::SourceNotes,
    Vec<Superseded>,
) {
    let old = deps("u8");
    let new = deps("ArgIndex");
    let dir = Path::new("api_snapshots/superseded");
    let mut kept = vec![];
    // ww_error's refresh first, as `just save-snapshots` saves in name order: ww_indication's old trait refers to
    // its old error, which only the kept definition has once ww_error's snapshot is refreshed
    for ((old_snapshot, _), (new_snapshot, new_notes)) in [(old.err, new.err), (old.ind, new.ind)] {
        let (found, warnings) =
            superseded(&Resolver::new(), dir, &old_snapshot, &new_notes.definitions);
        // without err_dep's kept error, ind_dep's old trait can't be made whole, and says so
        match keep || found.iter().any(|f| f.name == "CommonError") {
            true => assert!(warnings.is_empty(), "{warnings:#?}"),
            false => assert!(
                warnings.len() == 1 && warnings[0].contains("trait ind_dep::Indication"),
                "{warnings:#?}"
            ),
        }
        if keep {
            for one in &found {
                add_superseded(one.kind, &one.name, &one.definition);
            }
        }
        kept.extend(found);
        add_known(new_snapshot);
    }
    let api_old = load_with("0.1.0", API, &old.line);
    let (api_new, notes) = load_with_notes("0.1.0", API, &new.line);
    (api_old, api_new, notes, kept)
}

fn compare_defined(
    old: &ApiBundleOwned,
    new: &ApiBundleOwned,
    definitions: &[&ApiBundleOwned],
) -> Result<Report, String> {
    let none = Recorded::default();
    compare_recorded(&Resolver::new(), old, &none, new, &none, &[], definitions)
}

/// A refresh in place keeps each own definition whose signature it changes, under the old signature: the error
/// type that changed, and the trait whose method returns it, which didn't change in its own source.
#[test]
fn refresh_in_place_keeps_what_it_replaces() {
    let (_, _, _, kept) = refreshed_in_place(true);
    let names: Vec<String> = kept
        .iter()
        .map(|k| k.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept.len(), 2, "{names:#?}");
    assert!(
        names[0].starts_with("err_dep_0_1_0-type-CommonError-"),
        "{names:#?}"
    );
    assert!(
        names[1].starts_with("ind_dep_0_1_0-trait-Indication-"),
        "{names:#?}"
    );
    for one in &kept {
        // the definition cache's entry: the canonical bytes, under the signature they hash to
        let bundle = ww_self::definition_cache::decode(
            one.kind,
            &one.name,
            &one.signature,
            &one.definition.bytes,
        )
        .unwrap();
        let name = ww_self::definition_cache::file_name(
            one.kind,
            bundle.crate_version(0).unwrap(),
            &one.name,
            &one.signature,
        );
        assert_eq!(one.path, Path::new("api_snapshots/superseded").join(name));
    }
}

/// The API line's snapshot, which names the trait by its old signature, against the source, which names it by the
/// new one: compatible, the same bytes, both ways, with no wire bump.
#[test]
fn trait_changed_in_place_after_a_refresh_is_compatible() {
    let (old, new, notes, _) = refreshed_in_place(true);
    let definitions = [&notes.definitions];
    for (a, b, from, to) in [
        (&old, &new, "u8", "ArgIndex"),
        (&new, &old, "ArgIndex", "u8"),
    ] {
        let report = compare_defined(a, b, &definitions).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:#?}");
        assert_eq!(report.wire_bump, WireBump::None, "{report:#?}");
        let expected = format!("variant InvalidArgument: field `arg`: {from} -> {to}, same bytes");
        assert!(
            report.compatible.iter().any(|f| f.contains(&expected)),
            "no '{expected}' in {:#?}",
            report.compatible
        );
    }
}

/// Without what the refreshes replaced, the old definitions are known nowhere: the signatures differ, as before.
#[test]
fn without_the_kept_definitions_it_is_a_wire_break() {
    let (old, new, notes, _) = refreshed_in_place(false);
    let report = compare_defined(&old, &new, &[&notes.definitions]).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(
        report.breaking.iter().any(|f| f
            .to_string()
            .contains("trait ind_dep::Indication 0.1.0 has signature")),
        "{:#?}",
        report.breaking
    );
}

/// `wrap_dep` 0.1.0: a generic dependency type, with `tag` as `tag`.
fn wrap_dep(tag: &str) -> String {
    format!(
        r#"
        use ww_api::prelude::*;

        #[derive_shrink_wrap(transparent)]
        pub struct Tag(pub u8);

        #[derive_shrink_wrap]
        pub struct Wrapped<T> {{
            pub value: T,
            pub tag: {tag},
        }}
    "#
    )
}

/// An API using the generic dependency type.
const GENERIC_API: &str = r#"
    use wrap_dep::Wrapped;

    #[ww_api_root(wire = "w1.0")]
    #[effect(edit)]
    pub trait Api {
        fn read() -> Wrapped<u8>;
    }
"#;

/// A generic dependency type changed in place, its snapshot refreshed and the old definition kept: `ww_adc` 0.4.0's
/// snapshot names `ww_si::Quantity` 0.5.0 by a signature only `ww_si`'s `api_snapshots/superseded/` holds. The
/// instance is compared by its two definitions, not refused as a generic type whose definition is known nowhere.
#[test]
fn generic_type_changed_in_place_after_a_refresh_is_compatible() {
    let (old_line, old_dep, _) = dep_crate_with("wrap_dep", &wrap_dep("u8"), "");
    let (new_line, new_dep, new_notes) = dep_crate_with("wrap_dep", &wrap_dep("Tag"), "");
    let (found, warnings) = superseded(
        &Resolver::new(),
        Path::new("api_snapshots/superseded"),
        &old_dep,
        &new_notes.definitions,
    );
    assert!(warnings.is_empty(), "{warnings:#?}");
    assert!(found.iter().any(|f| f.name == "Wrapped"), "{found:#?}");
    for one in &found {
        add_superseded(one.kind, &one.name, &one.definition);
    }
    add_known(new_dep);
    let old = load_with("0.1.0", GENERIC_API, &old_line);
    let (new, notes) = load_with_notes("0.1.0", GENERIC_API, &new_line);
    let definitions = [&notes.definitions];
    for (a, b, from, to) in [(&old, &new, "u8", "Tag"), (&new, &old, "Tag", "u8")] {
        let report = compare_defined(a, b, &definitions).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:#?}");
        assert_eq!(report.wire_bump, WireBump::None, "{report:#?}");
        let expected = format!("field `tag`: {from} -> {to}, same bytes");
        assert!(
            report.compatible.iter().any(|f| f.contains(&expected)),
            "no '{expected}' in {:#?}",
            report.compatible
        );
    }
}

/// `mid_dep` 0.1.0: a type of its own holding `wrap_dep`'s generic type; its source doesn't change.
const MID_DEP: &str = r#"
    use ww_api::prelude::*;
    use wrap_dep::Wrapped;

    #[derive_shrink_wrap]
    pub struct Limit {
        pub max: Wrapped<u8>,
    }
"#;

/// An API using the middle crate's type.
const MID_API: &str = r#"
    use mid_dep::Limit;

    #[ww_api_root(wire = "w1.0")]
    #[effect(edit)]
    pub trait Api {
        fn limit() -> Limit;
    }
"#;

/// `ww_signal_generator`'s snapshot names `ww_logic_analyzer::RateLimit` 0.2.0, whose unchanged snapshot holds a
/// `ww_si::Quantity` that `ww_si`'s refresh in place replaced. The middle snapshot's definition keeps the signature it
/// was saved with, over the kept `Quantity`, so the change is compared by its two definitions, not read as a wire break.
#[test]
fn type_over_a_refreshed_dependency_keeps_its_signature() {
    let (old_wrap_line, old_wrap, _) = dep_crate_with("wrap_dep", &wrap_dep("u8"), "");
    let (new_wrap_line, new_wrap, new_wrap_notes) =
        dep_crate_with("wrap_dep", &wrap_dep("Tag"), "");
    let (found, warnings) = superseded(
        &Resolver::new(),
        Path::new("api_snapshots/superseded"),
        &old_wrap,
        &new_wrap_notes.definitions,
    );
    assert!(warnings.is_empty(), "{warnings:#?}");
    for one in &found {
        add_superseded(one.kind, &one.name, &one.definition);
    }
    // the middle snapshot, saved against the old dependency and never saved again
    let (old_mid_line, old_mid, _) = dep_crate_with("mid_dep", MID_DEP, &old_wrap_line);
    let (new_mid_line, _, _) = dep_crate_with("mid_dep", MID_DEP, &new_wrap_line);
    add_known(new_wrap);
    add_known(old_mid);
    let old = load_with("0.1.0", MID_API, &format!("{old_mid_line}{old_wrap_line}"));
    let (new, notes) = load_with_notes("0.1.0", MID_API, &format!("{new_mid_line}{new_wrap_line}"));
    let definitions = [&notes.definitions];
    for (a, b, from, to) in [(&old, &new, "u8", "Tag"), (&new, &old, "Tag", "u8")] {
        let report = compare_defined(a, b, &definitions).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:#?}");
        assert_eq!(report.wire_bump, WireBump::None, "{report:#?}");
        let expected = format!("field `tag`: {from} -> {to}, same bytes");
        assert!(
            report.compatible.iter().any(|f| f.contains(&expected)),
            "no '{expected}' in {:#?}",
            report.compatible
        );
    }
}

/// `sync_dep` 0.1.0: a trait of its own that returns an enum with the catch-all `directive` gives it, before (`""`) and
/// after `variant` was added. The shape of `ww_timebase::Clock` when `SyncSource` got `Bus` (CBUS-5).
fn sync_dep(directive: &str, variant: &str) -> String {
    format!(
        r#"
        use ww_api::prelude::*;

        #[derive_shrink_wrap(ww_repr = unib32{directive})]
        pub enum SyncSource {{
            None,
            Host,
            {variant}
        }}

        #[ww_trait]
        #[effect(edit)]
        pub trait Clock {{
            fn source() -> SyncSource;
        }}
    "#
    )
}

/// An API line embedding the dependency's trait.
const SYNC_API: &str = r#"
    #[ww_api_root(wire = "w1.0")]
    #[effect(edit)]
    pub trait Api {
        ww_impl!(clock: sync_dep::Clock);
    }
"#;

/// The API line before and after the dependency's enum got `Bus` in place, compared by the definitions the refresh
/// kept, each after `edit`.
fn variant_added_in_place(directive: &str, edit: impl Fn(&mut Superseded)) -> Report {
    let (old_line, old_dep, _) = dep_crate_with("sync_dep", &sync_dep(directive, ""), "");
    let (new_line, new_dep, new_notes) =
        dep_crate_with("sync_dep", &sync_dep(directive, "Bus,"), "");
    let dir = Path::new("api_snapshots/superseded");
    let (found, warnings) = superseded(&Resolver::new(), dir, &old_dep, &new_notes.definitions);
    assert!(warnings.is_empty(), "{warnings:#?}");
    assert!(found.iter().any(|f| f.name == "Clock"), "{found:#?}");
    for mut one in found {
        edit(&mut one);
        add_superseded(one.kind, &one.name, &one.definition);
    }
    add_known(new_dep);
    let old = load_with("0.1.0", SYNC_API, &old_line);
    let (new, notes) = load_with_notes("0.1.0", SYNC_API, &new_line);
    compare_defined(&old, &new, &[&notes.definitions]).unwrap()
}

/// EVO-111: the kept definition's bytes leave the enum's catch-all out, the record beside them has it: a variant added
/// to an enum with one is compatible, with no new wire line.
#[test]
fn variant_added_to_a_kept_enum_with_a_catch_all_is_compatible() {
    let report = variant_added_in_place("", |_| {});
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    assert!(report.breaking.is_empty(), "{report:#?}");
}

#[test]
fn variant_added_to_a_kept_enum_without_a_catch_all_breaks() {
    let report = variant_added_in_place(", no_future_version", |_| {});
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    let expected = "variant Bus is unknown to the old version, which has no catch-all for it";
    assert!(
        report
            .breaking
            .iter()
            .any(|f| f.to_string().contains(expected)),
        "{report:#?}"
    );
}

/// A definition kept before EVO-111 has no record: the checker says so and doesn't guess.
#[test]
fn variant_added_to_a_kept_enum_without_a_record_is_not_guessed() {
    let report = variant_added_in_place("", |kept| kept.definition.left_out.items.clear());
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(
        report
            .breaking
            .iter()
            .any(|f| f.to_string().contains("is not recorded")),
        "{report:#?}"
    );
}

/// `ww api keep-superseded` with the snapshot from history adds the record a definition kept before EVO-111 lacks: the
/// definition's file stays as it is, the index follows, and a second run writes nothing.
#[test]
fn a_kept_definition_gets_its_missing_record() {
    let (_, old, _) = dep_crate_with("sync_dep", &sync_dep("", ""), "");
    let (_, new, _) = dep_crate_with("sync_dep", &sync_dep("", "Bus,"), "");
    let root = std::env::temp_dir().join(format!("ww_missing_record_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("api_snapshots/superseded");
    let keep = || {
        let (written, warnings) = keep_superseded(&Resolver::new(), &dir, &old, &new).unwrap();
        assert!(warnings.is_empty(), "{warnings:#?}");
        written
    };
    let first = keep();
    assert_eq!(first.len(), 2, "{first:#?}");
    assert!(first.iter().all(|kept| !kept.already_kept));
    assert!(keep().is_empty());
    for kept in &first {
        let record = ww_self::definition_cache::left_out_path(&kept.path);
        std::fs::remove_file(record).unwrap();
    }
    let again = keep();
    assert_eq!(again.len(), 2, "{again:#?}");
    assert!(again.iter().all(|kept| kept.already_kept));
    for kept in &again {
        assert!(ww_self::definition_cache::left_out_path(&kept.path).exists());
        assert_eq!(std::fs::read(&kept.path).unwrap(), kept.definition.bytes);
    }
    std::fs::remove_dir_all(&root).unwrap();
}
