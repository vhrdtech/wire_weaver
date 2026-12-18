//! EVO-97: a struct, an enum or a marker that moved to another crate or was renamed, with `#[moved_from]` naming
//! where it was, is the same type at its new place: compared by its shape, so changed bytes stay a break. Without the
//! attribute it is another type (another marker means another quantity).

use super::*;
use crate::compat::tests::{add_known, take_lookups};

fn ww_si_dep() -> String {
    let path = base_dir("ww_si");
    format!("ww_si = {{ path = {:?} }}\n", path.canonicalize().unwrap())
}

fn messages(report: &Report) -> String {
    report
        .breaking
        .iter()
        .map(|f| f.message.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The ids and the read position of a stream, as zyablik's contracts had them in `zyablik_records` before they moved
/// to `zyablik_passes`: two newtypes of a UUID and a struct of them. `moved_from` is put before each, `extra` is
/// appended to `StreamAt`.
fn ids(moved_from: &str, extra: &str) -> String {
    let attr = |name: &str| match moved_from {
        "" => String::new(),
        krate => format!("#[moved_from({krate}::{name})]"),
    };
    format!(
        r#"
        use ww_api::prelude::*;

        /// A change's id: a UUID version 7.
        {}
        #[derive_shrink_wrap]
        pub struct ChangeId(pub [u8; 16]);

        /// A stream's id.
        {}
        #[derive_shrink_wrap]
        pub struct StreamId(pub [u8; 16]);

        /// What a run read of one stream.
        {}
        #[derive_shrink_wrap]
        pub struct StreamAt<'i> {{
            pub stream: StreamId,
            pub epoch: u32,
            pub seq: Option<u64>,
            pub pending: RefVec<'i, ChangeId>,
            {extra}
        }}
        "#,
        attr("ChangeId"),
        attr("StreamId"),
        attr("StreamAt"),
    )
}

