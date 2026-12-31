//! The window of a reliable stream's sender: what is in flight, how much the host granted, when to ask it.
//!
//! [Window] holds no data, so every sender runs by the same rules: [Reliable](crate::tx::Reliable) over its store, a
//! server's stream made by a program that keeps the events itself. The sender asks [has_credit](Window::has_credit)
//! before each event, reports each one [sent](Window::sent), feeds the host's `Ack` and `Resend` to
//! [on_sideband](Window::on_sideband) and sends what [poll_query](Window::poll_query) gives.

use crate::Run;
use wire_weaver::shrink_wrap::UVlq64;
use ww_client_server::StreamSideband;

/// Grant a reliable stream starts with, before the host's first `Ack`.
pub const DEFAULT_INITIAL_GRANT: u64 = 4096;
/// How long a reliable stream with data in flight waits for an `Ack` before it asks with a `Query`.
pub const DEFAULT_QUERY_INTERVAL_MS: u64 = 200;

/// Events sent and not acknowledged yet, `(pos, end, bytes)` each, as sent: in position order, except what a sender
/// without a store sends twice. When more than `K` are in flight, the two neighbours with the fewest bytes are merged:
/// acknowledgements and resends then act on the merged range, a little later or a little more, never wrong.
#[derive(Debug, Clone)]
struct Flight<const K: usize> {
    entries: [(u64, u64, u64); K],
    len: usize,
}

impl<const K: usize> Flight<K> {
    const fn new() -> Self {
        Flight {
            entries: [(0, 0, 0); K],
            len: 0,
        }
    }

    fn bytes(&self) -> u64 {
        self.entries[..self.len].iter().map(|e| e.2).sum()
    }

    fn push(&mut self, pos: u64, end: u64, bytes: u64) {
        if K == 0 {
            return;
        }
        if self.len == K {
            if K == 1 {
                let e = &mut self.entries[0];
                *e = (e.0.min(pos), e.1.max(end), e.2 + bytes);
                return;
            }
            let i = (0..K - 1)
                .min_by_key(|&i| self.entries[i].2 + self.entries[i + 1].2)
                .unwrap_or(0);
            let next = self.entries[i + 1];
            let e = &mut self.entries[i];
            *e = (e.0.min(next.0), e.1.max(next.1), e.2 + next.2);
            self.entries.copy_within(i + 2..K, i + 1);
            self.len -= 1;
        }
        self.entries[self.len] = (pos, end, bytes);
        self.len += 1;
    }

    /// Everything that ends at or before `have` arrived: drop it, return its bytes.
    fn ack(&mut self, have: u64) -> u64 {
        let (mut kept, mut bytes) = (0, 0);
        for i in 0..self.len {
            let entry = self.entries[i];
            if entry.1 <= have {
                bytes += entry.2;
            } else {
                self.entries[kept] = entry;
                kept += 1;
            }
        }
        self.len = kept;
        bytes
    }

    /// Send again from `from`: drop what ends after it; returns where sending resumes (the start of a merged entry
    /// `from` falls into).
    fn rewind(&mut self, from: u64) -> u64 {
        let mut resume = from;
        let mut kept = 0;
        for i in 0..self.len {
            let entry = self.entries[i];
            if entry.0 >= from || entry.1 > from {
                resume = resume.min(entry.0);
            } else {
                self.entries[kept] = entry;
                kept += 1;
            }
        }
        self.len = kept;
        resume
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

/// Sending state of one run.
#[derive(Debug, Clone)]
struct RunTx<const K: usize> {
    /// Next position to send from
    next: u64,
    /// Every unit before it was acknowledged
    acked: u64,
    /// Highest end sent so far, what is below it is a resend
    high: u64,
    flight: Flight<K>,
}

impl<const K: usize> RunTx<K> {
    const fn at(pos: u64) -> Self {
        RunTx {
            next: pos,
            acked: pos,
            high: pos,
            flight: Flight::new(),
        }
    }

    /// Up to `have` arrived. An acknowledgement beyond what was sent is an overrun and changes nothing.
    ///
    /// What was sent goes up to `high`: after a go-back (a late `Resend` on a reordering link) `next` may be
    /// below what the host has, sending goes on after what it acknowledges.
    fn ack(&mut self, have: u64) -> WindowChange {
        if have > self.high {
            return WindowChange::OVERRUN;
        }
        if have <= self.acked {
            return WindowChange::NONE;
        }
        self.acked = have;
        self.next = self.next.max(have);
        WindowChange {
            acked: self.flight.ack(have),
            ..WindowChange::NONE
        }
    }

    /// Go back to `from`; false when that is outside what was sent and not acknowledged.
    ///
    /// Not an acknowledgement: with explicit acknowledgements the host may have received more than its user code
    /// confirmed. Never back before what was acknowledged.
    fn rewind(&mut self, from: u64) -> bool {
        if from < self.acked || from > self.high {
            return false;
        }
        self.next = self.flight.rewind(from).max(self.acked);
        true
    }
}

#[derive(Debug, Clone)]
struct Backfill<const K: usize> {
    run: RunTx<K>,
    /// The live run's start: the backfill run ends right before it
    end: u64,
    /// The rest of the backlog is gone (the store dropped it): the run ends once what was sent is acknowledged
    tail_gone: bool,
}

/// What a host's sideband changed in a [Window].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowChange {
    /// Bytes acknowledged, no longer in flight.
    pub acked: u64,
    /// The host named a position outside what was sent: ignored, it is out of step.
    pub is_overrun: bool,
    /// A `Resend` was taken: the run to send again, and from which position.
    pub resend: Option<(Run, u64)>,
}

impl WindowChange {
    const NONE: WindowChange = WindowChange {
        acked: 0,
        is_overrun: false,
        resend: None,
    };
    const OVERRUN: WindowChange = WindowChange {
        is_overrun: true,
        ..WindowChange::NONE
    };

