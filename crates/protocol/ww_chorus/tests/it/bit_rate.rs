//! A bit-rate switch of a whole bus with messages and nodes lost: at its end the nodes and the host are on one bit
//! rate, or the outcome names a node that may not be. One node that is told other bit rates alone returns by itself.

use wire_weaver::shrink_wrap::{UNib32, prelude::*};
use ww_chorus::discovery::bit_rate::{BitRateSwitch, CallOff, HostStep, LEAD_MIN, SwitchOutcome};
use ww_chorus::discovery::roster::Roster;
use ww_chorus::discovery::{Destination, Event, KeptId, NodeDiscovery, Source, Taken, request};
use ww_chorus::ww_chorus_api::args::{SwitchStepArgs, bus_node};
use ww_chorus::ww_chorus_api::{BitRate, BusBitRates, NodeId, SwitchStep};
use ww_chorus::{ChorusMessage, ChorusTarget};
use ww_client_server::held::SharedTime;
use ww_si::Millis;
use ww_si::origins::{DeviceMicros, UnixMicros};

use super::discovery::{HOST, config, ms, node, unique_id};

const N: usize = 64;

/// The bus's shared time is the test's time and this.
const EPOCH: u64 = 1_700_000_000_000_000;

const STEP_US: u64 = 5_000;

/// When a switch starts: every board was heard.
const START_MS: u64 = 2_000;

/// The shared time of a switch.
const SWITCH_MS: u64 = START_MS + 3_000;

fn at(nominal: u32) -> BusBitRates {
    BusBitRates {
        nominal: BitRate::new(nominal),
        data: None,
    }
}

fn old() -> BusBitRates {
    at(500_000)
}

fn new() -> BusBitRates {
    at(250_000)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Stage,
    Step(SwitchStep),
    Other,
}

fn kind_of(bytes: &[u8]) -> Kind {
    match ChorusMessage::from_ww_bytes(bytes).unwrap() {
        ChorusMessage::At { .. } => Kind::Stage,
        ChorusMessage::Call {
            target: ChorusTarget::Item { item, .. },
            args,
            ..
        } if item.get().0 == bus_node::SWITCH_STEP => {
            Kind::Step(SwitchStepArgs::from_ww_bytes(args.0).unwrap().step)
        }
        _ => Kind::Other,
    }
}

/// A message on its way to one receiver; `None` is the host.
#[derive(Copy, Clone, Debug)]
struct Hop {
    from: Option<usize>,
    to: Option<usize>,
    kind: Kind,
    ms: u64,
}

struct Board {
    discovery: NodeDiscovery<'static>,
    /// Its controller's
    runs_at: BusBitRates,
    /// Its settings'
    keeps: BusBitRates,
    events: Vec<Event>,
    alive: bool,
}

/// Boards 0, 1, .. with the node ids 1, 2, .. and the host; a message reaches those at its sender's bit rates that
/// `lost` lets it reach.
struct Bus<F> {
    now: u64,
    boards: Vec<Board>,
    roster: Roster<N>,
    host_at: BusBitRates,
    switch: Option<BitRateSwitch<N>>,
    outcome: Option<SwitchOutcome>,
    /// The host is gone from here on
    host_dies_ms: u64,
    lost: F,
}

impl<F: FnMut(Hop) -> bool> Bus<F> {
    fn new(boards: usize, lost: F) -> Self {
        let boards = (1..=boards)
            .map(|id| Board {
                discovery: NodeDiscovery::new(
                    config(unique_id(id as u8)),
                    Some(KeptId::allocated(node(id as u32))),
                    None,
                    id as u32,
                ),
                runs_at: old(),
                keeps: old(),
                events: Vec::new(),
                alive: true,
            })
            .collect();
        Bus {
            now: 0,
            boards,
            roster: Roster::new(HOST, Millis::new(1000)),
            host_at: old(),
            switch: None,
            outcome: None,
            host_dies_ms: u64::MAX,
            lost,
        }
    }

