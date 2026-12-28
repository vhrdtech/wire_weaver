//! `CHORUS`, the table `ww_codegen!(.., chorus = ..)` generates: roles found by their global ids wherever a board has
//! them, groups by their ids, sync points as the commits they are. `CHORUS_SCHEDULE`, the slots of its schedule.

use chorus::blocking_board::OwnedJointBoard;
use chorus::{joint_board::JointBoard, torso::Torso};
use ww_chorus::ww_chorus_api::Rank;
use ww_chorus::{GroupId, Groups, Table, schedule};
use ww_client_server::ResourceIndex;

const JOINT: u32 = 517;
const IMU: u32 = 518;

fn ids(path: &[ResourceIndex]) -> Vec<u32> {
    path.iter().map(|id| id.get().0).collect()
}

/// Each role's id, where it is, and the path and size of the values `WriteEach` takes.
type RoleFacts = (u32, Vec<u32>, Vec<(Vec<u32>, u16)>);

fn roles(table: &Table) -> Vec<RoleFacts> {
    let each = |role: &ww_chorus::Role| role.each.iter().map(|e| (ids(e.path), e.size)).collect();
    let roles = table.roles.iter();
    roles.map(|r| (r.gid.id.0, ids(r.base), each(r))).collect()
}

#[test]
fn a_role_is_found_where_the_board_has_it() {
    let torque_and_max = vec![(vec![0], 2), (vec![3, 0], 2)];
    let joint = [(JOINT, vec![2], torque_and_max)];
    assert_eq!(roles(JointBoard::CHORUS), joint);
    // owned values change nothing in it
    assert_eq!(roles(OwnedJointBoard::CHORUS), joint);
    assert_eq!(roles(Torso::CHORUS), [(IMU, vec![1, 0], vec![])]);
}

#[test]
fn a_sync_point_is_the_commits_of_its_items() {
    let commits = |table: &Table| -> Vec<Vec<Vec<u32>>> {
        let points = table.sync_points.iter();
        points
            .map(|point| point.iter().map(|path| ids(path)).collect())
            .collect()
    };
    assert_eq!(
        commits(JointBoard::CHORUS),
        [vec![vec![2, 0], vec![2, 3, 0]]]
    );
    // the torso serves no role of the sync point, which keeps its place in the list
    assert_eq!(commits(Torso::CHORUS), [Vec::<Vec<u32>>::new()]);
}

#[test]
fn every_group_has_its_id_on_every_board() {
    for table in [JointBoard::CHORUS, Torso::CHORUS] {
        let groups = table.groups.iter().map(|g| (g.gid.id.0, g.members));
        let expected = [(JOINT, 3), (JOINT, 3), (JOINT, 3), (JOINT, 3), (JOINT, 2)];
        assert!(groups.eq(expected), "{:?}", table.groups);
    }
    const SECOND_LEG: GroupId = Torso::CHORUS_LEG.at(1);
    assert_eq!(SECOND_LEG, GroupId(1));
    let spine = Groups {
        first: GroupId(4),
        count: 1,
    };
    assert_eq!(JointBoard::CHORUS_SPINE, spine);
}

#[test]
fn every_board_has_the_same_slots() {
    let table = JointBoard::CHORUS_SCHEDULE;
    assert_eq!(table, Torso::CHORUS_SCHEDULE);
    assert_eq!(table, OwnedJointBoard::CHORUS_SCHEDULE);
    const HASH: ww_chorus::ww_chorus_api::ScheduleHash = schedule::hash(Torso::CHORUS_SCHEDULE);
    assert_eq!(schedule::hash(table), HASH);

    // an angle is a frame of 6 bytes, 159 µs, in a slot of 231 µs; the first starts when the bus is quiet
    let starts = table.slots.iter().map(|slot| slot.start.get());
    assert!(starts.eq((0..14).map(|n| 661 + 231 * n)), "{table:?}");
    // the second joint of the spine is the last one
    let of_spine: Vec<_> = schedule::slots_of(table, GroupId(4), Rank::new(1)).collect();
    assert_eq!(of_spine, [&table.slots[13]]);
}