    fn and(self, other: WindowChange) -> WindowChange {
        WindowChange {
            acked: self.acked + other.acked,
            is_overrun: self.is_overrun || other.is_overrun,
            resend: self.resend.or(other.resend),
        }
    }
}

/// The window of one reliable stream, with up to `K` in-flight records per run (see the [module docs](self)).
#[derive(Debug, Clone)]
pub struct Window<const K: usize = 16> {
    attached: bool,
    live: RunTx<K>,
    backfill: Option<Backfill<K>>,
    grant: u64,
    initial_grant: u64,
    query_interval_ms: u64,
    last_heard_ms: Option<u64>,
    last_query_ms: Option<u64>,
    /// Tell the host with a `Query` right away (the backfill run ended early)
    query_now: bool,
    /// Such a `Query` was given out and the host was not heard since: asked again after the interval, also with
    /// nothing in flight, as it may not have been sent.
    is_unanswered: bool,
}

impl<const K: usize> Default for Window<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const K: usize> Window<K> {
    /// No host: nothing may be sent.
    pub const fn new() -> Self {
        Window {
            attached: false,
            live: RunTx::at(0),
            backfill: None,
            grant: DEFAULT_INITIAL_GRANT,
            initial_grant: DEFAULT_INITIAL_GRANT,
            query_interval_ms: DEFAULT_QUERY_INTERVAL_MS,
            last_heard_ms: None,
            last_query_ms: None,
            query_now: false,
            is_unanswered: false,
        }
    }

    /// Bytes in flight allowed before the host's first `Ack` ([DEFAULT_INITIAL_GRANT]).
    pub const fn set_initial_grant(&mut self, bytes: u64) {
        self.initial_grant = bytes;
    }

    /// How long to wait for an `Ack` with data in flight before a `Query` ([DEFAULT_QUERY_INTERVAL_MS]).
    pub const fn set_query_interval_ms(&mut self, ms: u64) {
        self.query_interval_ms = ms;
    }

    /// A host opened or resumed the stream: the live run from `live_from`, the backfill run up to there from
    /// `backfill_from`, nothing in flight, the grant the initial one.
    pub fn attach(&mut self, live_from: u64, backfill_from: Option<u64>) {
        self.attached = true;
        self.live = RunTx::at(live_from);
        self.backfill = backfill_from.map(|from| Backfill {
            run: RunTx::at(from),
            end: live_from,
            tail_gone: false,
        });
        self.query_now = false;
        self.is_unanswered = false;
        self.grant = self.initial_grant;
        self.last_heard_ms = None;
        self.last_query_ms = None;
    }

    /// The host closed the stream or the link went down: nothing is sent or in flight.
    pub fn detach(&mut self) {
        self.attached = false;
        self.live.flight.clear();
        self.backfill = None;
    }

    /// A new session without a host: no backfill run, positions from 0.
    pub(crate) fn restart(&mut self) {
        self.attached = false;
        self.live = RunTx::at(0);
        self.backfill = None;
    }

    /// A host has the stream open.
    pub fn is_attached(&self) -> bool {
        self.attached
    }

    /// A backfill run is going on.
    pub fn is_backfilling(&self) -> bool {
        self.backfill.is_some()
    }

