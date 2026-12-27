//! The discovery types: the unique id's hash, the API hash bits and node info back from their bytes.

use ww_api::prelude::*;
use ww_chorus_api::{
    ApiHashBits, CanFrameId, GroupId, LongestWait, Membership, NodeInfo, NodeInfoOwned,
    PriorityWaits, PriorityWaitsOwned, Rank, UidHash, UniqueId, WaitBucket,
};
use ww_si::{Count, Micros};

#[test]
fn the_uid_hash_is_fnv1a_folded() {
    // FNV-1a 32 of 16 zero bytes is 0x6969_1905 (computed apart from this crate), folded 0x6969 ^ 0x1905
    assert_eq!(UniqueId([0; 16]).hash(), UidHash(0x6969 ^ 0x1905));
    assert_ne!(UniqueId([1; 16]).hash(), UniqueId([2; 16]).hash());
}

#[test]
fn api_hash_bits_take_the_first_two_bytes() {
    assert_eq!(ApiHashBits::of(&[0x34, 0x12, 0xff]), ApiHashBits(0x1234));
    assert_eq!(ApiHashBits::of(&[0x34]), ApiHashBits(0x0034));
    assert_eq!(ApiHashBits::of(&[]), ApiHashBits(0));
}

#[test]
fn a_unique_id_is_its_16_bytes() {
    let mut buf = [0u8; 32];
    let id = UniqueId(core::array::from_fn(|i| i as u8));
    assert_eq!(id.to_ww_bytes(&mut buf).unwrap(), &id.0);
}

#[test]
fn node_info_reads_back() {
    let groups = [
        Membership {
            group: GroupId(0),
            rank: Rank::new(3),
        },
        Membership {
            group: GroupId(2),
            rank: Rank::new(0),
        },
    ];
    let info = NodeInfo {
        unique_id: UniqueId([0xa5; 16]),
        api_hash: ww_api::ww_version::ApiHash::new(&[1, 2, 3, 4, 5, 6, 7, 8]),
        bus_wire: ww_api::ww_version::WireVersion::new(1, 2),
        firmware: ww_api::ww_version::Version::new(1, 4, 0),
        groups: RefVec::Slice { slice: &groups },
        serial: Some("1E0038000A50315448313520"),
    };
    let mut buf = [0u8; 128];
    let bytes = info.to_ww_bytes(&mut buf).unwrap().to_vec();
    assert_eq!(NodeInfo::from_ww_bytes(&bytes).unwrap(), info);
    let owned = NodeInfoOwned::from_ww_bytes_owned(&bytes).unwrap();
    assert_eq!(owned.unique_id, info.unique_id);
    assert_eq!(owned.groups, groups.to_vec());
    assert_eq!(owned.serial_text(), "1E0038000A50315448313520");
}

/// A node without a serial number, or with an empty one, shows its unique id.
#[test]
fn a_node_without_a_serial_shows_its_unique_id() {
    for serial in [None, Some("")] {
        let info = NodeInfo {
            unique_id: UniqueId([0xa5; 16]),
            api_hash: ww_api::ww_version::ApiHash::new(&[1, 2]),
            bus_wire: ww_api::ww_version::WireVersion::new(1, 0),
            firmware: ww_api::ww_version::Version::new(1, 4, 0),
            groups: RefVec::Slice { slice: &[] },
            serial,
        };
        let mut buf = [0u8; 64];
        let bytes = info.to_ww_bytes(&mut buf).unwrap();
        let owned = NodeInfoOwned::from_ww_bytes_owned(bytes).unwrap();
        assert_eq!(owned.serial.as_deref(), serial);
        assert_eq!(owned.serial_text(), "a5".repeat(16));
    }
}

#[test]
fn priority_waits_read_back() {
    let bucket = |from, frames| WaitBucket {
        from: Micros::new(UNib32(from)),
        frames: Count::new(UNib32(frames)),
    };
    let before = [bucket(0, 1200)];
    let in_controller = [bucket(0, 3), bucket(64, 1190), bucket(131_072, 7)];
    let id = CanFrameId::from_raw(0x16C0_2043);
    assert_eq!((id.0, id.to_raw()), ([0x16, 0xC0, 0x20, 0x43], 0x16C0_2043));
    let waits = PriorityWaits {
        started: Count::new(UNib32(1200)),
        never_sent: Count::new(UNib32(2)),
        events_lost: Count::new(UNib32(0)),
        longest: Some(LongestWait {
            id,
            before: Micros::new(UNib32(12)),
            in_controller: Micros::new(UNib32(200_000)),
        }),
        before: RefVec::Slice { slice: &before },
        in_controller: RefVec::Slice {
            slice: &in_controller,
        },
    };
    let mut buf = [0u8; 128];
    let bytes = waits.to_ww_bytes(&mut buf).unwrap().to_vec();
    assert_eq!(PriorityWaits::from_ww_bytes(&bytes).unwrap(), waits);
    let owned = PriorityWaitsOwned::from_ww_bytes_owned(&bytes).unwrap();
    assert_eq!(owned.in_controller, in_controller.to_vec());
    assert_eq!(owned.longest, waits.longest);
}
