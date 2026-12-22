//! What a node reads of a [ChorusMessage](crate::ChorusMessage) and writes of a reply, the same bytes as the derived
//! codec. That one covers every kind of message, target and error, about 3 KB on a Cortex-M0+ at opt-level `z`.

use wire_weaver::shrink_wrap::un::{U4, U52};
use wire_weaver::shrink_wrap::{BufReader, BufWriter, Error};
use ww_chorus_api::{Heartbeat, TimeQuality, TimeSync, TimeSyncSeq, UidHash};
use ww_client_server::util::ErrorBytes;
use ww_si::origins::UnixMicros;
use ww_version::GlobalTypeId;

/// Discriminants of [ChorusMessage](crate::ChorusMessage).
pub(crate) mod kind {
    pub(crate) const CALL: u8 = 0;
    pub(crate) const READ: u8 = 1;
    pub(crate) const WRITE: u8 = 2;
    pub(crate) const WRITE_EACH: u8 = 3;
    pub(crate) const SYNC: u8 = 4;
    pub(crate) const AT: u8 = 5;
    pub(crate) const VALUE: u8 = 8;
    pub(crate) const REFUSED: u8 = 9;
    pub(crate) const HEARTBEAT: u8 = 10;
    pub(crate) const TIME_SYNC: u8 = 11;
    pub(crate) const BULK: u8 = 12;
}

/// Discriminants of [ChorusTarget](crate::ChorusTarget).
pub(crate) mod target {
    pub(crate) const GROUP_ITEM: u8 = 0;
    pub(crate) const ITEM: u8 = 1;
    pub(crate) const GROUP_PATH: u8 = 2;
    pub(crate) const PATH: u8 = 3;
}

/// The discriminant of [ChorusError::Request](crate::ChorusError::Request).
const REQUEST: u8 = 0;

/// The variants of [ChorusError](crate::ChorusError) a node answers with on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Refusal {
    TraitNotHere = 1,
    NoSlot = 2,
    ClockNotLocked = 3,
    AtQueueFull = 4,
    NotTimed = 5,
    UnknownSyncPoint = 6,
    KindNotSupported = 7,
    TargetNotSupported = 8,
}

/// The kind and the seq of a request, the reader left at its first field. `None` for a message that is no request.
pub(crate) fn request_head(rd: &mut BufReader<'_>) -> Result<Option<(u8, u32)>, Error> {
    let kind = rd.read_nib_value()?;
    if kind > kind::AT {
        return Ok(None);
    }
    Ok(Some((kind, rd.read_unib32()?)))
}

/// The trait and the item of a target of the `Item` form, the reader left after it. `None` for another form.
pub(crate) fn item_target(rd: &mut BufReader<'_>) -> Result<Option<(GlobalTypeId, u32)>, Error> {
    if rd.read_nib_value()? != target::ITEM {
        return Ok(None);
    }
    let gid = GlobalTypeId::new(rd.read_unib32()?);
    Ok(Some((gid, rd.read_unib32()?)))
}

/// Writes a [ChorusMessage::Call](crate::ChorusMessage::Call) of the item `item` of the trait `gid` and returns its
/// length.
pub(crate) fn call_item(
    out: &mut [u8],
    seq: u32,
    (gid, item): (GlobalTypeId, u32),
    args: &[u8],
) -> Result<usize, Error> {
    let mut wr = BufWriter::new(out);
    wr.write_nib_masked(kind::CALL)?;
    wr.write_unib32(seq)?;
    wr.write_nib_masked(target::ITEM)?;
    wr.write_unib32(gid.id.0)?;
    wr.write_unib32(item)?;
    wr.write_raw_slice(args)?;
    Ok(wr.finish()?.len())
}

/// The length of a [ChorusMessage::Heartbeat](crate::ChorusMessage::Heartbeat): one classic CAN frame.
pub(crate) const HEARTBEAT_LEN: usize = 8;

/// The bytes of a [ChorusMessage::Heartbeat](crate::ChorusMessage::Heartbeat), field by field: its fields are
/// fixed, so the node needs no codec for it.
pub(crate) fn heartbeat(heartbeat: &Heartbeat) -> [u8; HEARTBEAT_LEN] {
    let uptime = heartbeat.uptime.get().value();
    let [uid_lo, uid_hi] = heartbeat.uid_hash.0.to_le_bytes();
    let [api_lo, api_hi] = heartbeat.api_hash.0.to_le_bytes();
    [
        kind::HEARTBEAT << 4 | (heartbeat.fixed as u8) << 3 | (uptime >> 20) as u8 & 7,
        (uptime >> 12) as u8,
        (uptime >> 4) as u8,
        (uptime as u8) << 4 | (heartbeat.health as u8) << 2 | heartbeat.mode as u8,
        uid_lo,
        uid_hi,
        api_lo,
        api_hi,
    ]
}

