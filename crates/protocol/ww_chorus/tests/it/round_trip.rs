//! Each kind of message read back from its bytes, in borrowed and owned form.

use wire_weaver::shrink_wrap::{RefBox, UNib32, prelude::*, tail_bytes::TailBytes};
use ww_chorus::{
    ChorusError, ChorusMessage, ChorusMessageOwned, ChorusTarget, SyncPointIndex, SyncSeq,
};
use ww_client_server::ResourceIndex;
use ww_version::GlobalTypeId;

fn to_bytes(message: &ChorusMessage<'_>) -> Vec<u8> {
    let mut buf = [0u8; 64];
    message.to_ww_bytes(&mut buf).unwrap().to_vec()
}

#[test]
fn write_to_a_group_reads_back() {
    let write = ChorusMessage::Write {
        seq: UNib32(9),
        target: ChorusTarget::GroupItem(ResourceIndex::new(UNib32(2))),
        data: TailBytes(&[0x10, 0x20]),
    };
    let bytes = to_bytes(&write);
    let ChorusMessage::Write { seq, target, data } = ChorusMessage::from_ww_bytes(&bytes).unwrap()
    else {
        panic!("not a write");
    };
    assert_eq!(seq, UNib32(9));
    assert!(matches!(target, ChorusTarget::GroupItem(i) if i == ResourceIndex::new(UNib32(2))));
    assert_eq!(data.0, &[0x10, 0x20]);
}

#[test]
fn sync_reads_back() {
    let sync = ChorusMessage::Sync {
        seq: UNib32(3),
        point: SyncPointIndex::new(UNib32(2)),
        n: SyncSeq::new(255),
    };
    let bytes = to_bytes(&sync);
    let ChorusMessage::Sync { seq, point, n } = ChorusMessage::from_ww_bytes(&bytes).unwrap()
    else {
        panic!("not a sync");
    };
    assert_eq!(seq, UNib32(3));
    assert_eq!(point, SyncPointIndex::new(UNib32(2)));
    assert_eq!(n, SyncSeq::new(255));
}

#[test]
fn timed_request_reads_back() {
    let inner = ChorusMessage::Read {
        seq: UNib32(4),
        target: ChorusTarget::Item {
            trait_gid: GlobalTypeId::new(50),
            item: ResourceIndex::new(UNib32(3)),
        },
    };
    let at = ChorusMessage::At {
        seq: UNib32(1),
        t: ww_si::origins::UnixMicros::from_raw(2_500_000),
        inner: RefBox::new(&inner),
    };
    let bytes = to_bytes(&at);
    let ChorusMessage::At { seq, inner, .. } = ChorusMessage::from_ww_bytes(&bytes).unwrap() else {
        panic!("not timed");
    };
    assert_eq!(seq, UNib32(1));
    let inner = inner.read().unwrap();
    assert_eq!(inner.seq(), Some(UNib32(4)));
    assert!(inner.is_request());
}

#[test]
fn owned_form_has_the_same_bytes() {
    let refused = ChorusMessage::Refused {
        seq: UNib32(6),
        error: ChorusError::ClockNotLocked,
    };
    let bytes = to_bytes(&refused);
    let owned = ChorusMessageOwned::from_ww_bytes_owned(&bytes).unwrap();
    assert_eq!(owned.to_ww_bytes_owned().unwrap(), bytes);
}

#[test]
fn kinds_tell_requests_replies_and_publications_apart() {
    let read = ChorusMessage::Read {
        seq: UNib32(2),
        target: ChorusTarget::GroupItem(ResourceIndex::new(UNib32(0))),
    };
    assert!(read.is_request() && !read.is_reply());
    assert_eq!(read.seq(), Some(UNib32(2)));
    let value = ChorusMessage::Value {
        seq: UNib32(2),
        data: TailBytes(&[]),
    };
    assert!(value.is_reply() && !value.is_request());
    let publish = ChorusMessage::Publish {
        trait_gid: GlobalTypeId::new(50),
        item: ResourceIndex::new(UNib32(3)),
        data: TailBytes(&[1]),
    };
    assert!(!publish.is_request() && !publish.is_reply());
    assert_eq!(publish.seq(), None);
}

#[test]
fn a_newer_kind_reads_as_unknown() {
    let message = ChorusMessage::from_ww_bytes(&[0xe5, 0x00]).unwrap();
    assert!(matches!(message, ChorusMessage::Unknown(14)), "{message:?}");
    assert_eq!(message.seq(), None);
}

#[test]
fn a_newer_target_reads_as_unknown() {
    let message = ChorusMessage::from_ww_bytes(&[0x15, 0xc0]).unwrap();
    let ChorusMessage::Read { target, .. } = message else {
        panic!("not a read");
    };
    assert!(matches!(target, ChorusTarget::Unknown(12)), "{target:?}");
}

#[test]
fn a_heartbeat_fills_one_classic_frame() {
    use wire_weaver::shrink_wrap::un::U23;
    use ww_chorus::ww_chorus_api::{ApiHashBits, Health, Heartbeat, Mode, UidHash, Uptime};
    let heartbeat = Heartbeat {
        fixed: true,
        uptime: Uptime::new(U23::new(0x7f_ffff).unwrap()),
        health: Health::Warning,
        mode: Mode::Update,
        uid_hash: UidHash(0xffff),
        api_hash: ApiHashBits(0xffff),
    };
    let message = ChorusMessage::Heartbeat(heartbeat);
    let bytes = to_bytes(&message);
    assert_eq!(bytes, [0xaf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    let ChorusMessage::Heartbeat(back) = ChorusMessage::from_ww_bytes(&bytes).unwrap() else {
        panic!("not a heartbeat");
    };
    assert_eq!(back, heartbeat);
    assert_eq!(message.seq(), None);
    assert!(!message.is_request() && !message.is_reply());
    let owned = ChorusMessageOwned::from_ww_bytes_owned(&bytes).unwrap();
    assert!(matches!(owned, ChorusMessageOwned::Heartbeat(h) if h == heartbeat));
}

#[test]
fn a_host_announcement_fills_one_classic_frame() {
    use wire_weaver::shrink_wrap::un::{U2, U23};
    use ww_chorus::ww_chorus_api::{HostHeartbeat, HostId, Uptime};
    let host = HostHeartbeat {
        allocator: true,
        time_leader: true,
        starting: true,
        reserved: U2::new(3).unwrap(),
        uptime: Uptime::new(U23::new(0x7f_ffff).unwrap()),
        host: HostId(u32::MAX),
    };
    let message = ChorusMessage::Host(host);
    let bytes = to_bytes(&message);
    assert_eq!(bytes, [0xdf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    let ChorusMessage::Host(back) = ChorusMessage::from_ww_bytes(&bytes).unwrap() else {
        panic!("not a host's announcement");
    };
    assert_eq!(back, host);
    assert_eq!(message.seq(), None);
    assert!(!message.is_request() && !message.is_reply());
    let owned = ChorusMessageOwned::from_ww_bytes_owned(&bytes).unwrap();
    assert!(matches!(owned, ChorusMessageOwned::Host(h) if h == host));
    for short in 0..bytes.len() {
        assert!(ChorusMessage::from_ww_bytes(&bytes[..short]).is_err());
    }
}
