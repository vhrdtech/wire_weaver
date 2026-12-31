//! What a program may send on a bus: checked, and its sync numbers replaced by the hub's.
//!
//! A node counts the syncs of a sync point per sender and tells a gap as missed ones. All programs send from the
//! hub's node id, so the hub numbers them.

use std::collections::BTreeMap;

use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::discovery::BUS_NODE_GID;
use ww_chorus::ww_chorus_api::args::{SetNodeIdArgs, bus_node};
use ww_chorus::ww_chorus_api::{NodeId, UniqueId};
use ww_chorus::{ChorusMessage, ChorusTarget, SyncPointIndex, SyncSeq};

use super::ids::Block;

/// Sync points numbered on one bus; the bus APIs of a bus have a few.
const SYNC_POINTS_MAX: usize = 1024;
/// How much a message grows by another sync number: none, the number is a byte. Room for its serializer.
const REWRITE_ROOM: usize = 16;

/// The number of each sync point's next sync.
#[derive(Default)]
pub(crate) struct SyncNumbers(BTreeMap<u32, u8>);

impl SyncNumbers {
    /// The number of the next sync of `point`.
    fn next(&self, point: u32) -> Result<SyncSeq, String> {
        match self.0.get(&point) {
            Some(n) => Ok(SyncSeq::new(*n)),
            None if self.0.len() < SYNC_POINTS_MAX => Ok(SyncSeq::new(0)),
            None => Err(format!("a bus has at most {SYNC_POINTS_MAX} sync points")),
        }
    }

    /// The next sync of `point` was sent.
    pub(crate) fn sent(&mut self, point: u32) {
        let next = self.0.entry(point).or_insert(0);
        *next = next.wrapping_add(1);
    }

    /// The sync of `point` counted last was not sent.
    pub(crate) fn not_sent(&mut self, point: u32) {
        if let Some(next) = self.0.get_mut(&point) {
            *next = next.wrapping_sub(1);
        }
    }
}

/// The sync point `message` syncs, now or at its time.
pub(crate) fn sync_point(message: &ChorusMessage<'_>) -> Option<u32> {
    match message {
        ChorusMessage::Sync { point, .. } => Some(point.get().0),
        ChorusMessage::At { inner, .. } => match inner.read() {
            Ok(ChorusMessage::Sync { point, .. }) => Some(point.get().0),
            _ => None,
        },
        _ => None,
    }
}

/// The node id `message` gives to a board, now.
pub(crate) fn given_id(message: &ChorusMessage<'_>) -> Option<(UniqueId, NodeId)> {
    let ChorusMessage::Call {
        target: ChorusTarget::Item { trait_gid, item },
        args,
        ..
    } = message
    else {
        return None;
    };
    if *trait_gid != BUS_NODE_GID || item.get().0 != bus_node::SET_NODE_ID {
        return None;
    }
    let args = SetNodeIdArgs::from_ww_bytes(args.0).ok()?;
    Some((args.unique_id, args.node))
}

/// Checks a message a program with the request ids `block` sends: a request, which may ask for answers only under
/// its own ids, or a publication.
pub(crate) fn check(message: &ChorusMessage<'_>, block: Block) -> Result<(), String> {
    let own = |message: &ChorusMessage<'_>| match message.seq() {
        Some(seq) if seq.0 != 0 && Block::of(seq.0) != Some(block) => {
            Err(format!("request id {} is not this program's", seq.0))
        }
        _ => Ok(()),
    };
    match message {
        ChorusMessage::At { inner, .. } => {
            own(message)?;
            let inner = inner
                .read()
                .map_err(|e| format!("the timed request doesn't decode: {e:?}"))?;
            if !inner.is_request() || matches!(inner, ChorusMessage::At { .. }) {
                return Err("only a request can be timed".to_owned());
            }
            own(&inner)
        }
        ChorusMessage::Publish { .. } | ChorusMessage::PublishPath { .. } => Ok(()),
        message if message.is_request() => own(message),
        _ => Err("the hub sends heartbeats, the time and answers itself".to_owned()),
    }
}

/// The sync `message` of `point` with the number `n`.
fn with_number(
    message: &ChorusMessage<'_>,
    point: u32,
    n: SyncSeq,
) -> Result<ChorusMessage<'static>, String> {
    match message {
        ChorusMessage::Sync { seq, .. } => Ok(ChorusMessage::Sync {
            seq: *seq,
            point: SyncPointIndex::new(UNib32(point)),
            n,
        }),
        _ => Err("not a sync".to_owned()),
    }
}