    /// Hears every board, starts a switch to [new] at [SWITCH_MS] and runs until every trial is over.
    fn switch(&mut self) {
        self.run_until(START_MS);
        assert_eq!(self.roster.online().count(), self.boards.len());
        let t = UnixMicros::from_raw(EPOCH + SWITCH_MS * 1000);
        self.switch = BitRateSwitch::new(new(), t, ms(START_MS), ms(SWITCH_MS));
        assert!(self.switch.is_some());
        self.run_until(SWITCH_MS + 6_000);
    }

    fn run_until(&mut self, end_ms: u64) {
        while self.now < end_ms * 1000 {
            self.now += STEP_US;
            self.step();
        }
    }

    fn step(&mut self) {
        let now = DeviceMicros::from_raw(self.now);
        let shared = SharedTime::Locked(UnixMicros::from_raw(EPOCH + self.now));
        let mut buf = [0u8; 128];
        let mut sent = Vec::new();
        for (index, board) in self.boards.iter_mut().enumerate() {
            if !board.alive {
                continue;
            }
            if let Some(event) = board.discovery.due(now, shared) {
                board.take(event);
            }
            while let Some(t) = board.discovery.poll_transmit(now, &mut buf) {
                let bytes = t.bytes.to_vec();
                sent.push((Some(index), board.runs_at, t.source, t.destination, bytes));
            }
        }
        if self.now / 1000 < self.host_dies_ms {
            while self.roster.poll(now).is_some() {}
            while let Some(t) = self.roster.poll_transmit(now, &mut buf) {
                let bytes = t.bytes.to_vec();
                sent.push((None, self.host_at, t.source, t.destination, bytes));
            }
            if let Some(switch) = &mut self.switch {
                match switch.poll(now, &self.roster) {
                    Some(HostStep::Take(rates)) => self.host_at = rates,
                    Some(HostStep::Return) => self.host_at = old(),
                    Some(HostStep::Done(outcome)) => {
                        self.outcome = Some(outcome);
                        self.switch = None;
                    }
                    None => {
                        if let Some(t) = switch.poll_transmit(now, &mut self.roster, &mut buf) {
                            let bytes = t.bytes.to_vec();
                            sent.push((None, self.host_at, t.source, t.destination, bytes));
                        }
                    }
                }
            }
        }
        for (from, rates, source, destination, bytes) in sent {
            self.deliver(from, rates, source, destination, &bytes);
        }
    }

    fn deliver(
        &mut self,
        from: Option<usize>,
        rates: BusBitRates,
        source: Source,
        destination: Destination,
        bytes: &[u8],
    ) {
        let now = DeviceMicros::from_raw(self.now);
        let shared = SharedTime::Locked(UnixMicros::from_raw(EPOCH + self.now));
        let kind = kind_of(bytes);
        let ms = self.now / 1000;
        let reaches = |id| destination == Destination::All || destination == Destination::Node(id);
        for (index, board) in self.boards.iter_mut().enumerate() {
            let to = Some(index);
            if !board.alive
                || from == to
                || board.runs_at != rates
                || !reaches(node(index as u32 + 1))
                || (self.lost)(Hop { from, to, kind, ms })
            {
                continue;
            }
            let taken = board.discovery.receive(now, source, bytes, || shared);
            if let Taken::Mine(Some(event)) = taken {
                board.take(event);
            }
        }
        let to = None;
        let hop = Hop { from, to, kind, ms };
        if from.is_some() && self.host_at == rates && reaches(HOST) && !(self.lost)(hop) {
            let message = ChorusMessage::from_ww_bytes(bytes).unwrap();
            self.roster.handle(now, source, &message);
            if let Some(switch) = &mut self.switch {
                switch.handle(source, &message);
            }
        }
    }

    /// Every board and the host run at `rates`, and the boards keep them.
    fn assert_all_at(&self, rates: BusBitRates, outcome: Option<SwitchOutcome>) {
        assert_eq!(self.outcome, outcome);
        assert_eq!(self.host_at, rates, "the host");
        self.assert_boards_at(rates);
    }

