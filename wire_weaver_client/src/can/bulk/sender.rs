//! What the sender of a bulk transfer does next, sans-IO: which chunk, when to ask, whom to wait for.

use std::collections::BTreeMap;
use std::time::Duration;

use wire_weaver::shrink_wrap::UNib32;
use ww_chorus::bulk::{BulkError, ChunkIndex, HOLD, Progress};
use ww_chorus::ww_chorus_api::NodeId;

use super::NodeStatus;

/// The most chunks sent between two questions, whatever window the nodes have.
const BURST_MAX: u32 = 4096;

/// Between two questions when there is nothing to send: a node checks what it has, or doesn't answer.
const ASK_PAUSE: Duration = Duration::from_millis(100);

/// Questions in a row without an answer after which the others go on without the node.
const MISSED_MAX: u32 = 2;

/// Questions in a row a node must have missed, or answered without getting further, before it is given up. The time for
/// it alone is not enough: on a slow bus a burst takes longer.
const GIVE_UP_QUESTIONS: u32 = 3;

/// Times a node may start over without getting further than ever before, until it is given up: one that restarts at the
/// same place each time would take the whole for ever.
const FALLS_MAX: u32 = 3;

/// Bursts in a row a node may hold back most of the others before they go on without it.
const LAG_MAX: u32 = 3;

/// How long a node may be busy with another transfer: one whose sender is gone is given up for dead after [HOLD].
const BUSY_WAIT: Duration = Duration::from_micros(HOLD.get() + 2_000_000);

/// How much slower than its share of the bus the transfer goes, in eighths: not at all.
pub(super) const FULL_PACE: u32 = 8;
/// 64 times slower.
const SLOWEST_PACE: u32 = 64 * FULL_PACE;

/// How long things may take.
#[derive(Copy, Clone, Debug)]
pub(super) struct Limits {
    /// For the answers to a question
    pub(super) report_wait: Duration,
    /// Without a word from a node
    pub(super) silent_after: Duration,
    /// Without progress of a node that answers
    pub(super) patience: Duration,
}

/// What to do next.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Send this chunk.
    Chunk(u32),
    /// Ask every node, with the offer when `announce`. [Sender::asked] is told when it is sent.
    Ask { round: u8, announce: bool },
    /// Nothing before this time, or the next report.
    Wait(Duration),
    /// Every node has its verdict.
    Finished,
}

#[derive(Copy, Clone, Debug)]
enum Phase {
    Ask,
    Asked { until: Duration },
    Burst { at: u32, limit: u32 },
    Pause { until: Duration },
    Finished,
}

/// What a node said last.
#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    /// Nothing yet
    Unheard,
    NotHere,
    Receiving {
        next: u32,
        window: u32,
        have: Vec<u8>,
    },
    Checking,
    /// Another transfer runs there, since this time
    Busy(Duration),
    Done,
    Failed(BulkError),
}