/// What tells the sender of a heartbeat from another board on its node id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Claim {
    pub(crate) fixed: bool,
    pub(crate) uid_hash: UidHash,
}

/// The claim of a heartbeat to its node id, `None` for another message or a short one.
pub(crate) fn heartbeat_claim(message: &[u8]) -> Option<Claim> {
    match message {
        [head, _, _, _, lo, hi, _, _, ..] if head >> 4 == kind::HEARTBEAT => Some(Claim {
            fixed: head & 8 != 0,
            uid_hash: UidHash(u16::from_le_bytes([*lo, *hi])),
        }),
        _ => None,
    }
}

/// The length of a [ChorusMessage::TimeSync](crate::ChorusMessage::TimeSync): one classic CAN frame.
pub(crate) const TIME_SYNC_LEN: usize = 8;

/// The bytes of a [ChorusMessage::TimeSync](crate::ChorusMessage::TimeSync), as [heartbeat]'s: one 64-bit number.
pub(crate) fn time_sync(sync: &TimeSync) -> [u8; TIME_SYNC_LEN] {
    let head = kind::TIME_SYNC << 4 | sync.seq.get().value();
    let [_, high, rest @ ..] = sync.prev.raw().value().to_be_bytes();
    let [a, b, c, d, e, f] = rest;
    [head, sync.quality.get() << 4 | high & 0xf, a, b, c, d, e, f]
}

/// The sync in a message, `None` for another message or a short one.
pub(crate) fn read_time_sync(message: &[u8]) -> Option<TimeSync> {
    match *message {
        [head, high, a, b, c, d, e, f, ..] if head >> 4 == kind::TIME_SYNC => {
            let prev = u64::from_be_bytes([0, high & 0xf, a, b, c, d, e, f]);
            Some(TimeSync {
                seq: TimeSyncSeq::new(U4::new(head & 0xf)?),
                quality: TimeQuality::new(high >> 4),
                prev: UnixMicros::from_raw(U52::new(prev)?),
            })
        }
        _ => None,
    }
}

/// Writes a [ChorusMessage::Value](crate::ChorusMessage::Value) and returns its length.
pub(crate) fn value(out: &mut [u8], seq: u32, data: &[u8]) -> Result<usize, Error> {
    let mut wr = BufWriter::new(out);
    wr.write_nib_masked(kind::VALUE)?;
    wr.write_unib32(seq)?;
    wr.write_raw_slice(data)?;
    Ok(wr.finish()?.len())
}

/// Writes a [ChorusMessage::Refused](crate::ChorusMessage::Refused) and returns its length.
pub(crate) fn refused(out: &mut [u8], seq: u32, why: Refusal) -> Result<usize, Error> {
    refused_with(out, seq, why as u8, None)
}

/// [refused] with the error of a request.
pub(crate) fn request_failed(
    out: &mut [u8],
    seq: u32,
    error: ErrorBytes<'_>,
) -> Result<usize, Error> {
    refused_with(out, seq, REQUEST, Some(error))
}