/// The bytes of `message` with the next number of the sync point `point` it syncs; `len` is its length now.
pub(crate) fn numbered(
    message: &ChorusMessage<'_>,
    point: u32,
    numbers: &SyncNumbers,
    len: usize,
) -> Result<Vec<u8>, String> {
    let n = numbers.next(point)?;
    let mut buf = vec![0u8; len + REWRITE_ROOM];
    let bytes = match message {
        ChorusMessage::At { seq, t, inner } => {
            let inner = inner.read().map_err(|e| format!("{e:?}"))?;
            let inner = with_number(&inner, point, n)?;
            let at = ChorusMessage::At {
                seq: *seq,
                t: *t,
                inner: RefBox::new(&inner),
            };
            at.to_ww_bytes(&mut buf).map(<[u8]>::to_vec)
        }
        message => with_number(message, point, n)?
            .to_ww_bytes(&mut buf)
            .map(<[u8]>::to_vec),
    };
    bytes.map_err(|e| format!("{e:?}"))
}

#[cfg(test)]
mod tests {
    use super::super::ids::Free;
    use super::*;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
    use ww_si::origins::UnixMicros;

    fn sync(seq: u32, point: u32, n: u8) -> ChorusMessage<'static> {
        ChorusMessage::Sync {
            seq: UNib32(seq),
            point: SyncPointIndex::new(UNib32(point)),
            n: SyncSeq::new(n),
        }
    }

    fn bytes(message: &ChorusMessage<'_>) -> Vec<u8> {
        let mut buf = [0u8; 64];
        message.to_ww_bytes(&mut buf).unwrap().to_vec()
    }

    #[test]
    fn a_program_uses_its_own_ids_only() {
        let mut free = Free::new();
        let (a, b) = (free.take().unwrap(), free.take().unwrap());
        let (of_a, of_b) = (a.ids().first.0, b.ids().first.0);
        assert_eq!(check(&sync(of_a, 0, 0), a), Ok(()));
        assert_eq!(check(&sync(0, 0, 0), a), Ok(()), "0 asks for no answer");
        assert!(check(&sync(of_b, 0, 0), a).is_err());
        assert!(check(&sync(1, 0, 0), a).is_err(), "the hub's discovery's");
        let inner = sync(of_b, 0, 0);
        let timed = ChorusMessage::At {
            seq: UNib32(0),
            t: UnixMicros::from_raw(5),
            inner: RefBox::new(&inner),
        };
        let timed = bytes(&timed);
        let timed = ChorusMessage::from_ww_bytes(&timed).unwrap();
        assert!(check(&timed, a).is_err(), "the timed request's id counts");
        assert_eq!(check(&timed, b), Ok(()));
    }

    #[test]
    fn a_program_answers_nothing() {
        let block = Free::new().take().unwrap();
        let answer = ChorusMessage::Value {
            seq: block.ids().first,
            data: TailBytes(&[]),
        };
        assert!(check(&answer, block).is_err());
    }

    #[test]
    fn a_given_node_id_is_seen() {
        let (board, node) = (UniqueId([7; 16]), NodeId(UNib32(9)));
        let mut buf = [0u8; 96];
        let origin = ww_chorus::ww_chorus_api::IdOrigin::Set;
        let call =
            ww_chorus::discovery::request::set_node_id(UNib32(1), board, node, origin, &mut buf);
        let call = ChorusMessage::from_ww_bytes(call.unwrap()).unwrap();
        assert_eq!(given_id(&call), Some((board, node)));
        assert_eq!(given_id(&sync(1, 0, 0)), None);
    }

    #[test]
    fn syncs_count_on_whoever_sends_them() {
        let mut numbers = SyncNumbers::default();
        for expected in [0u8, 1, 2] {
            // each program numbers its own syncs from 0
            let from_program = sync(0, 7, 0);
            assert_eq!(sync_point(&from_program), Some(7));
            let sent = numbered(&from_program, 7, &numbers, 8).unwrap();
            assert_eq!(sent, bytes(&sync(0, 7, expected)));
            numbers.sent(7);
        }
        let other = numbered(&sync(0, 8, 9), 8, &numbers, 8).unwrap();
        assert_eq!(other, bytes(&sync(0, 8, 0)), "each point counts alone");
        numbers.not_sent(7);
        let again = numbered(&sync(0, 7, 0), 7, &numbers, 8).unwrap();
        assert_eq!(again, bytes(&sync(0, 7, 2)), "a failed one isn't counted");
    }

    #[test]
    fn a_timed_sync_is_numbered_too() {
        let mut numbers = SyncNumbers::default();
        numbers.sent(3);
        let at = |inner: &ChorusMessage<'_>| {
            let at = ChorusMessage::At {
                seq: UNib32(0),
                t: UnixMicros::from_raw(1_000_000),
                inner: RefBox::new(inner),
            };
            bytes(&at)
        };
        let from_program = at(&sync(0x4000, 3, 0));
        let message = ChorusMessage::from_ww_bytes(&from_program).unwrap();
        assert_eq!(sync_point(&message), Some(3));
        let sent = numbered(&message, 3, &numbers, from_program.len()).unwrap();
        assert_eq!(sent, at(&sync(0x4000, 3, 1)));
    }
}
