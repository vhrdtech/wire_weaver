//! A bus API (`#[chorus_bus]`, CBUS-1): the walker reads its groups, sync points and liveliness and refuses what a
//! bus can't address; the checker lets new groups and sync points be appended and breaks on any other change of them,
//! since the wire names them by position. Liveliness is not on the wire: its changes are compatible. A schedule's
//! changes break: every node computes the slots from its own version.

use super::*;

/// The role traits, in a crate whose traits have ids in the `ww_global` ledger (517 `Joint`, 518 `Imu`). `Limits`
/// has none: it is no role, only a level inside one.
const ROLES: &str = r#"
    use ww_api::prelude::*;

    #[ww_trait]
    #[effect(edit)]
    pub trait Joint {
        #[staged]
        property!(rw torque: i16);
        property!(ro angle: i16);
        fn freeze();
        ww_impl!(limits: Limits);
        property!(rw stiffness: i16);
    }

    #[ww_trait]
    #[effect(edit)]
    pub trait Limits {
        #[staged]
        property!(rw max: i16);
    }

    #[ww_trait]
    #[effect(read)]
    pub trait Imu {
        property!(ro tilt: i16);
    }
"#;

fn deps() -> String {
    dep_crate("chorus_bus_api", ROLES).0
}

/// A bus API with roles `joint` and `imu` and `items` after them.
fn bus(items: &str) -> String {
    format!(
        r#"
    use chorus_bus_api::{{Imu, Joint, Limits}};

    #[chorus_bus(wire = "w1.0")]
    #[effect(edit)]
    pub trait Robot {{
        ww_impl!(joint: Joint);
        ww_impl!(imu: Imu);
        {items}
    }}
"#
    )
}

const BASE: &str = "
    /// The legs.
    group!(leg[4]: Joint, members = 3);
    sync!(step: joint.torque, joint.limits.max);
";

fn load_bus(items: &str) -> ApiBundleOwned {
    load_with("0.1.0", &bus(items), &deps())
}

fn refused(items: &str) -> String {
    match try_load_with_notes("0.1.0", &bus(items), &deps()) {
        Ok(_) => panic!("loaded: {items}"),
        Err(e) => e,
    }
}

