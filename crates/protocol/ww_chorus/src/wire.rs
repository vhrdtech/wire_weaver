//! What a node reads of a [ChorusMessage](crate::ChorusMessage) and writes of a reply, and the other way round for a
//! node that asks others, the same bytes as the derived codec. That one covers every kind of message, target and error, about 3 KB on a Cortex-M0+ at opt-level `z`.

use crate::SyncSeq;
use wire_weaver::shrink_wrap::un::{U4, U52};
use wire_weaver::shrink_wrap::{BufReader, BufWriter, Error, RefVec};
use ww_chorus_api::{ApiHashBits, Heartbeat, TimeQuality, TimeSync, TimeSyncSeq, UidHash};
use ww_client_server::ResourceIndex;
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
    pub(crate) const PUBLISH: u8 = 6;
    pub(crate) const PUBLISH_PATH: u8 = 7;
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

/// Writes the head of a request for an item, up to its arguments: `kind` is one of [kind]'s for an item, `to_group`
/// leaves out the trait, which a group implies. The arguments follow from the next whole byte.
pub(crate) fn item_head(
    wr: &mut BufWriter<'_>,
    kind: u8,
    seq: u32,
    gid: GlobalTypeId,
    path: &[ResourceIndex],
    to_group: bool,
) -> Result<(), Error> {
    wr.write_nib_masked(kind)?;
    wr.write_unib32(seq)?;
    let form = match (path, to_group) {
        ([_], true) => target::GROUP_ITEM,
        ([_], false) => target::ITEM,
        (_, true) => target::GROUP_PATH,
        (_, false) => target::PATH,
    };
    wr.write_nib_masked(form)?;
    if !to_group {
        wr.write_unib32(gid.id.0)?;
    }
    item_path(wr, path)?;
    // a read has no data to follow
    if kind != kind::READ {
        wr.align_byte();
    }
    Ok(())
}

/// Writes the head of a publication of an item, up to its value, which follows from the next whole byte.
pub(crate) fn publish_head(
    wr: &mut BufWriter<'_>,
    gid: GlobalTypeId,
    path: &[ResourceIndex],
) -> Result<(), Error> {
    wr.write_nib_masked(match path {
        [_] => kind::PUBLISH,
        _ => kind::PUBLISH_PATH,
    })?;
    wr.write_unib32(gid.id.0)?;
    item_path(wr, path)?;
    wr.align_byte();
    Ok(())
}

/// One item's index alone, or a path with its length in front.
fn item_path(wr: &mut BufWriter<'_>, path: &[ResourceIndex]) -> Result<(), Error> {
    match path {
        [item] => wr.write(item),
        path => wr.write(&RefVec::Slice { slice: path }),
    }
}

/// Writes a [ChorusMessage::Sync](crate::ChorusMessage::Sync) and returns its length.
pub(crate) fn sync(out: &mut [u8], seq: u32, point: u32, n: SyncSeq) -> Result<usize, Error> {
    let mut wr = BufWriter::new(out);
    wr.write_nib_masked(kind::SYNC)?;
    wr.write_unib32(seq)?;
    wr.write_unib32(point)?;
    wr.write(&n)?;
    Ok(wr.finish()?.len())
}

/// What a node that asks others takes from the bus.
#[derive(Debug)]
pub(crate) enum Heard<'i> {
    /// An answer: the request ran.
    Value { seq: u32, data: &'i [u8] },
    /// An answer: it did not run, with [Refusal]'s number, or it failed with `error`.
    Refused {
        seq: u32,
        why: u8,
        error: Option<ErrorBytes<'i>>,
    },
    /// The first bits of the API hash in a node's heartbeat.
    Alive(ApiHashBits),
}

/// What `message` says to a node that asks others, `None` for the rest: requests, syncs of the time, bulk transfers,
/// publications, and anything malformed.
pub(crate) fn heard(message: &[u8]) -> Option<Heard<'_>> {
    let mut rd = BufReader::new(message);
    match rd.read_nib_value().ok()? {
        kind::VALUE => {
            let seq = rd.read_unib32().ok()?;
            rd.align_byte();
            let data = rd.read_raw_slice(rd.bytes_left()).ok()?;
            Some(Heard::Value { seq, data })
        }
        kind::REFUSED => {
            let seq = rd.read_unib32().ok()?;
            let why = rd.read_nib_value().ok()?;
            let error = match why {
                REQUEST => Some(ErrorBytes::read(&mut rd).ok()?),
                _ => None,
            };
            Some(Heard::Refused { seq, why, error })
        }
        kind::HEARTBEAT => match message {
            [_, _, _, _, _, _, lo, hi, ..] => {
                Some(Heard::Alive(ApiHashBits(u16::from_le_bytes([*lo, *hi]))))
            }
            _ => None,
        },
        _ => None,
    }
}

/// A publication: the item it is of, and its value.
#[derive(Debug)]
pub(crate) struct Published<'i> {
    pub(crate) gid: GlobalTypeId,
    /// The path's ids, the reader at the first.
    path: BufReader<'i>,
    path_len: usize,
    pub(crate) data: &'i [u8],
}

impl Published<'_> {
    /// Whether it is of the item at `path` in the trait.
    pub(crate) fn is_at(&self, path: &[u32]) -> bool {
        let mut rd = self.path;
        self.path_len == path.len() && path.iter().all(|id| rd.read_unib32() == Ok(*id))
    }
}

