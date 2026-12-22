//! The bus API of `Robot` as the walker reads it, and the consts `#[chorus_bus]` gives the root.

use chorus_bus_api::{IMU_COMPACT_GID, JOINT_COMPACT_GID, ROBOT_WIRE_VERSION};
use std::path::Path;
use ww_api::ww_version::{CompactVersion, WireVersion};

#[test]
fn roles_are_named_by_their_global_ids() {
    let id = |version: Option<CompactVersion>| version.expect("a role has a ww_global id").gid.id.0;
    assert_eq!(id(JOINT_COMPACT_GID), 517);
    assert_eq!(id(IMU_COMPACT_GID), 518);
    assert_eq!(ROBOT_WIRE_VERSION, WireVersion::new(1, 0));
}

#[test]
fn bus_api_lists_groups_sync_points_and_liveliness() {
    let bundle = wire_weaver_core::load_crate(Path::new(env!("CARGO_MANIFEST_DIR")))
        .expect("the crate's API loads");
    let bus = bundle.bus.expect("Robot is a #[chorus_bus]");
    let groups: Vec<_> = bus
        .groups
        .iter()
        .map(|g| (g.ident.as_str(), g.count.0, g.members.0))
        .collect();
    assert_eq!(groups, [("leg", 4, 3), ("spine", 1, 2)]);
    assert_eq!(bus.first_group_ids(), [0, 4]);
    assert_eq!(bus.sync_points.len(), 1);
    let step = &bus.sync_points[0];
    assert_eq!(step.ident, "step");
    let paths: Vec<Vec<u32>> = step
        .staged
        .iter()
        .map(|s| s.path.iter().map(|i| i.0).collect())
        .collect();
    assert_eq!(paths, [vec![0], vec![3, 0]]);
    let [imu] = bus.liveliness() else {
        panic!("one role publishes within a period");
    };
    assert_eq!((imu.role.0, imu.within.get()), (1, 100_000));
    assert_eq!(imu.docs, "The balance loop needs a fresh tilt.");
}
