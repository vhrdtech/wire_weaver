//! Whose time a node takes, and how far it may step (CBUS-25).

use ww_chorus_api::{NodeId, TimeQuality};
use ww_clock_fit::Fit;
use ww_si::Micros;
use ww_si::origins::DeviceMicros;

use super::bounded::saturated;
use super::{NODES, SILENCE, drift_since};

/// A leader that sends again after this long, in µs, may have any time: the one before went, or the node was away. A
/// standby waits for [SILENCE] by a crystal of its own, so this is shorter.
const GONE: u64 = SILENCE.get() as u64 - 500_000;

/// How long any time is taken at least once it is, in µs: a leader tells the first time of a new source two syncs after
/// the quality of it, and sends one a second or more.
const OPEN_FOR: u64 = 2_500_000;

/// The time leaders a node may follow, by node id: [Leaders::ALL] by default.
///
/// The list names every node that may ever be the leader, the standbys too, and those need the same list: a leader
/// without one gives way to a better clock that the others refuse. Give these nodes fixed ids: one from the allocator
/// may move to another board.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Leaders([u32; WORDS]);

const WORDS: usize = NODES / WORD;
const WORD: usize = u32::BITS as usize;

impl Leaders {
    /// Every node, and the host.
    pub const ALL: Leaders = Leaders([u32::MAX; WORDS]);

    /// Only `nodes`. `None` when one of them is no node id of CAN, 63 at most.
    pub const fn only(nodes: &[NodeId]) -> Option<Leaders> {
        let mut words = [0; WORDS];
        let mut rest = nodes;
        while let [node, others @ ..] = rest {
            let id = node.0.0 as usize;
            if id >= NODES {
                return None;
            }
            words[id / WORD] |= 1 << (id % WORD);
            rest = others;
        }
        Some(Leaders(words))
    }

    /// Whether `node` is one of them.
    pub fn contains(&self, node: NodeId) -> bool {
        let id = node.0.0 as usize;
        match self.0.get(id / WORD) {
            Some(word) => word & (1 << (id % WORD)) != 0,
            None => *self == Self::ALL,
        }
    }
}

/// A step of the bus's time that a node refuses.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RefusedStep {
    /// The leader that sends the time.
    pub leader: NodeId,
    /// How far it is from the time the node keeps.
    pub off: Micros<u32>,
}

/// Where the leader has its time from, as far as its quality tells.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Origin {
    Own,
    /// It took over with a worse quality: it carries on the time of the leader before, until it gives its own
    Before,
    /// Its own quality got worse. When it gets better again, its time has no reason to be another one
    Worse,
}

/// The settings, and what the node refuses by them.
pub(super) struct Limits {
    pub(super) leaders: Leaders,
    /// The last sync of a node that isn't one of `leaders`, and its raw µs
    stranger: Option<(NodeId, u64)>,
    pub(super) step_max: Option<Micros<u32>>,
    /// The line of the time taken last, once enough pairs agreed on it
    line: Option<Fit>,
    /// Any time is taken until there is a new `line`, and up to this at least, in raw µs
    open_until: Option<u64>,
    origin: Origin,
    /// How far the leader's time is off, while it is refused
    pub(super) step: Option<Micros<u32>>,
}

impl Limits {
    pub(super) const fn new() -> Self {
        Limits {
            leaders: Leaders::ALL,
            stranger: None,
            step_max: None,
            line: None,
            open_until: None,
            origin: Origin::Own,
            step: None,
        }
    }

    /// Whether a sync of `from` counts. One that doesn't is noted.
    pub(super) fn may_lead(&mut self, now: DeviceMicros<u64>, from: NodeId) -> bool {
        let may_lead = self.leaders.contains(from);
        if !may_lead {
            self.stranger = Some((from, now.raw()));
        }
        may_lead
    }

    pub(super) fn stranger(&self, now: DeviceMicros<u64>) -> Option<NodeId> {
        let (from, at) = self.stranger?;
        (now.raw().saturating_sub(at) < u64::from(SILENCE.get())).then_some(from)
    }

    /// A sync of `quality` comes from the leader, `silence` µs after the last one that the node followed, which was of
    /// `before`, and of another leader if `is_another`. No `silence` when this node was the leader.
    pub(super) fn heard_after(
        &mut self,
        now: DeviceMicros<u64>,
        silence: Option<u64>,
        is_another: bool,
        before: TimeQuality,
        quality: TimeQuality,
    ) {
        // a time that lost its source gives way to the first one with a source, but a leader whose step is refused
        // doesn't get it through by a worse quality in between
        let has_source_again = quality < before
            && match self.origin {
                Origin::Own => false,
                Origin::Before => true,
                Origin::Worse => is_another,
            };
        if has_source_again || silence.is_none_or(|silence| silence >= GONE) {
            self.open(now);
        }
        self.origin = match self.origin {
            _ if silence.is_none() || quality < before => Origin::Own,
            Origin::Own if quality == before => Origin::Own,
            _ if is_another => Origin::Before,
            Origin::Own => Origin::Worse,
            origin => origin,
        };
    }

    /// The next time is taken, however far it is off.
    pub(super) fn open(&mut self, now: DeviceMicros<u64>) {
        self.open_until = Some(now.raw() + OPEN_FOR);
    }

    /// Whether the time `shared` at `local` is too far from the line, both in ns.
    pub(super) fn refuses(&mut self, shared: u64, local: u64) -> bool {
        self.step = match (self.step_max, &self.line) {
            (Some(max), Some(line)) if self.open_until.is_none() => {
                let off = line.shared_at(local).abs_diff(shared as i64);
                // the node's own crystal may be what is off
                let limit = u64::from(max.get()) * 1000 + drift_since(line, local);
                (off > limit).then(|| saturated(off.div_ceil(1000)))
            }
            _ => None,
        };
        self.is_refusing()
    }

    /// The node goes by `line` with a pair at `local`, in ns. It `is_settled` once enough pairs agreed on it.
    pub(super) fn took(&mut self, line: &Fit, local: u64, is_settled: bool) {
        self.step = None;
        if is_settled {
            self.line = Some(*line);
            self.open_until = self.open_until.filter(|until| local / 1000 < *until);
        }
    }

    pub(super) const fn is_refusing(&self) -> bool {
        self.step.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::shrink_wrap::UNib32;

    fn node(id: u32) -> NodeId {
        NodeId(UNib32(id))
    }

    #[test]
    fn a_list_has_its_nodes_only() {
        const LIST: Leaders =
            Leaders::only(&[NodeId(UNib32(0)), NodeId(UNib32(33))]).expect("node ids of CAN");
        let listed: Vec<u32> = (0..100).filter(|id| LIST.contains(node(*id))).collect();
        assert_eq!(listed, [0, 33]);
        assert!((0..100).all(|id| Leaders::ALL.contains(node(id))));
        assert_eq!(Leaders::only(&[node(3), node(64)]), None);
        let none = Leaders::only(&[]).expect("no id to refuse");
        assert!(!none.contains(node(0)));
        assert!(!none.contains(node(u32::MAX)));
    }
}