    fn assert_boards_at(&self, rates: BusBitRates) {
        for (index, board) in self.boards.iter().enumerate() {
            let events = &board.events;
            assert_eq!(board.runs_at, rates, "board {index}: {events:?}");
            assert_eq!(board.keeps, rates, "board {index}: {events:?}");
        }
    }
}

impl Board {
    /// What a firmware does with an event.
    fn take(&mut self, event: Event) {
        match event {
            Event::TryBitRate(rates) => self.runs_at = rates,
            Event::SetBitRate(rates) => (self.runs_at, self.keeps) = (rates, rates),
            Event::ReturnBitRate => self.runs_at = self.keeps,
            other => panic!("not a bit rate: {other:?}"),
        }
        self.events.push(event);
    }
}

fn called_off(why: impl FnOnce(NodeId) -> CallOff, id: u32) -> Option<SwitchOutcome> {
    Some(SwitchOutcome::CalledOff(why(node(id))))
}

const COMMIT: Kind = Kind::Step(SwitchStep::Commit);
const KEEP: Kind = Kind::Step(SwitchStep::Keep);
const CALL_OFF: Kind = Kind::Step(SwitchStep::CallOff);

#[test]
fn every_node_switches_on_trial_and_then_keeps_it() {
    let mut bus = Bus::new(3, |_| false);
    bus.switch();
    bus.assert_all_at(new(), Some(SwitchOutcome::Switched));
    for board in &bus.boards {
        assert_eq!(
            board.events,
            [Event::TryBitRate(new()), Event::SetBitRate(new())]
        );
    }
}

#[test]
fn a_switch_too_near_is_not_started() {
    let t = UnixMicros::from_raw(EPOCH);
    let lead = LEAD_MIN.get() / 1000;
    assert!(BitRateSwitch::<N>::new(new(), t, ms(500), ms(499 + lead)).is_none());
    assert!(BitRateSwitch::<N>::new(new(), t, ms(500), ms(500 + lead)).is_some());
    assert!(BitRateSwitch::<N>::new(new(), t, ms(500), ms(0)).is_none());
}

#[test]
fn one_refusal_leaves_every_node_where_it_was() {
    let mut bus = Bus::new(3, |_| false);
    let mut slow = config(unique_id(2));
    slow.can_run_at = |rates| rates.nominal.get() >= 500_000;
    bus.boards[1].discovery = NodeDiscovery::new(slow, Some(KeptId::allocated(node(2))), None, 2);
    bus.switch();
    bus.assert_all_at(old(), called_off(CallOff::Refused, 2));
    assert!(bus.boards.iter().all(|board| board.events.is_empty()));
}

#[test]
fn one_silent_node_leaves_every_node_where_it_was() {
    let mut bus = Bus::new(3, |_| false);
    bus.run_until(START_MS - 100);
    // still online for the roster
    bus.boards[2].alive = false;
    bus.switch();
    bus.assert_all_at(old(), called_off(CallOff::Silent, 3));
    assert!(bus.boards.iter().all(|board| board.events.is_empty()));
}

#[test]
fn a_step_lost_once_goes_again() {
    let mut lost = Vec::new();
    let mut bus = Bus::new(3, |hop| {
        let first = hop.from.is_none() && hop.kind != Kind::Other && !lost.contains(&hop.kind);
        if first && hop.to == Some(1) {
            lost.push(hop.kind);
            return true;
        }
        false
    });
    bus.switch();
    bus.assert_all_at(new(), Some(SwitchOutcome::Switched));
}

#[test]
fn a_node_that_loses_every_commit_calls_the_switch_off() {
    let mut bus = Bus::new(3, |hop| hop.to == Some(1) && hop.kind == COMMIT);
    bus.switch();
    bus.assert_all_at(old(), called_off(CallOff::Silent, 2));
    assert!(bus.boards.iter().all(|board| board.events.is_empty()));
}