/// An API using the ids of `krate`.
fn ids_api(krate: &str) -> String {
    format!(
        r#"
        use {krate}::{{ChangeId, StreamAt}};

        #[ww_api_root(wire = "w1.0")]
        #[effect(edit)]
        pub trait Api {{
            fn read(at: StreamAt<'i>) -> ChangeId;
        }}
        "#
    )
}

/// zyablik's `ChangeId`, `StreamId` and `StreamAt` moved from `zyablik_records` to `zyablik_passes`: with
/// `#[moved_from]` the API that now takes them from the new crate is compatible both ways, each move listed.
#[test]
fn newtypes_moved_to_another_crate_are_the_same_types() {
    let (old_line, old_dep) = dep_crate("zy_records", &ids("", ""));
    let (new_line, new_dep) = dep_crate("zy_passes", &ids("zy_records", ""));
    assert_eq!(
        new_dep.moved_types.as_ref().map(|m| m.len()),
        Some(3),
        "the snapshot keeps its crate's moves: {:?}",
        new_dep.moved_types
    );
    add_known(old_dep);
    add_known(new_dep);
    let deps = format!("{old_line}{new_line}");
    let old = load_with("0.1.0", &ids_api("zy_records"), &deps);
    let new = load_with("0.1.0", &ids_api("zy_passes"), &deps);
    for (from, to) in [(&old, &new), (&new, &old)] {
        let report = compare(from, to).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:#?}");
        assert_eq!(report.wire_bump, WireBump::None, "{report:#?}");
        assert!(
            report
                .compatible
                .iter()
                .any(|c| c.contains("ChangeId") && c.contains("moved (#[moved_from])")),
            "{:#?}",
            report.compatible
        );
    }
}

/// The moves of the two sides come from their own bundles and from the snapshots of the crates they depend on, never
/// from a snapshot of their own crate: a client learning a device's API looked that one up on every connect, and
/// with no source to have it, scanned all of Cargo's sources each time (0.6 s to 4.7 s on a host with no `Cargo.lock`
/// in its current directory).
#[test]
fn moves_are_not_looked_up_in_the_compared_crates_snapshots() {
    let (old_line, old_dep) = dep_crate("zy_records", &ids("", ""));
    let (new_line, new_dep) = dep_crate("zy_passes", &ids("zy_records", ""));
    add_known(old_dep);
    add_known(new_dep);
    let deps = format!("{old_line}{new_line}");
    let old = load_with("0.1.0", &ids_api("zy_records"), &deps);
    let new = load_with("0.1.0", &ids_api("zy_passes"), &deps);
    take_lookups();
    let report = compare(&old, &new).unwrap();
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    let looked_up = take_lookups();
    let names: Vec<&str> = looked_up.iter().map(|v| v.crate_id.as_str()).collect();
    assert!(
        names.contains(&"zy_records") && names.contains(&"zy_passes"),
        "the dependencies' moves are looked up: {names:?}"
    );
    for own in [&old.ext_crates[0], &new.ext_crates[0]] {
        assert!(
            !looked_up.contains(own),
            "{} {:?} looked up: {names:?}",
            own.crate_id,
            own.version
        );
    }
}

/// The same move without `#[moved_from]` stays another type, and one with it whose shape changed stays a break.
#[test]
fn newtypes_moved_without_the_attribute_or_reshaped_break() {
    let (old_line, old_dep) = dep_crate("zy_records", &ids("", ""));
    let (plain_line, plain_dep) = dep_crate("zy_plain", &ids("", ""));
    let (wider_line, wider_dep) = dep_crate("zy_wider", &ids("zy_records", "pub flags: u8,"));
    add_known(old_dep);
    add_known(plain_dep);
    add_known(wider_dep);
    let deps = format!("{old_line}{plain_line}{wider_line}");
    let old = load_with("0.1.0", &ids_api("zy_records"), &deps);

    let plain = load_with("0.1.0", &ids_api("zy_plain"), &deps);
    let report = compare(&old, &plain).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(
        messages(&report).contains("zy_records::"),
        "{}",
        messages(&report)
    );

    // a field appended to a final struct: other bytes, found through the move
    let wider = load_with("0.1.0", &ids_api("zy_wider"), &deps);
    let report = compare(&old, &wider).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(messages(&report).contains("flags"), "{}", messages(&report));
}

/// A struct of the crate itself renamed, `#[moved_from(crate::Reading)]` on `Sample`: wire-compatible, but Rust code
/// breaks, reported as a rename instead of a removed and an added type.
#[test]
fn own_type_renamed_is_a_rename() {
    let api = |ty: &str, attr: &str, field: &str| {
        format!(
            r#"
            {attr}
            #[derive_shrink_wrap]
            #[final_structure]
            pub struct {ty} {{
                pub value: {field},
            }}

            #[ww_api_root(wire = "w1.0")]
            #[effect(edit)]
            pub trait Api {{
                property!(ro last: {ty});
            }}
            "#
        )
    };
    let old = api("Reading", "", "u16");
    let report = super::report(&old, &api("Sample", "#[moved_from(crate::Reading)]", "u16"));
    let renamed: Vec<_> = report
        .breaking
        .iter()
        .filter(|f| f.rule == Rule::Renamed)
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(
        renamed,
        ["type Reading renamed to Sample (#[moved_from], wire-compatible, but breaks Rust code)"],
        "{report:#?}"
    );
    assert!(
        !report
            .breaking
            .iter()
            .any(|f| f.rule == Rule::Removed || f.rule == Rule::Type),
        "{report:#?}"
    );
    assert!(
        !report.compatible.iter().any(|c| c.contains("added")),
        "{report:#?}"
    );

    // renamed and its field widened: the rename and the wire break
    let report = super::report(&old, &api("Sample", "#[moved_from(crate::Reading)]", "u32"));
    assert!(
        report.breaking.iter().any(|f| f.rule == Rule::Renamed),
        "{report:#?}"
    );
    assert!(
        report.breaking.iter().any(|f| f.rule == Rule::Type),
        "{report:#?}"
    );

    // without the attribute: removed and added
    let report = super::report(&old, &api("Sample", "", "u16"));
    assert!(
        report.breaking.iter().any(|f| f.rule == Rule::Removed),
        "{report:#?}"
    );
}

/// An enum moved twice, `a` to `b` to `c`: `c` names both earlier places, as an API that used `a` knows nothing of `b`.
/// Naming only `b` leaves `a` another type.
#[test]
fn enum_moved_twice_names_each_earlier_place() {
    let mode = |moved_from: &str| {
        format!(
            r#"
            use ww_api::prelude::*;

            {moved_from}
            #[derive_shrink_wrap(ww_repr = u4)]
            pub enum Mode {{
                Idle,
                Run {{ rate: u16 }},
            }}
            "#
        )
    };
    let (a_line, a) = dep_crate("mode_a", &mode(""));
    let (b_line, b) = dep_crate("mode_b", &mode("#[moved_from(mode_a::Mode)]"));
    let (c_line, c) = dep_crate(
        "mode_c",
        &mode("#[moved_from(mode_a::Mode)] #[moved_from(mode_b::Mode)]"),
    );
    let (d_line, d) = dep_crate("mode_d", &mode("#[moved_from(mode_b::Mode)]"));
    add_known(a);
    add_known(b);
    add_known(c);
    add_known(d);
    let api = |krate: &str| {
        format!(
            r#"
            use {krate}::Mode;

            #[ww_api_root(wire = "w1.0")]
            #[effect(edit)]
            pub trait Api {{
                property!(rw mode: Mode);
            }}
            "#
        )
    };
    let deps = format!("{a_line}{b_line}{c_line}{d_line}");
    let old = load_with("0.1.0", &api("mode_a"), &deps);
    let new = load_with("0.1.0", &api("mode_c"), &deps);
    for (from, to) in [(&old, &new), (&new, &old)] {
        let report = compare(from, to).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:#?}");
    }
    let skipped_a = load_with("0.1.0", &api("mode_d"), &deps);
    let report = compare(&old, &skipped_a).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
}

/// A counted unit moved like cat_stack's `Line` (from its trace API crate to a shared units crate): a base's identity
/// is its crate and name, so without `#[moved_from]` on the new `unit!` line the count reads as another quantity;
/// with it, the same value. A moved unit with another meaning stays a break.
#[test]
fn counted_unit_moved_to_another_crate_is_the_same_value() {
    let units = |line: &str| {
        format!(
            r#"
            ww_si::unit! {{
                /// A line of a log.
                {line}
            }}
            "#
        )
    };
    let si = ww_si_dep();
    let (trace_line, trace, _) = dep_crate_with(
        "trace_units",
        &units(r#"pub struct Line = "line", base;"#),
        &si,
    );
    let (moved_line, moved, _) = dep_crate_with(
        "shared_units",
        &units(
            r#"#[moved_from(trace_units::Line)]
               pub struct Line = "line", base;"#,
        ),
        &si,
    );
    let (plain_line, plain, _) = dep_crate_with(
        "plain_units",
        &units(r#"pub struct Line = "line", base;"#),
        &si,
    );
    let (scaled_line, scaled, _) = dep_crate_with(
        "scaled_units",
        &units(
            r#"#[moved_from(trace_units::Line)]
               pub struct Line = "line", [], Exact(2 / 1);"#,
        ),
        &si,
    );
    add_known(trace);
    add_known(moved);
    add_known(plain);
    add_known(scaled);
    let api = |krate: &str| {
        format!(
            r#"
            use ww_si::{{Fixed, prefix::One}};

            #[ww_api_root(wire = "w1.0")]
            #[effect(edit)]
            pub trait Api {{
                property!(ro lines: Fixed<{krate}::Line, One, u32>);
            }}
            "#
        )
    };
    let deps = format!("{si}{trace_line}{moved_line}{plain_line}{scaled_line}");
    let old = load_with("0.1.0", &api("trace_units"), &deps);

    let new = load_with("0.1.0", &api("shared_units"), &deps);
    for (from, to) in [(&old, &new), (&new, &old)] {
        let report = compare(from, to).unwrap();
        assert_eq!(report.change, Change::Compatible, "{report:#?}");
        assert!(
            report.compatible.iter().any(|c| c.contains("Line")),
            "{:#?}",
            report.compatible
        );
    }

    let plain = load_with("0.1.0", &api("plain_units"), &deps);
    let report = compare(&old, &plain).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(
        report.breaking.iter().any(|f| f.rule == Rule::Meaning),
        "{report:#?}"
    );

    let scaled = load_with("0.1.0", &api("scaled_units"), &deps);
    let report = compare(&old, &scaled).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert!(
        report.breaking.iter().any(|f| f.rule == Rule::Meaning),
        "{report:#?}"
    );
}