#[test]
fn bus_api_is_read_from_the_root() {
    let bundle = load_bus(&format!(
        "{BASE}\n group!(spine: Joint, members = 2);\n sync!(tick);"
    ));
    let bus = bundle
        .bus
        .as_ref()
        .expect("a #[chorus_bus] root has a bus API");
    let joint = bundle
        .root
        .items
        .iter()
        .find(|i| i.ident == "Robot")
        .unwrap();
    assert!(matches!(joint.kind, ApiItemKindOwned::Trait { .. }));
    let groups: Vec<_> = bus
        .groups
        .iter()
        .map(|g| {
            (
                g.ident.as_str(),
                g.role.0,
                g.count.0,
                g.members.0,
                g.docs.as_str(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [("leg", 0, 4, 3, "The legs."), ("spine", 0, 1, 2, "")]
    );
    assert_eq!(bus.first_group_ids(), [0, 4]);
    assert_eq!(bus.group_ids_used(), 5);
    let points: Vec<_> = bus
        .sync_points
        .iter()
        .map(|p| {
            let staged: Vec<_> = p
                .staged
                .iter()
                .map(|s| (s.role.0, s.path.iter().map(|i| i.0).collect::<Vec<_>>()))
                .collect();
            (p.ident.as_str(), staged)
        })
        .collect();
    assert_eq!(
        points,
        [
            ("step", vec![(0, vec![0]), (0, vec![3, 0])]),
            ("tick", vec![])
        ]
    );
}

#[test]
fn ww_api_root_has_no_bus_api() {
    let bundle = load(
        "0.1.0",
        r#"
        #[ww_api_root(wire = "w1.0")]
        #[effect(read)]
        pub trait Api { fn read() -> u32; }
    "#,
    );
    assert!(bundle.bus.is_none());
}

#[test]
fn walker_refuses_what_a_bus_cant_address() {
    for (items, expected) in [
        (
            "group!(leg: Limits, members = 1);",
            "`Limits` is not the trait of a role",
        ),
        ("group!(leg: Joint, members = 0);", "at least one member"),
        ("group!(leg[0]: Joint, members = 1);", "at least one member"),
        (
            "group!(a[16]: Joint, members = 1); group!(b[15]: Imu, members = 1);",
            "31 groups",
        ),
        (
            "group!(leg: Joint, members = 1); sync!(leg);",
            "`leg` is declared twice",
        ),
        ("sync!(step: arm.torque);", "`arm` is not a role"),
        ("sync!(step: joint);", "a staged item is a property in it"),
        (
            "sync!(step: joint.speed);",
            "trait `Joint` has no item `speed`",
        ),
        ("sync!(step: joint.angle);", "no one writes"),
        (
            "sync!(step: joint.stiffness);",
            "mark the property `#[staged]`",
        ),
        ("sync!(step: joint.freeze);", "is not a property"),
        (
            "sync!(step: joint.torque, joint.torque);",
            "stages `joint.torque` twice",
        ),
        (
            "ww_impl!(limits: Limits);",
            "trait `Limits` has no `ww_global` id",
        ),
        ("ww_impl!(other: Joint);", "are the same trait `Joint`"),
        ("liveliness!(arm, within = 20 ms);", "`arm` is not a role"),
        ("liveliness!(joint, within = 0 ms);", "longer than 0"),
        ("liveliness!(joint, within = 20 min);", "`min` is no unit"),
        ("liveliness!(joint, within = 5000 s);", "4294 s at most"),
        ("liveliness!(joint, every = 20 ms);", "expected `within ="),
        (
            "liveliness!(joint, within = 20 ms); liveliness!(joint, within = 30 ms);",
            "the liveliness of `joint` is declared twice",
        ),
    ] {
        let e = refused(items);
        assert!(e.contains(expected), "{items}: {e}");
    }
    let e = match try_load_with_notes(
        "0.1.0",
        r#"
        #[ww_api_root(wire = "w1.0")]
        #[effect(read)]
        pub trait Api { sync!(tick); }
    "#,
        "",
    ) {
        Ok(_) => panic!("sync! loaded in a #[ww_api_root]"),
        Err(e) => e,
    };
    assert!(e.contains("sync! is an item of a bus API"), "{e}");
}

#[test]
fn liveliness_is_read_by_role() {
    let bus = |items: &str| load_bus(items).bus.expect("a bus API");
    let periods = |items: &str| -> Vec<(u32, u32, String)> {
        let bus = bus(items);
        let entries = bus.liveliness().iter();
        entries
            .map(|e| (e.role.0, e.within.get(), e.docs.clone()))
            .collect()
    };
    let read = periods(
        "/// Every control step.
        liveliness!(joint, within = 20 ms);
        liveliness!(imu, within = 1500us);",
    );
    let expected = [(0, 20_000, "Every control step."), (1, 1_500, "")];
    assert_eq!(read, expected.map(|(r, w, docs)| (r, w, docs.to_owned())));
    assert_eq!(
        periods("liveliness!(imu, within = 2 s);"),
        [(1, 2_000_000, String::new())]
    );
    assert_eq!(bus(BASE).liveliness, None);
}

#[test]
fn changed_liveliness_is_compatible_and_named() {
    let old = load_bus("liveliness!(joint, within = 20 ms);");
    for (items, message) in [
        (
            "liveliness!(joint, within = 50 ms);",
            "liveliness of role (item id) 0: within 20000 µs -> 50000 µs",
        ),
        ("", "liveliness of role (item id) 0 removed"),
        (
            "liveliness!(imu, within = 5 ms); liveliness!(joint, within = 20 ms);",
            "liveliness of role (item id) 1 declared: within 5000 µs",
        ),
    ] {
        let report = compare(&old, &load_bus(items)).unwrap();
        assert_eq!(report.change, Change::Compatible, "{items}: {report:#?}");
        assert_eq!(report.compatible, [message], "{items}");
    }
}

#[test]
fn appended_groups_and_sync_points_are_compatible() {
    let old = load_bus(BASE);
    let new = load_bus(&format!(
        "{BASE}\n group!(spine: Joint, members = 2);\n sync!(tick);"
    ));
    let report = compare(&old, &new).unwrap();
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    assert_eq!(
        report.compatible,
        ["bus group `spine` added", "sync point `tick` added"]
    );
    let report = compare(&old, &old).unwrap();
    assert_eq!(report.change, Change::None, "{report:#?}");
}

#[test]
fn declaring_a_bus_is_compatible_removing_it_breaks() {
    let empty = load_bus("");
    let with = load_bus(BASE);
    let report = compare(&with, &with).unwrap();
    assert!(report.compatible.is_empty(), "{report:#?}");
    // a #[chorus_bus] root without groups or sync points still has a bus API, an empty one
    assert!(empty.bus.is_some());
    let root = |bus: bool| {
        let mut bundle = with.clone();
        if !bus {
            bundle.bus = None;
        }
        bundle
    };
    let report = compare(&root(false), &root(true)).unwrap();
    assert_eq!(report.compatible, ["bus API declared"]);
    let report = compare(&root(true), &root(false)).unwrap();
    assert_eq!(report.change, Change::Breaking, "{report:#?}");
    assert_eq!(report.breaking[0].rule, Rule::Bus);
}

#[test]
fn changed_groups_and_sync_points_break() {
    let old = load_bus(BASE);
    for (items, rule, message) in [
        (
            "group!(leg[4]: Imu, members = 3); sync!(step: joint.torque, joint.limits.max);",
            Rule::Bus,
            "bus group `leg`: role (item id) 0 -> 1",
        ),
        (
            "group!(leg[2]: Joint, members = 3); sync!(step: joint.torque, joint.limits.max);",
            Rule::Bus,
            "bus group `leg`: count 4 -> 2",
        ),
        (
            "group!(leg[4]: Joint, members = 2); sync!(step: joint.torque, joint.limits.max);",
            Rule::Bus,
            "bus group `leg`: members 3 -> 2",
        ),
        (
            "group!(limb[4]: Joint, members = 3); sync!(step: joint.torque, joint.limits.max);",
            Rule::Renamed,
            "bus group `leg` renamed to `limb`",
        ),
        (
            "sync!(step: joint.torque, joint.limits.max);",
            Rule::Bus,
            "bus group `leg` removed",
        ),
        (
            "group!(leg[4]: Joint, members = 3);",
            Rule::Bus,
            "sync point `step` removed",
        ),
        (
            "group!(leg[4]: Joint, members = 3); sync!(step: joint.torque);",
            Rule::Bus,
            "sync point `step`: staged items changed",
        ),
        (
            "group!(leg[4]: Joint, members = 3); sync!(stride: joint.torque, joint.limits.max);",
            Rule::Renamed,
            "sync point `step` renamed to `stride`",
        ),
    ] {
        let report = compare(&old, &load_bus(items)).unwrap();
        assert_eq!(report.change, Change::Breaking, "{items}: {report:#?}");
        let found: Vec<_> = report
            .breaking
            .iter()
            .map(|f| (f.rule, f.message.as_str()))
            .collect();
        assert_eq!(found, [(rule, message)], "{items}");
    }
}

/// The roles of a bus with a schedule: values of 4 bytes, and what a slot can't carry.
const SCHEDULED_ROLES: &str = r#"
    use ww_api::prelude::*;

    #[ww_trait]
    #[effect(edit)]
    pub trait Joint {
        property!(rw torque: i32);
        property!(ro angle: i32);
        property!(wo target: i32);
        const RATIO: i32;
        property!(ro name: &'i str);
        property!(ro samples: [u8; 100]);
        fn freeze();
        ww_impl!(limits: Limits);
    }

    #[ww_trait]
    #[effect(edit)]
    pub trait Limits {
        // with its path, an i32 is one byte too long for a classic frame
        property!(rw max: i16);
    }

    #[ww_trait]
    #[effect(read)]
    pub trait Imu {
        property!(ro tilt: i32);
    }
"#;

fn load_scheduled(items: &str) -> Result<(ApiBundleOwned, wire_weaver_core::SourceNotes), String> {
    let deps = dep_crate("chorus_bus_api", SCHEDULED_ROLES).0;
    let groups = "
    group!(leg[4]: Joint, members = 3);
    group!(spine: Joint, members = 2);";
    try_load_with_notes("0.1.0", &bus(&format!("{groups}\n{items}")), &deps)
}

/// The robot of the design: the tilt first, then all angles.
const CONTROL: &str = "group!(head: Imu, members = 1);
    /// The control cycle.
    schedule!(control, every = 10 ms, at_least = 500 kbit/s / 2 Mbit/s, head.tilt, leg.angle, spine.angle);";

#[test]
fn a_schedule_gives_each_member_its_slot() {
    let (bundle, notes) = load_scheduled(CONTROL).expect("the bus loads");
    let bus = bundle.bus.as_ref().expect("a bus API");
    let schedule = bus.schedule.as_ref().expect("a schedule");
    assert_eq!(
        (schedule.ident.as_str(), schedule.docs.as_str()),
        ("control", "The control cycle.")
    );
    // a snapshot leaves the roles' definitions to their own crate
    let all = &notes.definitions;
    let root = all.root.items.iter().find(|i| i.ident == "Robot");
    let roles = root
        .and_then(|root| root.get_as_level(all).ok())
        .expect("the bus API's root");
    let plan = ww_self::bus_schedule::BusPlan::new(all, &roles.items, bus)
        .expect("a plan")
        .expect("a schedule");
    let names: Vec<_> = plan.items.iter().map(|item| item.name.as_str()).collect();
    assert_eq!(names, ["head.tilt", "leg.angle", "spine.angle"]);
    plan.with_table(|table| {
        let slots: Vec<_> = table.slots.iter().collect();
        assert_eq!(slots.len(), 15);
        // 8 bytes take 169 µs, a slot 241 µs
        assert!(slots.iter().all(|slot| slot.frame_len.get() == 8));
        assert_eq!(table.hold().get(), 472);
        let starts = slots.iter().map(|slot| slot.start.get());
        assert!(starts.eq((0..15).map(|n| 472 + 241 * n)), "{table:?}");
        assert_eq!(table.slots_end.get(), 472 + 3615);
        assert_eq!(table.reserve().get(), 452);
        let used = table.hold().get() + 3615 + table.reserve().get();
        assert_eq!(table.free().get(), 10_000 - used);
    })
    .expect("a table");
}

#[test]
fn walker_reads_the_forms_of_a_schedule() {
    let schedule = |items: &str| {
        let (bundle, _) = load_scheduled(items).unwrap_or_else(|e| panic!("{items}: {e}"));
        let bus = bundle.bus.expect("a bus API");
        bus.schedule.expect("a schedule")
    };
    let classic =
        schedule("schedule!(c, every = 20ms, at_least = 1 Mbit/s, keep leg.limits.max,);");
    assert_eq!((classic.every.get(), classic.data), (20_000, None));
    assert_eq!(classic.nominal.get(), 1_000_000);
    let [item] = classic.items.as_slice() else {
        panic!("one item");
    };
    let path: Vec<_> = item.path.iter().map(|id| id.0).collect();
    assert_eq!((item.group.0, path, item.keep), (0, vec![7, 0], true));
    // a group may stand behind the schedule that names it
    let late = schedule(
        "schedule!(c, every = 10 ms, at_least = 500 kbit/s, late.tilt); group!(late: Imu, members = 1);",
    );
    assert_eq!(late.items[0].group.0, 2);
}

#[test]
fn walker_refuses_a_schedule_no_table_can_be_made_of() {
    let fd = "at_least = 500 kbit/s / 2 Mbit/s";
    for (args, expected) in [
        // 1. everything fits into the period
        (
            format!("every = 4 ms, {fd}, leg.angle, spine.angle"),
            "period",
        ),
        // 2. a value fits into one frame and has a fixed size
        (format!("every = 10 ms, {fd}, leg.samples"), "`leg.samples`"),
        (format!("every = 10 ms, {fd}, leg.name"), "no fixed size"),
        // 3. nodes publish the item, once, in the slots of a group
        (
            format!("every = 10 ms, {fd}, leg.freeze"),
            "is not a property",
        ),
        (
            format!("every = 10 ms, {fd}, leg.limits"),
            "is not a property",
        ),
        (
            format!("every = 10 ms, {fd}, leg.target"),
            "is only written",
        ),
        (format!("every = 10 ms, {fd}, leg.RATIO"), "never changes"),
        (
            format!("every = 10 ms, {fd}, leg.speed"),
            "has no item `speed`",
        ),
        (format!("every = 10 ms, {fd}, leg"), "is a group"),
        (
            format!("every = 10 ms, {fd}, leg.angle, leg.angle"),
            "listed twice",
        ),
        (
            format!("every = 10 ms, {fd}, imu.tilt"),
            "role `imu` has no group",
        ),
        (
            format!("every = 10 ms, {fd}, joint.angle"),
            "name a group of it, `leg` or `spine`",
        ),
        (
            format!("every = 10 ms, {fd}, arm.angle"),
            "`arm` is not a group",
        ),
        (format!("every = 10 ms, {fd}"), "schedule `control`"),
        // 4. the period is between 1 ms and 1 s
        (format!("every = 999 us, {fd}, spine.angle"), "period"),
        (format!("every = 1001 ms, {fd}, spine.angle"), "period"),
        // what the macro can't read
        (
            format!("within = 10 ms, {fd}, leg.angle"),
            "expected `every = 10 ms`",
        ),
        (
            format!("every = 10 min, {fd}, leg.angle"),
            "`min` is no unit",
        ),
        (
            "every = 10 ms, at_least = 500 baud, leg.angle".to_owned(),
            "no unit of a bit rate",
        ),
        (
            format!("every = 10 ms, {fd}, hold leg.angle"),
            "`keep group.item`",
        ),
    ] {
        let items = format!("schedule!(control, {args});");
        let refused = match load_scheduled(&items) {
            Ok(_) => panic!("loaded: {items}"),
            Err(e) => e,
        };
        assert!(refused.contains(expected), "{items}: {refused}");
    }
    let one = format!("schedule!(a, every = 10 ms, {fd}, leg.angle);");
    let two = format!("{one} schedule!(b, every = 10 ms, {fd}, spine.angle);");
    let Err(refused) = load_scheduled(&two) else {
        panic!("two schedules loaded");
    };
    assert!(refused.contains("a bus has one schedule"), "{refused}");
}

#[test]
fn a_changed_schedule_breaks() {
    let load = |schedule: &str| {
        let items = format!("group!(head: Imu, members = 1); {schedule}");
        let (bundle, _) = load_scheduled(&items).unwrap_or_else(|e| panic!("{items}: {e}"));
        bundle
    };
    let fd = "at_least = 500 kbit/s / 2 Mbit/s";
    let base = format!("schedule!(control, every = 10 ms, {fd}, head.tilt, leg.angle);");
    let old = load(&base);
    let documented = load(&format!("/// The cycle.\n{base}"));
    let report = compare(&old, &documented).unwrap();
    assert_eq!(report.change, Change::Compatible, "{report:#?}");
    let changed = "bus schedule `control`: items changed";
    for (new, rule, message) in [
        (
            format!("schedule!(control, every = 20 ms, {fd}, head.tilt, leg.angle);"),
            Rule::Bus,
            "bus schedule `control`: every 10000 µs -> 20000 µs",
        ),
        (
            "schedule!(control, every = 10 ms, at_least = 500 kbit/s / 4 Mbit/s, head.tilt, leg.angle);"
                .to_owned(),
            Rule::Bus,
            "bus schedule `control`: bit rates changed",
        ),
        (
            format!("schedule!(control, every = 10 ms, {fd}, leg.angle, head.tilt);"),
            Rule::Bus,
            changed,
        ),
        (
            format!("schedule!(control, every = 10 ms, {fd}, head.tilt, leg.angle, spine.angle);"),
            Rule::Bus,
            changed,
        ),
        (
            format!("schedule!(control, every = 10 ms, {fd}, head.tilt, leg.torque);"),
            Rule::Bus,
            changed,
        ),
        (
            format!("schedule!(control, every = 10 ms, {fd}, head.tilt, keep leg.angle);"),
            Rule::Bus,
            changed,
        ),
        (
            format!("schedule!(step, every = 10 ms, {fd}, head.tilt, leg.angle);"),
            Rule::Renamed,
            "bus schedule `control` renamed to `step`",
        ),
        (String::new(), Rule::Bus, "bus schedule `control` removed"),
    ] {
        let report = compare(&old, &load(&new)).unwrap();
        assert_eq!(report.change, Change::Breaking, "{new}: {report:#?}");
        let found: Vec<_> = report
            .breaking
            .iter()
            .map(|f| (f.rule, f.message.as_str()))
            .collect();
        assert_eq!(found, [(rule, message)], "{new}");
    }
    let report = compare(&load(""), &old).unwrap();
    assert_eq!(report.breaking[0].message, "bus schedule `control` added");
}