#[test]
fn nodes_that_lose_the_call_off_switch_alone_and_return() {
    // boards 0 and 1 hear each other at the new bit rates, and return all the same
    let mut bus = Bus::new(3, |hop| match hop.kind {
        COMMIT => hop.to == Some(2),
        CALL_OFF => hop.to != Some(2),
        _ => false,
    });
    bus.switch();
    bus.assert_all_at(old(), called_off(CallOff::Silent, 3));
    let alone = [Event::TryBitRate(new()), Event::ReturnBitRate];
    assert_eq!(bus.boards[0].events, alone);
    assert_eq!(bus.boards[1].events, alone);
    assert!(bus.boards[2].events.is_empty());
}

#[test]
fn a_host_that_dies_leaves_every_node_on_one_bit_rate() {
    // between the staging and the commit
    let mut bus = Bus::new(3, |hop| hop.kind == COMMIT);
    bus.host_dies_ms = START_MS + 200;
    bus.switch();
    bus.assert_boards_at(old());
    assert!(bus.boards.iter().all(|board| board.events.is_empty()));

    // between the commit and the switch, and before the keep
    for dies_ms in [SWITCH_MS - 1_000, SWITCH_MS + 100] {
        let mut bus = Bus::new(3, |hop| hop.kind == KEEP);
        bus.host_dies_ms = dies_ms;
        bus.switch();
        bus.assert_boards_at(old());
        for board in &bus.boards {
            let returned = [Event::TryBitRate(new()), Event::ReturnBitRate];
            assert_eq!(board.events, returned);
        }
    }
}

#[test]
fn a_node_not_found_at_the_new_bit_rates_brings_the_rest_back() {
    // board 1 commits, and is off when the time comes
    let mut bus = Bus::new(3, |hop| hop.ms >= SWITCH_MS && hop.from == Some(1));
    bus.switch();
    bus.assert_all_at(old(), called_off(CallOff::NotThere, 2));
}

#[test]
fn the_outcome_names_a_node_that_lost_every_keep() {
    let mut bus = Bus::new(3, |hop| hop.kind == KEEP && hop.to == Some(1));
    bus.switch();
    assert_eq!(bus.outcome, Some(SwitchOutcome::Unconfirmed(node(2))));
    assert_eq!(bus.host_at, new());
    assert_eq!(bus.boards[0].keeps, new());
    assert_eq!(bus.boards[1].runs_at, old());
}

#[test]
fn a_host_that_can_not_switch_waits_for_the_nodes_to_return() {
    let mut bus = Bus::new(2, |_| false);
    bus.run_until(START_MS);
    let t = UnixMicros::from_raw(EPOCH + SWITCH_MS * 1000);
    let mut switch = BitRateSwitch::<N>::new(new(), t, ms(START_MS), ms(SWITCH_MS)).unwrap();
    switch.host_failed();
    assert_eq!(switch.poll(ms(SWITCH_MS), &bus.roster), None);
    let mut buf = [0u8; 96];
    let sent = switch.poll_transmit(ms(SWITCH_MS), &mut bus.roster, &mut buf);
    assert!(sent.is_none());
    let end = switch.poll_at();
    assert!(end.raw() > (SWITCH_MS + 4_000) * 1000);
    let done = HostStep::Done(SwitchOutcome::CalledOff(CallOff::Host));
    assert_eq!(switch.poll(end, &bus.roster), Some(done));
}

/// Any messages lost, in any order: the outcome is right for every node, or names one.
#[test]
fn random_losses_never_leave_a_node_behind_unnoticed() {
    let mut ends = [0u32; 3];
    for seed in 1..=150u32 {
        let mut random = seed.wrapping_mul(0x9e37_79b9);
        let percent = seed % 95;
        let mut bus = Bus::new(4, |hop: Hop| {
            // xorshift32
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            hop.ms >= START_MS && random % 100 < percent
        });
        bus.switch();
        match bus.outcome.expect("ended") {
            SwitchOutcome::Switched => {
                ends[0] += 1;
                bus.assert_all_at(new(), Some(SwitchOutcome::Switched));
            }
            SwitchOutcome::CalledOff(why) => {
                ends[1] += 1;
                bus.assert_all_at(old(), Some(SwitchOutcome::CalledOff(why)));
            }
            SwitchOutcome::Unconfirmed(_) => ends[2] += 1,
        }
    }
    assert!(ends[0] > 10 && ends[1] > 10, "both ends seen: {ends:?}");
}

