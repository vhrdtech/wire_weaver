//! The messages the tests send.

use chorus_bus_api::JointTorque;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus::{ChorusMessage, ChorusTarget, SyncPointIndex, SyncSeq};
use ww_client_server::ResourceIndex;
use ww_si::origins::UnixMicros;
use ww_version::GlobalTypeId;

pub const JOINT: GlobalTypeId = GlobalTypeId::new(517);
pub const IMU: GlobalTypeId = GlobalTypeId::new(518);

/// The item of a trait, whatever its path in a board's API.
pub fn item(trait_gid: GlobalTypeId, item: u32) -> ChorusTarget<'static> {
    ChorusTarget::Item {
        trait_gid,
        item: ResourceIndex::new(UNib32(item)),
    }
}

/// The item of the trait of the group a message is sent to.
pub fn group_item(item: u32) -> ChorusTarget<'static> {
    ChorusTarget::GroupItem(ResourceIndex::new(UNib32(item)))
}

pub fn read(seq: u32, target: ChorusTarget<'_>) -> ChorusMessage<'_> {
    let seq = UNib32(seq);
    ChorusMessage::Read { seq, target }
}

pub fn write<'a>(seq: u32, target: ChorusTarget<'a>, data: &'a [u8]) -> ChorusMessage<'a> {
    ChorusMessage::Write {
        seq: UNib32(seq),
        target,
        data: TailBytes(data),
    }
}

pub fn write_each<'a>(seq: u32, target: ChorusTarget<'a>, values: &'a [u8]) -> ChorusMessage<'a> {
    ChorusMessage::WriteEach {
        seq: UNib32(seq),
        target,
        values: TailBytes(values),
    }
}

pub fn freeze(seq: u32) -> ChorusMessage<'static> {
    ChorusMessage::Call {
        seq: UNib32(seq),
        target: item(JOINT, 2),
        args: TailBytes(&[]),
    }
}

pub fn step(seq: u32, n: u8) -> ChorusMessage<'static> {
    ChorusMessage::Sync {
        seq: UNib32(seq),
        point: SyncPointIndex::new(UNib32(0)),
        n: SyncSeq::new(n),
    }
}

pub fn at<'i>(seq: u32, t: u64, inner: &'i ChorusMessage<'i>) -> ChorusMessage<'i> {
    ChorusMessage::At {
        seq: UNib32(seq),
        t: UnixMicros::from_raw(t),
        inner: RefBox::new(inner),
    }
}

/// `values` one after another, as a `WriteEach` has them.
pub fn torques(values: &[i16]) -> Vec<u8> {
    let bytes = values.iter().flat_map(|value| {
        let mut buf = [0; 4];
        JointTorque::new(*value)
            .to_ww_bytes(&mut buf)
            .unwrap()
            .to_vec()
    });
    bytes.collect()
}