    /// Bytes sent and not acknowledged, both runs.
    pub fn in_flight(&self) -> u64 {
        self.live.flight.bytes() + self.backfill.as_ref().map_or(0, |b| b.run.flight.bytes())
    }

    /// An event may be sent now, also one longer than what is left of the grant (the host grants room for at least
    /// its biggest item).
    pub fn has_credit(&self) -> bool {
        self.attached && self.in_flight() < self.grant
    }

    /// The run an event at `pos` belongs to: the backfill run before its end, else the live run.
    pub fn run_of(&self, pos: u64) -> Run {
        match &self.backfill {
            Some(b) if pos < b.end => Run::Backfill,
            _ => Run::Live,
        }
    }

    /// The positions `run` still sends, `None` for a backfill run that has none left.
    pub fn to_send(&self, run: Run) -> Option<(u64, u64)> {
        match run {
            Run::Live => Some((self.live.next, u64::MAX)),
            Run::Backfill => self
                .backfill
                .as_ref()
                .filter(|b| b.run.next < b.end && !b.tail_gone)
                .map(|b| (b.run.next, b.end)),
        }
    }

    /// Where the live run sends next.
    pub(crate) fn live_next(&self) -> u64 {
        self.live.next
    }

    /// Every unit before it was acknowledged: the backfill run's position while there is one, else the live run's.
    pub fn acked(&self) -> u64 {
        self.backfill
            .as_ref()
            .map_or(self.live.acked, |b| b.run.acked)
    }

    /// An event of `bytes` bytes was sent in `run`, its units from `pos` to `end`. True when it was sent before.
    pub fn sent(&mut self, run: Run, pos: u64, end: u64, bytes: u64) -> bool {
        let state = match (run, &mut self.backfill) {
            (Run::Backfill, Some(b)) => &mut b.run,
            _ => &mut self.live,
        };
        let is_resend = end <= state.high;
        // a sender without a store may send again what the host acknowledged meanwhile: no `Ack` names it any more
        if end > state.acked {
            state.flight.push(pos, end, bytes);
        }
        state.next = state.next.max(end);
        state.high = state.high.max(end);
        is_resend
    }

    /// The rest of the backlog is gone: the backfill run ends once what was sent of it is acknowledged.
    pub fn backfill_gone(&mut self) -> WindowChange {
        let Some(b) = &mut self.backfill else {
            return WindowChange::NONE;
        };
        b.tail_gone = true;
        let acked = b.run.acked;
        self.ack_backfill(acked)
    }

    /// Tell the host where the sender is: the next [poll_query](Self::poll_query) has a `Query` at once.
    pub fn ask_now(&mut self) {
        self.query_now = true;
    }

    /// The host's `Ack` or `Resend` at `now_ms`; other sideband commands change nothing.
    ///
    /// Without a time at hand (`None`) the host counts as heard at the next [poll_query](Self::poll_query).
    pub fn on_sideband(&mut self, sideband: &StreamSideband, now_ms: Option<u64>) -> WindowChange {
        if !self.attached {
            return WindowChange::NONE;
        }
        let (change, grant) = match *sideband {
            StreamSideband::Ack {
                have,
                backfill,
                grant,
            } => (self.on_ack(have.0, backfill.map(|b| b.0)), grant),
            StreamSideband::Resend { from, grant } => (self.on_resend(from.0), grant),
            _ => return WindowChange::NONE,
        };
        self.last_heard_ms = now_ms;
        self.last_query_ms = None;
        self.is_unanswered = false;
        if let Some(change) = change {
            self.grant = grant.get().0.into();
            change
        } else {
            WindowChange::OVERRUN
        }
    }

    /// None for an acknowledgement of the live run beyond what was sent: all of it is ignored.
    fn on_ack(&mut self, have: u64, backfill: Option<u64>) -> Option<WindowChange> {
        let live = self.live.ack(have);
        if live.is_overrun {
            return None;
        }
        let rest = match (backfill, &self.backfill) {
            (Some(b), Some(_)) => self.ack_backfill(b),
            // the host still waits for a backfill run that ended here: tell it
            (Some(_), None) => {
                self.query_now = true;
                WindowChange::NONE
            }
            // the host has no backfill run (any more): it got all of it
            (None, Some(b)) if b.run.next >= b.end => {
                let end = b.end;
                self.ack_backfill(end)
            }
            _ => WindowChange::NONE,
        };
        Some(live.and(rest))
    }

