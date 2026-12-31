//! Requests that wait for replies: a reply has only the request's id, so its item and type come from here.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use ww_link::can::FIRST_GROUP;
use ww_self::TypeOwned;

/// Requests kept, the oldest one goes first. Nodes answer within milliseconds.
const REQUESTS_MAX: usize = 1024;

/// The highest address on the bus.
const LAST_ADDRESS: u8 = 0x7F;

/// A request on the bus: interface, requester, seq and destination.
type Key = (Arc<str>, u8, u32, u8);

/// What a request asked for.
#[derive(Clone, Debug)]
pub(crate) struct Pending {
    pub(crate) role: Option<String>,
    pub(crate) item: Option<String>,
    pub(crate) expected: Expected,
    /// The type of the item's own error and the bundle it is in, for a read or a write.
    pub(crate) error: Option<(usize, TypeOwned)>,
}

/// What a reply's data is.
#[derive(Clone, Debug)]
pub(crate) enum Expected {
    /// A value of this type, in the bundle with this index.
    Value(usize, Box<TypeOwned>),
    /// Nothing: the request ran.
    Done,
    /// Nothing: the request waits for its time.
    Queued,
    /// Not known.
    Raw,
}

#[derive(Default)]
pub(crate) struct Requests {
    pending: BTreeMap<Key, (u64, Pending)>,
    /// In the order they came. One whose number isn't in `pending` any more was replaced.
    order: VecDeque<(u64, Key)>,
    next: u64,
}

impl Requests {
    /// Notes the request `seq` that `requester` sent to `destination`.
    pub(crate) fn add(
        &mut self,
        interface: &Arc<str>,
        requester: u8,
        seq: u32,
        destination: u8,
        request: Pending,
    ) {
        let key = (Arc::clone(interface), requester, seq, destination);
        let number = self.next;
        self.next += 1;
        self.pending.insert(key.clone(), (number, request));
        self.order.push_back((number, key));
        if self.order.len() > REQUESTS_MAX
            && let Some((number, key)) = self.order.pop_front()
            && self.pending.get(&key).is_some_and(|(n, _)| *n == number)
        {
            self.pending.remove(&key);
        }
    }

    /// The latest request `seq` of `requester` that `node` can answer: one to it, to a group or to everyone. It
    /// stays, others may answer it too.
    pub(crate) fn answered(
        &self,
        interface: &Arc<str>,
        requester: u8,
        seq: u32,
        node: u8,
    ) -> Option<&Pending> {
        let key = |destination| (Arc::clone(interface), requester, seq, destination);
        self.pending
            .range(key(0)..=key(LAST_ADDRESS))
            .filter(|((_, _, _, to), _)| *to == node || *to >= FIRST_GROUP)
            .map(|(_, request)| request)
            .max_by_key(|(number, _)| *number)
            .map(|(_, request)| request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(item: &str) -> Pending {
        Pending {
            role: None,
            item: Some(item.to_owned()),
            expected: Expected::Raw,
            error: None,
        }
    }

    fn item(requests: &Requests, interface: &str, seq: u32, node: u8) -> Option<String> {
        let request = requests.answered(&Arc::from(interface), 48, seq, node)?;
        request.item.clone()
    }

    #[test]
    fn the_latest_request_a_node_can_answer() {
        let can0 = Arc::from("can0");
        let mut requests = Requests::default();
        requests.add(&can0, 48, 1, 5, pending("a"));
        assert_eq!(item(&requests, "can0", 1, 5).as_deref(), Some("a"));
        assert_eq!(item(&requests, "can0", 1, 6), None);
        assert_eq!(item(&requests, "can0", 2, 5), None);
        assert_eq!(item(&requests, "can1", 1, 5), None);
        requests.add(&can0, 48, 1, FIRST_GROUP, pending("b"));
        assert_eq!(item(&requests, "can0", 1, 5).as_deref(), Some("b"));
        assert_eq!(item(&requests, "can0", 1, 6).as_deref(), Some("b"));
        requests.add(&can0, 48, 1, 5, pending("c"));
        assert_eq!(item(&requests, "can0", 1, 5).as_deref(), Some("c"));
    }

    #[test]
    fn the_oldest_goes_first() {
        let can0 = Arc::from("can0");
        let mut requests = Requests::default();
        for seq in 0..5000 {
            requests.add(&can0, 48, seq, 5, pending("a"));
            // the same one again takes no more space
            requests.add(&can0, 48, 1_000_000, 5, pending("b"));
        }
        assert!(requests.pending.len() <= REQUESTS_MAX);
        assert!(requests.order.len() <= REQUESTS_MAX);
        assert_eq!(item(&requests, "can0", 0, 5), None);
        assert!(item(&requests, "can0", 4999, 5).is_some());
        assert!(item(&requests, "can0", 1_000_000, 5).is_some());
    }
}