impl<F: FnMut(Hop) -> bool> Bus<F> {
    /// The host tells board 0 alone to take [new].
    fn set_alone(&mut self) {
        let mut buf = [0u8; 64];
        let message = request::set_bit_rate(UNib32(77), unique_id(1), new(), &mut buf).unwrap();
        let bytes = message.to_vec();
        self.deliver(
            None,
            self.host_at,
            Source::Node(HOST),
            Destination::All,
            &bytes,
        );
    }

    fn keep_alone(&mut self) {
        let mut buf = [0u8; 64];
        let message = request::keep_bit_rate(UNib32(78), unique_id(1), new(), &mut buf).unwrap();
        let bytes = message.to_vec();
        self.deliver(
            None,
            self.host_at,
            Source::Node(HOST),
            Destination::All,
            &bytes,
        );
    }

    /// Whether the host hears board 0 at its own bit rates.
    fn is_heard(&self) -> bool {
        self.roster.online().any(|member| member.node == node(1))
    }
}

#[test]
fn a_node_set_to_a_wrong_bit_rate_comes_back_by_itself() {
    let mut bus = Bus::new(3, |_| false);
    bus.run_until(START_MS);
    bus.set_alone();
    assert_eq!(bus.boards[0].runs_at, new());
    // the host stays, and can't reach it: its keep doesn't arrive
    bus.keep_alone();
    bus.run_until(START_MS + 3_900);
    assert_eq!(bus.boards[0].runs_at, new());
    assert!(!bus.is_heard());
    bus.run_until(START_MS + 6_000);
    assert!(bus.is_heard());
    bus.assert_boards_at(old());
    let returned = [Event::TryBitRate(new()), Event::ReturnBitRate];
    assert_eq!(bus.boards[0].events, returned);
    assert!(bus.boards[1].events.is_empty());
    assert!(bus.boards[2].events.is_empty());
}

#[test]
fn a_node_set_alone_and_confirmed_stays() {
    let mut bus = Bus::new(1, |_| false);
    bus.run_until(START_MS);
    bus.set_alone();
    bus.host_at = new();
    bus.run_until(START_MS + 1_000);
    bus.keep_alone();
    bus.run_until(START_MS + 10_000);
    assert!(bus.is_heard());
    bus.assert_all_at(new(), None);
    let kept = [Event::TryBitRate(new()), Event::SetBitRate(new())];
    assert_eq!(bus.boards[0].events, kept);
}

#[test]
fn a_node_that_restarts_in_its_trial_is_at_the_old_bit_rates() {
    // alone, and in a switch of the whole bus
    for alone in [true, false] {
        let mut bus = Bus::new(2, |hop| hop.kind == KEEP);
        let tried_ms = match alone {
            true => {
                bus.run_until(START_MS);
                bus.set_alone();
                START_MS
            }
            false => {
                bus.run_until(START_MS);
                let t = UnixMicros::from_raw(EPOCH + SWITCH_MS * 1000);
                bus.switch = BitRateSwitch::new(new(), t, ms(START_MS), ms(SWITCH_MS));
                SWITCH_MS
            }
        };
        bus.run_until(tried_ms + 1_000);
        let board = &mut bus.boards[0];
        assert_eq!((board.runs_at, board.keeps), (new(), old()));
        // a firmware starts with what its settings keep, and a new state of discovery
        board.runs_at = board.keeps;
        board.events.clear();
        let kept = Some(KeptId::allocated(node(1)));
        board.discovery = NodeDiscovery::new(config(unique_id(1)), kept, None, 1);
        bus.run_until(tried_ms + 10_000);
        assert!(bus.boards[0].events.is_empty());
        bus.assert_boards_at(old());
        // a host that lost every answer to its keep stays at the new ones
        assert_eq!(bus.is_heard(), alone);
    }
}