    /// None for a position outside what is in flight: the host is out of step (the backfill run it asks for ended
    /// here), a `Query` tells it.
    fn on_resend(&mut self, from: u64) -> Option<WindowChange> {
        let run = self.run_of(from);
        let state = match (run, &mut self.backfill) {
            (Run::Backfill, Some(b)) => &mut b.run,
            _ => &mut self.live,
        };
        if !state.rewind(from) {
            self.query_now = true;
            return None;
        }
        let next = state.next;
        if let (Run::Backfill, Some(b)) = (run, &mut self.backfill) {
            b.tail_gone = false;
        }
        Some(WindowChange {
            resend: Some((run, next)),
            ..WindowChange::NONE
        })
    }

    fn ack_backfill(&mut self, have: u64) -> WindowChange {
        let Some(b) = &mut self.backfill else {
            return WindowChange::NONE;
        };
        let change = b.run.ack(have);
        if change.is_overrun {
            return change;
        }
        if b.run.acked >= b.end {
            self.backfill = None;
        } else if b.tail_gone && b.run.acked >= b.run.next {
            self.backfill = None;
            self.query_now = true;
        }
        change
    }

    /// A `Query` to send at `now_ms`: events are in flight and the host was silent for the query interval (once per
    /// interval), or the backfill run ended early (its `backfill` is `None` then, the host reports the rest as lost).
    /// The host answers with an `Ack`; until it is heard the `Query` comes again once per interval, so one that
    /// could not be sent needs nothing from the caller.
    pub fn poll_query(&mut self, now_ms: u64) -> Option<StreamSideband> {
        if !self.attached {
            return None;
        }
        if core::mem::take(&mut self.query_now) {
            self.is_unanswered = true;
        } else {
            if !self.waits_for_host() {
                return None;
            }
            if self.last_query_ms.is_none() {
                self.last_heard_ms.get_or_insert(now_ms);
            }
            if self.query_at_ms().is_none_or(|at| now_ms < at) {
                return None;
            }
        }
        self.last_query_ms = Some(now_ms);
        Some(StreamSideband::Query {
            sent: UVlq64(self.live.next),
            backfill: self.backfill.as_ref().map(|b| UVlq64(b.run.next)),
        })
    }

    /// The host still has to acknowledge an event or answer a `Query`.
    fn waits_for_host(&self) -> bool {
        self.is_unanswered || self.in_flight() > 0
    }

