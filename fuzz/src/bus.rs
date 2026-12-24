//! What a node keeps to ask others of its bus (`ww_chorus::caller`, CLT-130): arbitrary messages never panic it, and
//! no answer appears that no node gave.

use ww_chorus::caller::{
    Answer, BeginError, CallKind, CallOptions, CallStore, CallTo, Request, Role,
};
use ww_chorus::wire_weaver::Priority;
use ww_chorus::wire_weaver::shrink_wrap::UNib32;
use ww_chorus::ww_chorus_api::NodeId;
use ww_version::{GlobalTypeId, WireVersion};

const NODES: usize = 3;
const ANSWER_LEN: usize = 8;

/// What a run saw, so that a replay can tell it reached the interesting parts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// Requests sent.
    pub sent: usize,
    /// Messages that answered something.
    pub answers: usize,
    /// Answers of a node more than there is room for.
    pub overflow: usize,
}

/// `data` is a row of messages: the node, the length and the bytes, each after what the loop and the task do between
/// two messages. A node above 0xF0 ends the request, so that late answers follow.
pub fn receive(data: &[u8]) -> Seen {
    let mut store = CallStore::<NODES, ANSWER_LEN, 32>::new();
    let mut table = store.table();
    table.set_loop(true);
    let role = Role {
        gid: GlobalTypeId::new(517),
        index: 0,
    };
    let request = Request::Item {
        kind: CallKind::Read,
        role,
        path: &[],
    };
    let options = CallOptions {
        to: CallTo::All,
        priority: Priority::NORMAL,
        answers: true,
        needs: WireVersion::new(1, 0),
    };
    let (mut seen, mut under_way) = (Seen::default(), None);
    let mut rest = data;
    while let [node, len, tail @ ..] = rest {
        let (message, next) = tail.split_at(tail.len().min(usize::from(*len % 32)));
        rest = next;
        match table.begin(&request, &options, &mut |_| Ok(())) {
            Ok(id) => under_way = Some(id),
            Err(e) => assert_eq!(e, BeginError::Busy),
        }
        let id = under_way.expect("one is under way");
        // the request, then at most one read of a node's info each
        let mut out = [0; 64];
        let sent = std::iter::from_fn(|| table.poll_send(&mut out)).count();
        assert!(sent <= 1 + NODES, "{sent} messages at once");
        seen.sent += sent;
        let from = NodeId(UNib32(u32::from(*node % 8)));
        seen.answers += usize::from(table.receive(from, message));

        let (mut index, mut nodes) = (0, 0);
        while let Some((next, _, answer)) = table.answer(id, index) {
            if let Answer::Value(bytes) = answer {
                assert!(bytes.len() <= ANSWER_LEN);
            }
            assert!(next > index);
            (index, nodes) = (next, nodes + 1);
        }
        assert!(nodes <= NODES);
        if *node > 0xF0 {
            seen.overflow += usize::from(table.overflow());
            table.end(id);
        }
    }
    seen
}