/// The publication in `message`, `None` for another message or a malformed one.
pub(crate) fn published(message: &[u8]) -> Option<Published<'_>> {
    let mut rd = BufReader::new(message);
    let is_path = match rd.read_nib_value().ok()? {
        kind::PUBLISH => false,
        kind::PUBLISH_PATH => true,
        _ => return None,
    };
    let gid = GlobalTypeId::new(rd.read_unib32().ok()?);
    let path_len = if is_path { rd.read_rev_len().ok()? } else { 1 };
    let path = rd;
    for _ in 0..path_len {
        rd.read_unib32().ok()?;
    }
    rd.align_byte();
    let data = rd.read_raw_slice(rd.bytes_left()).ok()?;
    Some(Published {
        gid,
        path,
        path_len,
        data,
    })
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

/// The claim of a heartbeat to its node id with the low byte of its uptime, `None` for another message or a short one.
pub(crate) fn heartbeat_claim(message: &[u8]) -> Option<(Claim, u8)> {
    match message {
        [head, _, mid, low, lo, hi, _, _, ..] if head >> 4 == kind::HEARTBEAT => {
            let claim = Claim {
                fixed: head & 8 != 0,
                uid_hash: UidHash(u16::from_le_bytes([*lo, *hi])),
            };
            Some((claim, mid << 4 | low >> 4))
        }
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
    use crate::{ChorusError, ChorusMessage, ChorusTarget, SyncPointIndex};
    use wire_weaver::shrink_wrap::{
        RefBox, SerializeShrinkWrap, UNib32, tail_bytes::TailBytes, un::U23,
    };
    use ww_chorus_api::{Health, Mode, UidHash, Uptime};
    use ww_client_server::ErrorKind;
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
    fn written_requests_are_those_of_the_messages() {
        let (item, deep) = ([ResourceIndex::new(UNib32(9))], [2, 700, 1]);
        let deep = deep.map(|id| ResourceIndex::new(UNib32(id)));
        let trait_gid = GlobalTypeId::new(517);
        for seq in SEQS {
            for args in [&[][..], &[1], &[1, 2, 3]] {
                for (path, to_group) in [
                    (&item[..], true),
                    (&item, false),
                    (&deep, true),
                    (&deep, false),
                ] {
                    let slice = RefVec::Slice { slice: path };
                    let target = match (path, to_group) {
                        ([item], true) => ChorusTarget::GroupItem(*item),
                        ([item], false) => ChorusTarget::Item {
                            trait_gid,
                            item: *item,
                        },
                        (_, true) => ChorusTarget::GroupPath(slice),
                        (_, false) => ChorusTarget::Path {
                            trait_gid,
                            path: slice,
                        },
                    };
                    let (seq32, data) = (UNib32(seq), TailBytes(args));
                    let messages = [
                        (
                            kind::CALL,
                            ChorusMessage::Call {
                                seq: seq32,
                                target: target.clone(),
                                args: data,
                            },
                        ),
                        (
                            kind::WRITE,
                            ChorusMessage::Write {
                                seq: seq32,
                                target: target.clone(),
                                data,
                            },
                        ),
                        (
                            kind::WRITE_EACH,
                            ChorusMessage::WriteEach {
                                seq: seq32,
                                target,
                                values: data,
                            },
                        ),
                    ];
                    for (kind, message) in messages {
                        let mut out = [0; 64];
                        let mut wr = BufWriter::new(&mut out);
                        item_head(&mut wr, kind, seq, trait_gid, path, to_group).unwrap();
                        wr.write_raw_slice(args).unwrap();
                        assert_eq!(wr.finish().unwrap(), bytes(&message), "{message:?}");
                    }
                }
            }
            let message = ChorusMessage::Sync {
                seq: UNib32(seq),
                point: SyncPointIndex::new(UNib32(12)),
                n: SyncSeq::new(200),
            };
            let mut out = [0; 16];
            let len = sync(&mut out, seq, 12, SyncSeq::new(200)).unwrap();
            assert_eq!(out[..len], bytes(&message));
        }
    }

    #[test]
    fn publications_are_those_of_the_messages() {
        let (item, deep) = ([ResourceIndex::new(UNib32(9))], [2, 700, 1]);
        let deep = deep.map(|id| ResourceIndex::new(UNib32(id)));
        let trait_gid = GlobalTypeId::new(517);
        let data = TailBytes(&[1, 2, 3]);
        let slice = RefVec::Slice { slice: &deep };
        let messages = [
            (
                &item[..],
                ChorusMessage::Publish {
                    trait_gid,
                    item: item[0],
                    data,
                },
            ),
            (
                &deep,
                ChorusMessage::PublishPath {
                    trait_gid,
                    path: slice,
                    data,
                },
            ),
        ];
        for (path, message) in messages {
            let mut out = [0; 64];
            let mut wr = BufWriter::new(&mut out);
            publish_head(&mut wr, trait_gid, path).unwrap();
            wr.write_raw_slice(data.0).unwrap();
            let expected = bytes(&message);
            assert_eq!(wr.finish().unwrap(), expected);
            let ids: Vec<u32> = path.iter().map(|id| id.get().0).collect();
            let read = published(&expected).unwrap();
            assert_eq!((read.gid, read.data), (trait_gid, data.0));
            assert!(read.is_at(&ids));
            assert!(!read.is_at(&ids[1..]));
            for len in 0..expected.len() - data.0.len() {
                // the length of a path stands at the end of a message, so a cut one has another, or none
                let cut = published(&expected[..len]);
                assert!(cut.is_none() || path.len() > 1, "cut to {len}");
            }
        }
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
                    let claim = (Claim { fixed, uid_hash }, uptime as u8);
                    assert_eq!(heartbeat_claim(&bytes), Some(claim));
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