fn refused_with(
    out: &mut [u8],
    seq: u32,
    why: u8,
    error: Option<ErrorBytes<'_>>,
) -> Result<usize, Error> {
    let mut wr = BufWriter::new(out);
    wr.write_nib_masked(kind::REFUSED)?;
    wr.write_unib32(seq)?;
    wr.write_nib_masked(why)?;
    if let Some(error) = error {
        error.write(&mut wr)?;
    }
    Ok(wr.finish()?.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChorusError, ChorusMessage, ChorusTarget, SyncPointIndex, SyncSeq};
    use wire_weaver::shrink_wrap::{
        RefBox, RefVec, SerializeShrinkWrap, UNib32, tail_bytes::TailBytes, un::U23,
    };
    use ww_chorus_api::{ApiHashBits, Health, Mode, UidHash, Uptime};
    use ww_client_server::{ErrorKind, ResourceIndex};
    use ww_si::origins::UnixMicros;

    const SEQS: [u32; 4] = [0, 7, 300, u32::MAX];

    fn bytes(message: &ChorusMessage<'_>) -> Vec<u8> {
        message.to_ww_bytes(&mut [0; 64]).unwrap().to_vec()
    }

    #[test]
    fn heads_are_those_of_the_messages() {
        let data = TailBytes(&[1, 2]);
        let item = ResourceIndex::new(UNib32(9));
        let trait_gid = GlobalTypeId::new(50);
        for seq in SEQS {
            let s = UNib32(seq);
            let target = ChorusTarget::GroupItem(item);
            let read = ChorusMessage::Read {
                seq: s,
                target: target.clone(),
            };
            let requests = [
                (
                    kind::CALL,
                    ChorusMessage::Call {
                        seq: s,
                        target: target.clone(),
                        args: data,
                    },
                ),
                (kind::READ, read.clone()),
                (
                    kind::WRITE,
                    ChorusMessage::Write {
                        seq: s,
                        target: target.clone(),
                        data,
                    },
                ),
                (
                    kind::WRITE_EACH,
                    ChorusMessage::WriteEach {
                        seq: s,
                        target,
                        values: data,
                    },
                ),
                (
                    kind::SYNC,
                    ChorusMessage::Sync {
                        seq: s,
                        point: SyncPointIndex::new(UNib32(1)),
                        n: SyncSeq::new(200),
                    },
                ),
                (
                    kind::AT,
                    ChorusMessage::At {
                        seq: s,
                        t: UnixMicros::from_raw(5),
                        inner: RefBox::new(&read),
                    },
                ),
            ];
            for (kind, message) in requests {
                let bytes = bytes(&message);
                let head = request_head(&mut BufReader::new(&bytes)).unwrap();
                assert_eq!(head, Some((kind, seq)));
            }
            let others = [
                ChorusMessage::Publish {
                    trait_gid,
                    item,
                    data,
                },
                ChorusMessage::Value { seq: s, data },
                ChorusMessage::Refused {
                    seq: s,
                    error: ChorusError::NoSlot,
                },
            ];
            for message in others {
                let head = request_head(&mut BufReader::new(&bytes(&message))).unwrap();
                assert_eq!(head, None);
            }
        }
        assert!(request_head(&mut BufReader::new(&[])).is_err());
    }

    #[test]
    fn target_forms_are_those_of_the_enum() {
        let item = ResourceIndex::new(UNib32(9));
        let trait_gid = GlobalTypeId::new(50);
        let path = RefVec::Slice { slice: &[item] };
        let forms = [
            (target::GROUP_ITEM, ChorusTarget::GroupItem(item)),
            (target::ITEM, ChorusTarget::Item { trait_gid, item }),
            (target::GROUP_PATH, ChorusTarget::GroupPath(path)),
            (target::PATH, ChorusTarget::Path { trait_gid, path }),
        ];
        for (form, target) in forms {
            let mut buf = [0; 16];
            let bytes = target.to_ww_bytes(&mut buf).unwrap();
            assert_eq!(BufReader::new(bytes).read_nib_value(), Ok(form));
        }
    }

    #[test]
    fn item_targets_and_calls_are_those_of_the_messages() {
        let item = ResourceIndex::new(UNib32(9));
        let path = RefVec::Slice { slice: &[item] };
        for gid in [0, 56, 517] {
            let trait_gid = GlobalTypeId::new(gid);
            for seq in SEQS {
                for args in [&[][..], &[1], &[1, 2, 3]] {
                    let mut out = [0; 64];
                    let len = call_item(&mut out, seq, (trait_gid, 9), args).unwrap();
                    let call = ChorusMessage::Call {
                        seq: UNib32(seq),
                        target: ChorusTarget::Item { trait_gid, item },
                        args: TailBytes(args),
                    };
                    let bytes = bytes(&call);
                    assert_eq!(out[..len], bytes);
                    let mut rd = BufReader::new(&bytes);
                    assert_eq!(request_head(&mut rd).unwrap(), Some((kind::CALL, seq)));
                    assert_eq!(item_target(&mut rd).unwrap(), Some((trait_gid, 9)));
                    assert_eq!(rd.read_raw_slice(rd.bytes_left()).unwrap(), args);
                }
            }
            let others = [
                ChorusTarget::GroupItem(item),
                ChorusTarget::GroupPath(path),
                ChorusTarget::Path { trait_gid, path },
            ];
            for target in others {
                let mut buf = [0; 16];
                let bytes = target.to_ww_bytes(&mut buf).unwrap();
                assert_eq!(item_target(&mut BufReader::new(bytes)), Ok(None));
            }
        }
    }

    #[test]
    fn heartbeats_are_the_messages() {
        let healths = [
            Health::Nominal,
            Health::Advisory,
            Health::Caution,
            Health::Warning,
        ];
        let modes = [
            Mode::Operational,
            Mode::Initialization,
            Mode::Maintenance,
            Mode::Update,
        ];
        for uptime in [0, 1, 0xf, 0x10, 3600, 0x12_3456, 0x7f_ffff] {
            for (health, mode) in healths
                .into_iter()
                .zip(modes)
                .chain([(Health::Warning, Mode::Operational)])
            {
                for (uid, api) in [(0, 0), (0xabcd, 0x1234), (0xffff, 0x00ff)] {
                    let fixed = uid != 0;
                    let heartbeat = Heartbeat {
                        fixed,
                        uptime: Uptime::new(U23::new(uptime).unwrap()),
                        health,
                        mode,
                        uid_hash: UidHash(uid),
                        api_hash: ApiHashBits(api),
                    };
                    let bytes = bytes(&ChorusMessage::Heartbeat(heartbeat));
                    assert_eq!(super::heartbeat(&heartbeat)[..], bytes, "{heartbeat:?}");
                    let uid_hash = UidHash(uid);
                    assert_eq!(heartbeat_claim(&bytes), Some(Claim { fixed, uid_hash }));
                    assert_eq!(request_head(&mut BufReader::new(&bytes)), Ok(None));
                }
            }
        }
        assert_eq!(heartbeat_claim(&[0xa0, 0, 0, 0, 1, 2, 3]), None);
        let value = bytes(&ChorusMessage::Value {
            seq: UNib32(7),
            data: TailBytes(&[0; 8]),
        });
        assert_eq!(heartbeat_claim(&value), None);
    }

    #[test]
    fn time_syncs_are_the_messages() {
        for prev in [0, 1, 0xf, 1_798_000_000_123_456, 0xf_ffff_ffff_ffff] {
            for (seq, quality) in [(0, 0), (5, 2), (10, 6), (15, 15)] {
                let sync = TimeSync {
                    seq: TimeSyncSeq::new(U4::new(seq).unwrap()),
                    quality: TimeQuality::new(quality),
                    prev: UnixMicros::from_raw(U52::new(prev).unwrap()),
                };
                let bytes = bytes(&ChorusMessage::TimeSync(sync));
                assert_eq!(super::time_sync(&sync)[..], bytes, "{sync:?}");
                assert_eq!(read_time_sync(&bytes), Some(sync));
                assert_eq!(read_time_sync(&bytes[..7]), None);
                assert_eq!(heartbeat_claim(&bytes), None);
                assert_eq!(request_head(&mut BufReader::new(&bytes)), Ok(None));
            }
        }
        assert_eq!(read_time_sync(&[0xa0; 8]), None);
    }

    #[test]
    fn replies_are_the_messages() {
        let refusals = [
            (Refusal::TraitNotHere, ChorusError::TraitNotHere),
            (Refusal::NoSlot, ChorusError::NoSlot),
            (Refusal::ClockNotLocked, ChorusError::ClockNotLocked),
            (Refusal::AtQueueFull, ChorusError::AtQueueFull),
            (Refusal::NotTimed, ChorusError::NotTimed),
            (Refusal::UnknownSyncPoint, ChorusError::UnknownSyncPoint),
            (Refusal::KindNotSupported, ChorusError::KindNotSupported),
            (Refusal::TargetNotSupported, ChorusError::TargetNotSupported),
        ];
        for seq in SEQS {
            let s = UNib32(seq);
            let mut out = [0; 64];
            for data in [&[][..], &[1], &[1, 2, 3]] {
                let len = value(&mut out, seq, data).unwrap();
                let whole = ChorusMessage::Value {
                    seq: s,
                    data: TailBytes(data),
                };
                assert_eq!(out[..len], bytes(&whole));
            }
            for (why, error) in &refusals {
                let len = refused(&mut out, seq, *why).unwrap();
                let error = error.clone();
                assert_eq!(out[..len], bytes(&ChorusMessage::Refused { seq: s, error }));
            }
            for kind in [ErrorKind::BadPath, ErrorKind::UserStr("too hot to move")] {
                let mut buf = [0; 32];
                let error = ErrorBytes {
                    err_seq: 300,
                    kind: kind.to_ww_bytes(&mut buf).unwrap(),
                };
                let len = request_failed(&mut out, seq, error).unwrap();
                let error = ChorusError::Request(ww_client_server::Error::new(300, kind));
                assert_eq!(out[..len], bytes(&ChorusMessage::Refused { seq: s, error }));
            }
        }
        assert!(value(&mut [0; 2], 1, &[1, 2, 3]).is_err());
    }
}