    /// When [poll_query](Self::poll_query) has a `Query` if the host stays silent, 0 for at once; `None` while there
    /// is nothing to ask for.
    pub fn query_at_ms(&self) -> Option<u64> {
        if !self.attached {
            return None;
        }
        if self.query_now {
            return Some(0);
        }
        if !self.waits_for_host() {
            return None;
        }
        // never heard: poll_query starts to count
        let since = self.last_heard_ms.max(self.last_query_ms);
        Some(since.map_or(0, |since| since.saturating_add(self.query_interval_ms)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::shrink_wrap::UVlq32;
    use ww_si::Bytes;

    fn ack(have: u64, backfill: Option<u64>, grant: u32) -> StreamSideband {
        StreamSideband::Ack {
            have: UVlq64(have),
            backfill: backfill.map(UVlq64),
            grant: Bytes::new(UVlq32(grant)),
        }
    }

    fn resend(from: u64, grant: u32) -> StreamSideband {
        StreamSideband::Resend {
            from: UVlq64(from),
            grant: Bytes::new(UVlq32(grant)),
        }
    }

    fn live(grant: u64) -> Window<4> {
        let mut window = Window::new();
        window.set_initial_grant(grant);
        window.attach(0, None);
        window
    }

    #[test]
    fn sends_until_the_grant_is_in_flight() {
        let mut window = live(20);
        for pos in 0..2 {
            assert!(window.has_credit(), "room for event {pos}");
            window.sent(Run::Live, pos, pos + 1, 10);
        }
        assert!(!window.has_credit(), "the grant is in flight");
        let change = window.on_sideband(&ack(1, None, 20), Some(0));
        assert_eq!((change.acked, window.in_flight()), (10, 10));
        assert!(window.has_credit(), "an Ack made room");
    }

    #[test]
    fn merged_records_never_free_too_early() {
        let mut window = live(1_000);
        for pos in 0..9 {
            window.sent(Run::Live, pos, pos + 1, 10);
        }
        for have in 1..=9 {
            window.on_sideband(&ack(have, None, 1_000), Some(0));
            assert!(window.in_flight() >= (9 - have) * 10, "{have} acknowledged");
        }
        assert_eq!(window.in_flight(), 0);
    }

    #[test]
    fn what_goes_out_twice_after_its_ack_is_not_in_flight() {
        let mut window = live(100);
        window.sent(Run::Live, 0, 1, 10);
        window.sent(Run::Live, 1, 2, 10);
        let change = window.on_sideband(&resend(0, 100), Some(0));
        assert_eq!(change.resend, Some((Run::Live, 0)));
        window.on_sideband(&ack(2, None, 100), Some(0));
        assert!(window.sent(Run::Live, 0, 1, 10), "a resend");
        assert_eq!(window.in_flight(), 0);
        assert_eq!(window.to_send(Run::Live), Some((2, u64::MAX)));
    }

    #[test]
    fn an_ack_out_of_order_with_what_was_sent_frees_what_it_names() {
        let mut window = live(100);
        window.sent(Run::Live, 5, 6, 10);
        window.sent(Run::Live, 0, 1, 10);
        window.on_sideband(&ack(1, None, 100), Some(0));
        assert_eq!(window.in_flight(), 10, "the later one is still on its way");
        let change = window.on_sideband(&resend(1, 100), Some(0));
        assert_eq!(change.resend, Some((Run::Live, 1)));
        assert_eq!(window.in_flight(), 0);
    }

    #[test]
    fn a_resend_outside_the_window_is_answered_with_a_query() {
        let mut window = live(100);
        window.sent(Run::Live, 0, 1, 10);
        assert_eq!(
            window.on_sideband(&resend(9, 7), Some(0)),
            WindowChange::OVERRUN
        );
        assert_eq!(window.query_at_ms(), Some(0), "at once");
        assert!(window.poll_query(0).is_some());
        assert!(window.has_credit(), "its grant was ignored");
    }

    #[test]
    fn silence_is_asked_about_once_per_interval() {
        let mut window = live(100);
        assert_eq!(window.query_at_ms(), None, "nothing in flight");
        window.sent(Run::Live, 0, 1, 10);
        assert_eq!(window.poll_query(1_000), None, "starts to count");
        assert_eq!(window.query_at_ms(), Some(1_200));
        assert_eq!(window.poll_query(1_199), None);
        assert!(window.poll_query(1_200).is_some());
        assert_eq!(window.poll_query(1_399), None);
        assert!(window.poll_query(1_400).is_some());
        window.on_sideband(&ack(1, None, 100), Some(1_450));
        assert_eq!(window.query_at_ms(), None);
    }

    #[test]
    fn a_backfill_run_that_ends_early_is_told() {
        let mut window: Window<4> = Window::new();
        window.attach(10, Some(0));
        assert_eq!(window.run_of(3), Run::Backfill);
        window.sent(Run::Backfill, 0, 4, 10);
        window.backfill_gone();
        assert!(window.is_backfilling(), "what was sent is on its way");
        window.on_sideband(&ack(10, Some(4), 100), Some(0));
        assert!(!window.is_backfilling());
        assert!(matches!(
            window.poll_query(0),
            Some(StreamSideband::Query { backfill: None, .. })
        ));
    }

    /// A `Query` sent at once may be refused by the link: asked again each interval until the host is heard, also
    /// with nothing in flight.
    #[test]
    fn a_query_without_an_answer_is_asked_again() {
        let mut window: Window<4> = Window::new();
        window.attach(10, Some(0));
        window.backfill_gone();
        assert!(!window.is_backfilling());
        assert_eq!(window.in_flight(), 0);
        for now_ms in [0, 200, 400] {
            assert!(window.poll_query(now_ms).is_some(), "at {now_ms} ms");
            assert_eq!(window.poll_query(now_ms + 199), None);
            assert_eq!(window.query_at_ms(), Some(now_ms + 200));
        }
        window.on_sideband(&ack(10, None, 100), Some(450));
        assert_eq!(window.query_at_ms(), None, "answered");
        assert_eq!(window.poll_query(10_000), None);
        // a new session doesn't ask for the last one
        window.ask_now();
        assert!(window.poll_query(10_000).is_some());
        window.attach(10, None);
        assert_eq!(window.query_at_ms(), None);
    }

    /// The host's `Ack` that crossed the `Query` still waits for the backfill run: told again at once.
    #[test]
    fn an_ack_that_crossed_the_query_asks_again() {
        let mut window: Window<4> = Window::new();
        window.attach(10, Some(0));
        window.backfill_gone();
        assert!(window.poll_query(0).is_some());
        window.on_sideband(&ack(10, Some(0), 100), Some(5));
        assert_eq!(window.query_at_ms(), Some(0), "at once");
    }
}