impl State {
    /// The first chunk it misses, or one after all `chunks` when it checks them. `None` while it takes none.
    fn place(&self, chunks: u32) -> Option<u32> {
        match self {
            State::Receiving { next, .. } => Some(*next),
            State::Checking => Some(chunks.saturating_add(1)),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct Node {
    state: State,
    /// When it was heard last, or the transfer started
    heard: Duration,
    /// When it got further last
    moved: Duration,
    /// Reports in a row without getting further
    still: u32,
    /// Where it was when it said so last, see [State::place]
    place: Option<u32>,
    /// The furthest it ever was
    furthest: u32,
    /// Times it started over since it was there
    falls: u32,
    /// Answered the last question
    answered: bool,
    /// Questions in a row it didn't answer
    missed: u32,
    /// Its writer had no room for chunks of the last burst
    dropped: bool,
    /// Chunks its writer had no room for, by its last report
    drops: u32,
    /// It began to take chunks after the last plan
    joined: bool,
    /// It has its turn when the others are done
    behind: bool,
    /// `next` at the last plan
    before: u32,
    /// Bursts in a row it held back most others
    lag: u32,
    /// It takes chunks, answers and has no verdict, at the last plan
    live: bool,
}

impl Node {
    fn new(now: Duration) -> Self {
        Node {
            state: State::Unheard,
            heard: now,
            moved: now,
            still: 0,
            place: None,
            furthest: 0,
            falls: 0,
            answered: false,
            missed: 0,
            dropped: false,
            drops: 0,
            joined: false,
            behind: false,
            before: 0,
            lag: 0,
            live: false,
        }
    }

    /// The first chunk it misses, and the one after the last it would take now. `None` while it takes none.
    fn window(&self) -> Option<(u32, u32)> {
        match &self.state {
            // a window of 0 is a fault of the node, and would leave no burst for the others
            State::Receiving { next, window, .. } if *window > 0 => {
                Some((*next, next.saturating_add(*window)))
            }
            _ => None,
        }
    }

    fn wants(&self, chunk: u32) -> bool {
        let State::Receiving { next, window, have } = &self.state else {
            return false;
        };
        let Some(ahead) = chunk.checked_sub(*next).filter(|ahead| ahead < window) else {
            return false;
        };
        let has = have.get(ahead as usize / 8);
        !has.is_some_and(|byte| byte & (1 << (ahead % 8)) != 0)
    }

    fn responds(&self) -> bool {
        self.missed < MISSED_MAX
    }

    /// The verdict, `None` while the transfer goes on for it.
    fn verdict(&self, now: Duration, limits: &Limits) -> Option<NodeStatus> {
        let passed = |since: Duration| now.saturating_sub(since);
        match &self.state {
            State::Done => return Some(NodeStatus::Done),
            State::Failed(error) => return Some(NodeStatus::Failed(*error)),
            State::Busy(since) if passed(*since) >= BUSY_WAIT => {
                return Some(NodeStatus::Failed(BulkError::Busy));
            }
            _ => {}
        }
        if self.missed >= GIVE_UP_QUESTIONS && passed(self.heard) >= limits.silent_after {
            return Some(NodeStatus::Silent);
        }
        if self.falls >= FALLS_MAX {
            return Some(NodeStatus::Stuck);
        }
        let has_its_turn_later = self.behind && self.window().is_some();
        let waits = has_its_turn_later || matches!(self.state, State::Busy(_));
        if !waits && self.still >= GIVE_UP_QUESTIONS && passed(self.moved) >= limits.patience {
            return Some(NodeStatus::Stuck);
        }
        None
    }

    fn status(&self, now: Duration, limits: &Limits) -> NodeStatus {
        if let Some(verdict) = self.verdict(now, limits) {
            return verdict;
        }
        match &self.state {
            State::Unheard => NodeStatus::Unheard,
            State::Checking => NodeStatus::Checking,
            State::Receiving { next, .. } => {
                let next = ChunkIndex::new(UNib32(*next));
                if self.behind {
                    NodeStatus::Behind { next }
                } else {
                    NodeStatus::Receiving { next }
                }
            }
            _ => NodeStatus::Joining,
        }
    }

    /// Takes a new state, in a transfer of `chunks` chunks. One with a verdict of its own keeps it.
    fn set(&mut self, state: State, now: Duration, chunks: u32) {
        if matches!(self.state, State::Done | State::Failed(_)) {
            return;
        }
        let place = state.place(chunks);
        let fell = place
            .zip(self.place)
            .is_some_and(|(place, last)| place < last);
        // a node that starts over gets further from there: a large image takes longer than the patience
        let further = match place {
            Some(place) => self.place.is_none_or(|last| place > last),
            None => self.state == State::Unheard,
        };
        if further {
            self.moved = now;
            self.still = 0;
        } else {
            self.still = self.still.saturating_add(1);
        }
        if fell {
            self.falls = self.falls.saturating_add(1);
        }
        if let Some(place) = place {
            self.place = Some(place);
            if place > self.furthest {
                self.furthest = place;
                self.falls = 0;
            }
        }
        if let State::Receiving { next, .. } = &state
            && (fell || !matches!(self.state, State::Receiving { .. }))
        {
            self.joined = true;
            self.before = *next;
        }
        self.state = state;
    }
}

/// The sender of one transfer. Times are since any fixed moment.
#[derive(Debug)]
pub(super) struct Sender {
    chunks: u32,
    limits: Limits,
    /// Nobody else than the nodes named at the start is expected
    complete: bool,
    nodes: BTreeMap<NodeId, Node>,
    phase: Phase,
    started: Duration,
    round: u8,
    /// Questions asked
    questions: u32,
    asked: Duration,
    /// Chunks were sent
    sending: bool,
    pace: u32,
}

impl Sender {
    /// A transfer of `chunks` chunks to the nodes `expected`, and to whoever else answers. With `complete` nobody else
    /// is waited for.
    pub(super) fn new(
        chunks: u32,
        expected: impl IntoIterator<Item = NodeId>,
        complete: bool,
        limits: Limits,
        now: Duration,
    ) -> Self {
        Sender {
            chunks,
            limits,
            complete,
            nodes: expected
                .into_iter()
                .map(|node| (node, Node::new(now)))
                .collect(),
            phase: Phase::Ask,
            started: now,
            round: 0,
            questions: 0,
            asked: now,
            sending: false,
            pace: FULL_PACE,
        }
    }

    /// What to do at `now`. Asked again after each step is done and each report, and at the time of a
    /// [Step::Wait].
    pub(super) fn poll(&mut self, now: Duration) -> Step {
        loop {
            match self.phase {
                Phase::Ask => return self.ask(now),
                Phase::Asked { until } => {
                    if now < until && !self.all_answered(now) {
                        return Step::Wait(until);
                    }
                    self.phase = self.plan(now);
                }
                Phase::Burst { at, limit } => {
                    if let Some(chunk) = (at..limit).find(|chunk| self.wanted(*chunk)) {
                        self.phase = Phase::Burst {
                            at: chunk + 1,
                            limit,
                        };
                        return Step::Chunk(chunk);
                    }
                    self.phase = Phase::Ask;
                }
                Phase::Pause { until } => {
                    if now < until {
                        return Step::Wait(until);
                    }
                    self.phase = Phase::Ask;
                }
                Phase::Finished => return Step::Finished,
            }
        }
    }

    /// The question of the last [Step::Ask] is on its way: the time for the answers starts.
    pub(super) fn asked(&mut self, now: Duration) {
        self.asked = now;
        if let Phase::Asked { until } = &mut self.phase {
            *until = now + self.limits.report_wait;
        }
    }

    /// Takes a node's answer to question `round`. One to an older question than the last two is out of date.
    pub(super) fn report(
        &mut self,
        now: Duration,
        from: NodeId,
        round: u8,
        progress: &Progress<'_>,
    ) {
        let age = self.round.wrapping_sub(round);
        let node = self.nodes.entry(from).or_insert_with(|| Node::new(now));
        if age > 1 || (age == 1 && node.answered) {
            return;
        }
        if !node.responds() {
            // it may have fallen far behind meanwhile
            node.joined = true;
        }
        node.heard = now;
        node.missed = 0;
        node.answered = age == 0;
        let state = match progress {
            Progress::NotHere => State::NotHere,
            Progress::Receiving {
                dropped,
                next,
                window,
                have,
            } => {
                let drops = dropped.get().0;
                // fewer than before: it started over
                node.dropped |= drops > 0 && drops != node.drops;
                node.drops = drops;
                State::Receiving {
                    next: next.get().0.min(self.chunks),
                    window: window.get().0,
                    have: have.0.to_vec(),
                }
            }
            Progress::Checking => State::Checking,
            Progress::Done => State::Done,
            Progress::Failed(BulkError::Busy) => match node.state {
                State::Busy(since) => State::Busy(since),
                _ => State::Busy(now),
            },
            Progress::Failed(error) => State::Failed(*error),
            // a newer node says something new: it is alive, and there is nothing to send it
            Progress::Unknown(_) => State::Checking,
        };
        node.set(state, now, self.chunks);
    }

    /// How much slower than its share of the bus to go, in eighths, 8 and more: the nodes' writers set it.
    pub(super) fn pace(&self) -> u32 {
        self.pace
    }

    /// Every node heard of or expected, and how it is.
    pub(super) fn statuses(&self, now: Duration) -> BTreeMap<NodeId, NodeStatus> {
        let status = |node: &Node| node.status(now, &self.limits);
        self.nodes
            .iter()
            .map(|(id, node)| (*id, status(node)))
            .collect()
    }

    fn ask(&mut self, now: Duration) -> Step {
        let limits = &self.limits;
        let offer = |node: &Node| {
            matches!(node.state, State::Unheard | State::NotHere | State::Busy(_))
                && node.verdict(now, limits).is_none()
        };
        let announce =
            self.questions == 0 || self.nodes.is_empty() || self.nodes.values().any(offer);
        for node in self.nodes.values_mut() {
            node.answered = false;
        }
        self.round = self.round.wrapping_add(1);
        self.questions = self.questions.saturating_add(1);
        self.phase = Phase::Asked {
            until: now + self.limits.report_wait,
        };
        self.asked = now;
        Step::Ask {
            round: self.round,
            announce,
        }
    }

    /// Whether waiting longer brings nothing.
    fn all_answered(&self, now: Duration) -> bool {
        if self.nodes.is_empty() || (self.questions == 1 && !self.complete) {
            return false;
        }
        let open = |node: &&Node| node.verdict(now, &self.limits).is_none();
        let mut open = self.nodes.values().filter(open).peekable();
        if open.peek().is_none() {
            return true;
        }
        // with nobody who responds, one of the silent ones may still
        let mut responding = open.filter(|node| node.responds()).peekable();
        responding.peek().is_some() && responding.all(|node| node.answered)
    }

    fn wanted(&self, chunk: u32) -> bool {
        let mut nodes = self.nodes.values();
        nodes.any(|node| node.live && node.wants(chunk))
    }

    /// The next burst, from what the nodes said.
    fn plan(&mut self, now: Duration) -> Phase {
        let limits = self.limits;
        for node in self.nodes.values_mut().filter(|node| !node.answered) {
            node.missed = node.missed.saturating_add(1);
        }
        let ended = if self.nodes.is_empty() {
            let waited = now.saturating_sub(self.started) >= limits.silent_after;
            self.questions >= GIVE_UP_QUESTIONS && waited
        } else {
            let mut nodes = self.nodes.values();
            nodes.all(|node| node.verdict(now, &limits).is_some())
        };
        if ended {
            return Phase::Finished;
        }
        let pause = Phase::Pause {
            until: self.asked + ASK_PAUSE,
        };
        // a node that is given up may still take a chunk another one wants, but none is sent for it
        for node in self.nodes.values_mut() {
            let takes = node.window().is_some() && node.responds();
            node.live = takes && node.verdict(now, &limits).is_none();
        }
        let mut nodes: Vec<&mut Node> = self.nodes.values_mut().filter(|node| node.live).collect();
        sort_out(&mut nodes, self.sending);
        self.pace = next_pace(self.pace, &mut nodes);

        let mut burst: Option<(u32, u32)> = None;
        for (next, end) in nodes
            .iter()
            .filter(|node| !node.behind)
            .filter_map(|node| node.window())
        {
            burst = Some(burst.map_or((next, end), |(base, limit)| {
                (base.min(next), limit.min(end))
            }));
        }
        for node in &mut nodes {
            if node.behind {
                node.moved = now;
                node.still = 0;
            }
        }
        let Some((base, limit)) = burst else {
            return pause;
        };
        let limit = limit.min(base.saturating_add(BURST_MAX)).min(self.chunks);
        if !(base..limit).any(|chunk| self.wanted(chunk)) {
            return pause;
        }
        self.sending = true;
        Phase::Burst { at: base, limit }
    }
}

/// The first chunk `node` misses, 0 while it takes none.
fn next_of(node: &Node) -> u32 {
    node.window().map_or(0, |(next, _)| next)
}

/// Decides who holds the others back no longer, and who has its turn. `nodes` take chunks and answer.
fn sort_out(nodes: &mut [&mut Node], sending: bool) {
    let mut nexts: Vec<u32> = nodes
        .iter()
        .filter(|node| !node.joined && !node.behind)
        .map(|node| next_of(node))
        .collect();
    nexts.sort_unstable();
    let lead = nexts.last().copied();
    // half of the nodes are there or further
    let middle = nexts.get(nexts.len() / 2).copied().unwrap_or(0);
    for node in nodes.iter_mut() {
        let Some((next, end)) = node.window() else {
            continue;
        };
        let window = end - next;
        let advanced = next.saturating_sub(node.before);
        node.before = next;
        if std::mem::take(&mut node.joined) {
            // before the first burst, the one that has least comes first: each chunk goes out once
            node.behind = sending && lead.is_some_and(|lead| end <= lead);
            node.lag = 0;
            continue;
        }
        if node.behind {
            continue;
        }
        let holds_back =
            advanced < (window / 8).max(1) && middle.saturating_sub(next) >= window / 2;
        node.lag = if holds_back { node.lag + 1 } else { 0 };
        if node.lag >= LAG_MAX {
            node.behind = true;
            node.lag = 0;
        }
    }
    let served = nodes.iter().filter(|node| !node.behind);
    if let Some(base) = served.map(|node| next_of(node)).min() {
        // one that got chunks beside the others and caught up is one of them again
        for node in nodes.iter_mut() {
            node.behind &= next_of(node) < base;
        }
    } else {
        for node in nodes.iter_mut() {
            node.behind = false;
        }
    }
}

/// Half the speed when half of the served nodes had no room for chunks, and a little faster when none had.
fn next_pace(pace: u32, nodes: &mut [&mut Node]) -> u32 {
    let (mut served, mut full) = (0, 0);
    for node in nodes {
        let dropped = std::mem::take(&mut node.dropped);
        if !node.behind {
            served += 1;
            full += u32::from(dropped);
        }
    }
    if full == 0 {
        (pace - pace.div_ceil(FULL_PACE)).max(FULL_PACE)
    } else if full * 2 >= served {
        (pace * 2).min(SLOWEST_PACE)
    } else {
        pace
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
    use ww_chorus::bulk::ChunkCount;

    const LIMITS: Limits = Limits {
        report_wait: ms(50),
        silent_after: ms(1000),
        patience: ms(3000),
    };

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn id(node: u32) -> NodeId {
        NodeId(UNib32(node))
    }

    fn sender(chunks: u32, nodes: &[u32]) -> Sender {
        let nodes = nodes.iter().copied().map(id);
        Sender::new(chunks, nodes, true, LIMITS, Duration::ZERO)
    }

    fn receiving(next: u32, window: u32, have: &[u8], dropped: u32) -> Progress<'_> {
        Progress::Receiving {
            dropped: ChunkCount::new(UNib32(dropped)),
            next: ChunkIndex::new(UNib32(next)),
            window: ChunkCount::new(UNib32(window)),
            have: TailBytes(have),
        }
    }

    /// The next question, after the chunks before it. The time goes on where the sender waits.
    fn until_ask(sender: &mut Sender, now: &mut Duration) -> (Vec<u32>, u8, bool) {
        let mut chunks = Vec::new();
        for _ in 0..10_000 {
            match sender.poll(*now) {
                Step::Chunk(chunk) => chunks.push(chunk),
                Step::Ask { round, announce } => {
                    sender.asked(*now);
                    return (chunks, round, announce);
                }
                Step::Wait(until) => *now = until,
                Step::Finished => panic!("finished after {chunks:?}"),
            }
        }
        panic!("no question after {} chunks", chunks.len());
    }

    fn until_finished(sender: &mut Sender, now: &mut Duration) {
        for _ in 0..10_000 {
            match sender.poll(*now) {
                Step::Ask { .. } => sender.asked(*now),
                Step::Wait(until) => *now = until,
                Step::Chunk(chunk) => panic!("chunk {chunk} for nobody"),
                Step::Finished => return,
            }
        }
        panic!("no end");
    }

    #[test]
    fn sends_only_what_somebody_misses() {
        let (mut sender, mut now) = (sender(8, &[1, 2]), Duration::ZERO);
        let (chunks, round, announce) = until_ask(&mut sender, &mut now);
        assert_eq!((chunks, announce), (vec![], true));
        for node in [1, 2] {
            sender.report(now, id(node), round, &receiving(0, 32, &[], 0));
        }
        let (chunks, round, announce) = until_ask(&mut sender, &mut now);
        assert_eq!((chunks, announce), ((0..8).collect(), false));

        // node 1 misses 2 and 5, node 2 misses 5 and 7
        sender.report(now, id(1), round, &receiving(2, 32, &[0b11_0110], 0));
        sender.report(now, id(2), round, &receiving(5, 32, &[0b010], 0));
        let (chunks, round, _) = until_ask(&mut sender, &mut now);
        assert_eq!(chunks, [2, 5, 7]);

        for node in [1, 2] {
            sender.report(now, id(node), round, &Progress::Done);
        }
        until_finished(&mut sender, &mut now);
        let done = sender.statuses(now);
        assert!(
            done.values().all(|status| *status == NodeStatus::Done),
            "{done:?}"
        );
    }

    #[test]
    fn a_silent_node_holds_nobody_up_and_gets_its_verdict() {
        let (mut sender, mut now) = (sender(8, &[1, 2]), Duration::ZERO);
        let (_, round, _) = until_ask(&mut sender, &mut now);
        sender.report(now, id(1), round, &receiving(0, 32, &[], 0));
        let (chunks, round, announce) = until_ask(&mut sender, &mut now);
        assert_eq!((chunks.len(), announce), (8, true));
        assert_eq!(now, ms(50), "waited for node 2 once");
        sender.report(now, id(1), round, &Progress::Done);
        until_finished(&mut sender, &mut now);
        let statuses = sender.statuses(now);
        assert_eq!(statuses[&id(1)], NodeStatus::Done);
        assert_eq!(statuses[&id(2)], NodeStatus::Silent);
        assert!((ms(1000)..ms(1300)).contains(&now), "gave up at {now:?}");
    }

    #[test]
    fn a_late_node_has_its_turn_after_the_others() {
        let (mut sender, mut now) = (sender(64, &[1]), Duration::ZERO);
        let (_, round, _) = until_ask(&mut sender, &mut now);
        sender.report(now, id(1), round, &receiving(0, 32, &[], 0));
        let (_, round, _) = until_ask(&mut sender, &mut now);
        sender.report(now, id(1), round, &receiving(32, 32, &[], 0));
        sender.report(now, id(2), round, &Progress::NotHere);
        let (chunks, round, announce) = until_ask(&mut sender, &mut now);
        assert_eq!((chunks, announce), ((32..64).collect(), true));

        // node 1 lost the last one; node 2 begins
        sender.report(now, id(1), round, &receiving(63, 32, &[], 0));
        sender.report(now, id(2), round, &receiving(0, 32, &[], 0));
        let next = ChunkIndex::new(UNib32(0));
        let (chunks, round, _) = until_ask(&mut sender, &mut now);
        assert_eq!(chunks, [63]);
        assert_eq!(sender.statuses(now)[&id(2)], NodeStatus::Behind { next });

        sender.report(now, id(1), round, &Progress::Done);
        sender.report(now, id(2), round, &receiving(0, 32, &[], 0));
        let (chunks, _, _) = until_ask(&mut sender, &mut now);
        assert_eq!(chunks, (0..32).collect::<Vec<_>>());
    }

    #[test]
    fn a_node_that_gets_nowhere_is_left_behind_and_then_stuck() {
        let (mut sender, mut now) = (sender(1000, &[1, 2, 3]), Duration::ZERO);
        let mut done = 0;
        let mut rounds = 0;
        while done < 1000 {
            let (chunks, round, _) = until_ask(&mut sender, &mut now);
            // the others take all they are sent
            done = chunks.last().map_or(done, |last| done.max(last + 1));
            for node in [1, 2] {
                sender.report(now, id(node), round, &receiving(done, 32, &[], 0));
            }
            sender.report(now, id(3), round, &receiving(0, 32, &[], 0));
            rounds += 1;
            assert!(rounds < 40, "the slow node holds the others at {done}");
        }
        let (_, round, _) = until_ask(&mut sender, &mut now);
        for node in [1, 2] {
            sender.report(now, id(node), round, &Progress::Done);
        }
        let end = now + ms(5000);
        while sender.poll(now) != Step::Finished {
            assert!(now < end, "{:?}", sender.statuses(now));
            now += ms(10);
            let round = sender.round;
            sender.report(now, id(3), round, &receiving(0, 32, &[], 0));
        }
        assert_eq!(sender.statuses(now)[&id(3)], NodeStatus::Stuck);
    }

    /// Polls every 10 ms, node 1 answering with what `says` tells for each time, and returns the end.
    fn until_verdict<'a>(
        sender: &mut Sender,
        mut says: impl FnMut(u32) -> Progress<'a>,
    ) -> Duration {
        let mut now = Duration::ZERO;
        for turn in 0..1000 {
            if sender.poll(now) == Step::Finished {
                return now;
            }
            now += ms(10);
            let round = sender.round;
            sender.report(now, id(1), round, &says(turn));
        }
        panic!("no end: {:?}", sender.statuses(now));
    }

    #[test]
    fn a_node_that_loses_the_transfer_again_and_again_is_stuck() {
        let mut sender = sender(1000, &[1]);
        let end = until_verdict(&mut sender, |turn| match turn % 2 {
            0 => Progress::NotHere,
            _ => receiving(0, 32, &[], 0),
        });
        assert_eq!(sender.statuses(end)[&id(1)], NodeStatus::Stuck);
        assert!((ms(3000)..ms(3300)).contains(&end), "gave up at {end:?}");
    }

    #[test]
    fn a_node_that_restarts_at_the_same_place_is_stuck() {
        let mut sender = sender(1000, &[1]);
        // ten chunks further each time, and from the start after 200
        let end = until_verdict(&mut sender, |turn| receiving(turn % 21 * 10, 32, &[], 0));
        assert_eq!(sender.statuses(end)[&id(1)], NodeStatus::Stuck);
        assert!((ms(600)..ms(900)).contains(&end), "gave up at {end:?}");
    }

    #[test]
    fn a_node_that_restarts_once_has_the_time_it_needs() {
        let mut sender = sender(1000, &[1]);
        // from the start again after 900 chunks: longer than the patience until it is there again
        let end = until_verdict(&mut sender, |turn| match turn {
            0..=90 => receiving(turn * 10, 32, &[], 0),
            91..=590 => receiving((turn - 91) * 2, 32, &[], 0),
            _ => Progress::Done,
        });
        assert_eq!(sender.statuses(end)[&id(1)], NodeStatus::Done);
    }

    #[test]
    fn a_node_without_a_window_holds_nobody_up() {
        let (mut sender, mut now) = (sender(64, &[1, 2]), Duration::ZERO);
        let (_, round, _) = until_ask(&mut sender, &mut now);
        sender.report(now, id(1), round, &receiving(0, 32, &[], 0));
        sender.report(now, id(2), round, &receiving(0, 0, &[], 0));
        for next in [32, 64] {
            let (chunks, round, _) = until_ask(&mut sender, &mut now);
            assert_eq!(chunks, (next - 32..next).collect::<Vec<_>>());
            sender.report(now, id(1), round, &receiving(next, 32, &[], 0));
            sender.report(now, id(2), round, &receiving(0, 0, &[], 0));
        }
        let round = sender.round;
        sender.report(now, id(1), round, &Progress::Done);
        while sender.poll(now) != Step::Finished {
            assert!(now < ms(5000), "{:?}", sender.statuses(now));
            now += ms(10);
            let round = sender.round;
            sender.report(now, id(2), round, &receiving(0, 0, &[], 0));
        }
        assert_eq!(sender.statuses(now)[&id(1)], NodeStatus::Done);
        assert_eq!(sender.statuses(now)[&id(2)], NodeStatus::Stuck);
    }

    #[test]
    fn a_stuck_node_with_a_small_window_falls_behind() {
        let (mut sender, mut now) = (sender(64, &[1, 2]), Duration::ZERO);
        let mut done = 0;
        for _ in 0..20 {
            let (chunks, round, _) = until_ask(&mut sender, &mut now);
            done = chunks.last().map_or(done, |last| done.max(last + 1));
            sender.report(now, id(1), round, &receiving(done, 32, &[], 0));
            sender.report(now, id(2), round, &receiving(0, 4, &[], 0));
        }
        assert_eq!(done, 64);
    }

    #[test]
    fn a_full_writer_slows_the_pace_until_it_keeps_up() {
        let (mut sender, mut now) = (sender(1000, &[1]), Duration::ZERO);
        let (_, round, _) = until_ask(&mut sender, &mut now);
        sender.report(now, id(1), round, &receiving(0, 32, &[], 9));
        let (_, round, _) = until_ask(&mut sender, &mut now);
        assert_eq!(sender.pace(), 2 * FULL_PACE);
        sender.report(now, id(1), round, &receiving(32, 32, &[], 9));
        until_ask(&mut sender, &mut now);
        assert_eq!(sender.pace(), 2 * FULL_PACE - 2);
        for _ in 0..20 {
            let round = sender.round;
            sender.report(now, id(1), round, &receiving(64, 32, &[], 9));
            until_ask(&mut sender, &mut now);
        }
        assert_eq!(sender.pace(), FULL_PACE);
    }

    #[test]
    fn a_report_to_an_old_question_is_ignored() {
        let (mut sender, mut now) = (sender(8, &[1]), Duration::ZERO);
        let (_, first, _) = until_ask(&mut sender, &mut now);
        sender.report(now, id(1), first, &receiving(0, 32, &[], 0));
        until_ask(&mut sender, &mut now);
        let (_, third, _) = until_ask(&mut sender, &mut now);
        sender.report(now, id(1), third, &receiving(8, 32, &[], 0));
        sender.report(now, id(1), first, &Progress::Failed(BulkError::Write));
        let next = ChunkIndex::new(UNib32(8));
        assert_eq!(sender.statuses(now)[&id(1)], NodeStatus::Receiving { next });
    }

    #[test]
    fn nobody_at_all_ends_it() {
        let (mut sender, mut now) = (sender(8, &[]), Duration::ZERO);
        until_finished(&mut sender, &mut now);
        assert!(sender.statuses(now).is_empty());
        assert!(now >= ms(1000), "ended at {now:?}");
    }
}
