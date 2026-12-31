//! The bytes of the story 22 messages: trait id 50 stands for a joint trait with a low `ww_global` id.

use wire_weaver::shrink_wrap::{RefBox, RefVec, UNib32, prelude::*, tail_bytes::TailBytes};
use ww_chorus::{ChorusError, ChorusMessage, ChorusTarget, SyncPointIndex, SyncSeq};
use ww_client_server::{Error, ResourceIndex, resource_path};
use ww_version::GlobalTypeId;

/// The payload of one classic CAN frame.
const CAN_PAYLOAD_MAX: usize = 8;

const JOINT: u32 = 50;

fn joint_item(item: u32) -> ChorusTarget<'static> {
    ChorusTarget::Item {
        trait_gid: GlobalTypeId::new(JOINT),
        item: ResourceIndex::new(UNib32(item)),
    }
}

fn bytes_of(message: &ChorusMessage<'_>) -> Vec<u8> {
    let mut buf = [0u8; 64];
    message.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// The bytes of `message` are `expected`, read back to the same message.
fn check(message: ChorusMessage<'_>, expected: &[u8]) {
    let bytes = bytes_of(&message);
    assert_eq!(bytes, expected, "{message:?}");
    let back = ChorusMessage::from_ww_bytes(&bytes).unwrap();
    assert_eq!(bytes_of(&back), expected, "{back:?}");
}

fn check_one_frame(message: ChorusMessage<'_>, expected: &[u8]) {
    assert!(expected.len() <= CAN_PAYLOAD_MAX, "{} B", expected.len());
    check(message, expected);
}

#[test]
fn freeze_to_all() {
    let freeze = ChorusMessage::Call {
        seq: UNib32(0),
        target: joint_item(0),
        args: TailBytes(&[]),
    };
    check_one_frame(freeze, &[0x00, 0x1a, 0x60]);
}

#[test]
fn trait_ids_up_to_63_take_one_byte() {
    let freeze = |gid| ChorusMessage::Call {
        seq: UNib32(0),
        target: ChorusTarget::Item {
            trait_gid: GlobalTypeId::new(gid),
            item: ResourceIndex::new(UNib32(0)),
        },
        args: TailBytes(&[]),
    };
    assert_eq!(bytes_of(&freeze(7)).len(), 3);
    assert_eq!(bytes_of(&freeze(63)).len(), 3);
    assert_eq!(bytes_of(&freeze(517)).len(), 4);
}

#[test]
fn torques_to_one_leg() {
    let torques = ChorusMessage::WriteEach {
        seq: UNib32(0),
        target: ChorusTarget::GroupItem(ResourceIndex::new(UNib32(1))),
        values: TailBytes(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06]),
    };
    check_one_frame(torques, &[0x30, 0x01, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
}

#[test]
fn torques_to_all_joints() {
    let torques = ChorusMessage::WriteEach {
        seq: UNib32(0),
        target: joint_item(1),
        values: TailBytes(&[0; 24]),
    };
    let mut expected = vec![0x30, 0x1a, 0x61];
    expected.extend([0; 24]);
    check(torques, &expected);
}

#[test]
fn sync() {
    let sync = ChorusMessage::Sync {
        seq: UNib32(0),
        point: SyncPointIndex::new(UNib32(0)),
        n: SyncSeq::new(5),
    };
    check_one_frame(sync, &[0x40, 0x00, 0x05]);
}

#[test]
fn temperature_roll_call() {
    let read = ChorusMessage::Read {
        seq: UNib32(5),
        target: joint_item(3),
    };
    check_one_frame(read, &[0x15, 0x1a, 0x63]);
    // a `Point<Celsius, Fixed<Kelvin, Centi, i16>>` from each joint
    let reply = ChorusMessage::Value {
        seq: UNib32(5),
        data: TailBytes(&[0x12, 0x34]),
    };
    check_one_frame(reply, &[0x85, 0x12, 0x34]);
}

#[test]
fn replies() {
    let unit = ChorusMessage::Value {
        seq: UNib32(5),
        data: TailBytes(&[]),
    };
    check_one_frame(unit, &[0x85]);
    let not_here = ChorusMessage::Refused {
        seq: UNib32(5),
        error: ChorusError::TraitNotHere,
    };
    check_one_frame(not_here, &[0x95, 0x10]);
    let failed = ChorusMessage::Refused {
        seq: UNib32(5),
        error: ChorusError::Request(Error::not_supported(3)),
    };
    check_one_frame(failed, &[0x95, 0x03, 0x00, 0x01]);
}

#[test]
fn call_one_node() {
    let call = ChorusMessage::Call {
        seq: UNib32(5),
        target: joint_item(4),
        args: TailBytes(&[0xaa, 0xbb]),
    };
    check_one_frame(call, &[0x05, 0x1a, 0x64, 0xaa, 0xbb]);
}

#[test]
fn joint_state_published() {
    let state = ChorusMessage::Publish {
        trait_gid: GlobalTypeId::new(JOINT),
        item: ResourceIndex::new(UNib32(3)),
        data: TailBytes(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06]),
    };
    check_one_frame(state, &[0x6a, 0x63, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
}

#[test]
fn deeper_items_carry_their_path_length() {
    let path = resource_path([2, 1]);
    let call = ChorusMessage::Call {
        seq: UNib32(5),
        target: ChorusTarget::Path {
            trait_gid: GlobalTypeId::new(JOINT),
            path: RefVec::Slice { slice: &path },
        },
        args: TailBytes(&[]),
    };
    check_one_frame(call, &[0x05, 0x3a, 0x62, 0x10, 0x02]);
    let state = ChorusMessage::PublishPath {
        trait_gid: GlobalTypeId::new(JOINT),
        path: RefVec::Slice { slice: &path },
        data: TailBytes(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06]),
    };
    check(
        state,
        &[0x7a, 0x62, 0x10, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x02],
    );
}

#[test]
fn freeze_at_a_shared_time() {
    let freeze = ChorusMessage::Call {
        seq: UNib32(0),
        target: joint_item(0),
        args: TailBytes(&[]),
    };
    let at = ChorusMessage::At {
        seq: UNib32(0),
        t: ww_si::origins::UnixMicros::from_raw(1_000_000),
        inner: RefBox::new(&freeze),
    };
    let time = [0x40, 0x42, 0x0f, 0, 0, 0, 0, 0];
    let bytes = [&[0x50][..], &time, &[0x00, 0x1a, 0x60, 0x03]].concat();
    check(at, &bytes);
}
