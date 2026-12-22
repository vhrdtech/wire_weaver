//! A bit-rate switch of a whole bus, sans-IO: every node changes to the new bit rates, or none stays at them.
//!
//! [BitRateSwitch] is the host's side. It sends the steps ([BitRateSwitch::poll_transmit]), takes the answers
//! ([BitRateSwitch::handle]) and tells the host when its own interface switches ([BitRateSwitch::poll]):
//!
//! 1. **Stage:** [BusNode::switch_bit_rate](ww_chorus_api::BusNode) inside [ChorusMessage::At] says the bit rates and
//!    the shared time `t`. It changes nothing by itself.
//! 2. **Commit:** once every node staged it, [SwitchStep::Commit]. Each node answers.
//! 3. **Switch:** at `t` the committed nodes switch on trial, and the host with them. The host commits again at the
//!    new bit rates: an answer proves that a node is there.
//! 4. **Keep:** once every node answered there, [SwitchStep::Keep]. A node without it returns to its old bit rates
//!    [SWITCH_TRIAL] after it switched.
//!
//! Each step goes out every [RESEND] until every node answered. A node that refuses or stays silent before the keep
//! calls the switch off ([SwitchStep::CallOff]). A node that misses the call-off switches alone and returns by
//! itself, and so does every node when the host is gone. Only a node that is lost between its answer at the new bit
//! rates and the keep can end on other bit rates than the rest: [SwitchOutcome::Unconfirmed] names it.

use wire_weaver::prelude::*;
use ww_chorus_api::{BusBitRates, NodeId, SWITCH_TRIAL, SwitchStep};
use ww_si::Micros;
use ww_si::origins::{DeviceMicros, UnixMicros};

use super::roster::Roster;
use super::{Destination, Source, Transmit, request};
use crate::ChorusMessage;

/// Time between two sends of a step that not every node answered.
pub const RESEND: Micros<u64> = Micros::new(100_000);

/// The shortest time from the start of a switch to its shared time: room to stage, commit and call off.
pub const LEAD_MIN: Micros<u64> = Micros::new(1_000_000);

/// The longest wait for the answers to the staging request, and to the commit.
const ANSWERS_MAX: u64 = 2_000_000;

/// How long after the switch the host looks for every node at the new bit rates.
const PROBE: u64 = 2_000_000;

/// When the host stops sending the keep, after the switch: before the first node returns.
const KEEP_END: u64 = 3_500_000;

/// How long the host sends a call-off at the new bit rates before it returns itself.
const CALL_OFF_THERE: u64 = 300_000;

/// When every node without a keep is back, after the switch: its trial, and half a second for its clock.
const SETTLED: u64 = SWITCH_TRIAL.get() as u64 * 1000 + 500_000;

const _: () =
    assert!(PROBE + CALL_OFF_THERE < KEEP_END && KEEP_END < SWITCH_TRIAL.get() as u64 * 1000);

/// Why a switch was called off.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CallOff {
    /// This node refused it.
    Refused(NodeId),
    /// This node did not answer (the lowest such node id).
    Silent(NodeId),
    /// This node did not answer at the new bit rates (the lowest such node id).
    NotThere(NodeId),
    /// No node answered.
    NoNodes,
    /// The host's own interface did not switch ([BitRateSwitch::host_failed]).
    Host,
}

/// How a switch ended.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SwitchOutcome {
    /// Every node and the host are at the new bit rates.
    Switched,
    /// Every node and the host are at the old bit rates.
    CalledOff(CallOff),
    /// The bus is at the new bit rates, and this node (the lowest such node id) did not say that it keeps them: it
    /// may be back at the old ones.
    Unconfirmed(NodeId),
}

/// What the host does next.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HostStep {
    /// Switch the host's interface to these bit rates, now.
    Take(BusBitRates),
    /// Switch the host's interface back to its old bit rates, now.
    Return,
    /// The switch ended.
    Done(SwitchOutcome),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Phase {
    Stage,
    Commit,
    /// Every node committed: waits for the shared time
    Committed,
    /// At the new bit rates, looks for every node
    Probe,
    Keep,
    /// `there`: at the new bit rates
    CallOff {
        why: CallOff,
        there: bool,
    },
    /// Waits until every node without a keep is back
    Settle(CallOff),
    Done(SwitchOutcome),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Answer {
    Done,
    Refused,
}

/// One bit-rate switch of a bus, `N` as the [Roster]'s. It counts on the nodes the roster has online and on every
/// other node that answers.
pub struct BitRateSwitch<const N: usize> {
    rates: BusBitRates,
    t: UnixMicros<u64>,
    /// `t` on the host's clock, raw µs
    at: u64,
    /// A third of the time to `t`, or [ANSWERS_MAX]: how long the staging and the commit wait
    answers_wait: u64,
    phase: Phase,
    /// The phase ends, raw µs
    until: u64,
    send_at: u64,
    /// The phase's request, once it was sent
    seq: Option<UNib32>,
    answers: [Option<Answer>; N],
    counted: [bool; N],
}

impl<const N: usize> BitRateSwitch<N> {
    /// A switch of every node to `rates` at the bus's shared time `t`, which is `at` on the host's own clock, the one
    /// of every `now`. `None` when `at` is less than [LEAD_MIN] ahead.
    pub fn new(
        rates: BusBitRates,
        t: UnixMicros<u64>,
        now: DeviceMicros<u64>,
        at: DeviceMicros<u64>,
    ) -> Option<Self> {
        let lead = at.raw().saturating_sub(now.raw());
        if lead < LEAD_MIN.get() {
            return None;
        }
        let answers_wait = (lead / 3).min(ANSWERS_MAX);
        Some(BitRateSwitch {
            rates,
            t,
            at: at.raw(),
            answers_wait,
            phase: Phase::Stage,
            until: now.raw() + answers_wait,
            send_at: now.raw(),
            seq: None,
            answers: [None; N],
            counted: [false; N],
        })
    }

    /// Takes a Chorus message received from `source`: `true` when it was a node's answer to the step sent last.
    pub fn handle(&mut self, source: Source, message: &ChorusMessage<'_>) -> bool {
        let Source::Node(node) = source else {
            return false;
        };
        let (seq, answer) = match message {
            ChorusMessage::Value { seq, .. } => (*seq, Answer::Done),
            ChorusMessage::Refused { seq, .. } => (*seq, Answer::Refused),
            _ => return false,
        };
        let index = node.0.0 as usize;
        if self.seq != Some(seq) || index >= N {
            return false;
        }
        self.counted[index] = true;
        // two boards on one node id both answer: a refusal stands
        if self.answers[index] != Some(Answer::Refused) {
            self.answers[index] = Some(answer);
        }
        true
    }

    /// What the host does next, one step each call: `None` until an answer or [BitRateSwitch::poll_at].
    pub fn poll(&mut self, now: DeviceMicros<u64>, roster: &Roster<N>) -> Option<HostStep> {
        let now = now.raw();
        if matches!(self.phase, Phase::Stage | Phase::Commit) {
            for member in roster.online() {
                self.counted[member.node.0.0 as usize] = true;
            }
        }
        // each turn ends the phase or returns: at most from staging to the switch
        loop {
            match self.phase {
                Phase::Stage | Phase::Commit => {
                    if let Some(node) = self.refused() {
                        self.call_off(now, CallOff::Refused(node));
                    } else if self.answered() {
                        if self.phase == Phase::Stage {
                            self.enter(now, Phase::Commit, now + self.answers_wait);
                        } else {
                            self.enter(now, Phase::Committed, self.at);
                        }
                    } else if now >= self.until {
                        self.call_off(now, self.silent().map_or(CallOff::NoNodes, CallOff::Silent));
                    } else {
                        return None;
                    }
                }
                Phase::Committed if now < self.at => return None,
                Phase::Committed => {
                    self.enter(now, Phase::Probe, self.at + PROBE);
                    return Some(HostStep::Take(self.rates));
                }
                Phase::Probe => {
                    if self.answered() {
                        self.enter(now, Phase::Keep, self.at + KEEP_END);
                    } else if now >= self.until || self.refused().is_some() {
                        let node = self.refused().or(self.silent());
                        let why = CallOff::NotThere(node.expect("not every node answered"));
                        let phase = Phase::CallOff { why, there: true };
                        self.enter(now, phase, now + CALL_OFF_THERE);
                    } else {
                        return None;
                    }
                }
                Phase::Keep => {
                    if self.answered() {
                        self.phase = Phase::Done(SwitchOutcome::Switched);
                    } else if now >= self.until || (self.seq.is_some() && self.silent().is_none()) {
                        let node = self.refused().or(self.silent());
                        let node = node.expect("not every node answered");
                        self.phase = Phase::Done(SwitchOutcome::Unconfirmed(node));
                    } else {
                        return None;
                    }
                }
                Phase::CallOff { why, there: true } => {
                    if now < self.until {
                        return None;
                    }
                    self.enter(now, Phase::Settle(why), self.at + SETTLED);
                    return Some(HostStep::Return);
                }
                Phase::CallOff { why, there: false } => {
                    if !self.answered() && now < self.until {
                        return None;
                    }
                    self.phase = Phase::Done(SwitchOutcome::CalledOff(why));
                }
                Phase::Settle(why) => {
                    if now < self.until {
                        return None;
                    }
                    self.phase = Phase::Done(SwitchOutcome::CalledOff(why));
                }
                Phase::Done(outcome) => return Some(HostStep::Done(outcome)),
            }
        }
    }

    /// The host's interface did not take [HostStep::Take]: it sends nothing more, and every node returns by itself.
    pub fn host_failed(&mut self) {
        self.phase = Phase::Settle(CallOff::Host);
        self.until = self.at + SETTLED;
        self.seq = None;
    }

    /// The next step to send to All, written into `buf` (96 bytes hold it), with a request id from `roster`. `None`
    /// until [BitRateSwitch::poll_at].
    pub fn poll_transmit<'b>(
        &mut self,
        now: DeviceMicros<u64>,
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        let now = now.raw();
        if !self.sends() || now < self.send_at {
            return None;
        }
        self.send_at = now + RESEND.get();
        let seq = *self.seq.get_or_insert_with(|| roster.next_seq());
        let bytes = match self.phase {
            Phase::Stage => request::switch_bit_rate_at(seq, self.t, self.rates, buf)?,
            Phase::Keep => request::switch_step(seq, self.t, SwitchStep::Keep, buf)?,
            Phase::CallOff { .. } => request::switch_step(seq, self.t, SwitchStep::CallOff, buf)?,
            _ => request::switch_step(seq, self.t, SwitchStep::Commit, buf)?,
        };
        Some(Transmit {
            source: Source::Node(roster.own()),
            destination: Destination::All,
            bytes,
        })
    }

    /// When to call [BitRateSwitch::poll] and [BitRateSwitch::poll_transmit] next, at the latest.
    pub fn poll_at(&self) -> DeviceMicros<u64> {
        let at = match self.phase {
            Phase::Done(_) => 0,
            _ if self.sends() => self.until.min(self.send_at),
            _ => self.until,
        };
        DeviceMicros::from_raw(at)
    }

    /// Whether the phase sends a step.
    fn sends(&self) -> bool {
        match self.phase {
            Phase::Stage | Phase::Commit | Phase::Probe | Phase::Keep => true,
            // past the shared time a node that missed it is at other bit rates
            Phase::CallOff { there, .. } => there || self.send_at < self.at,
            Phase::Committed | Phase::Settle(_) | Phase::Done(_) => false,
        }
    }

    fn enter(&mut self, now: u64, phase: Phase, until: u64) {
        self.phase = phase;
        self.until = until;
        self.send_at = now;
        self.seq = None;
        self.answers = [None; N];
    }

    /// Calls it off before the host switched. Done once every node answered, or once those that missed it are back.
    fn call_off(&mut self, now: u64, why: CallOff) {
        self.enter(now, Phase::CallOff { why, there: false }, self.at + SETTLED);
    }

    fn node(index: usize) -> NodeId {
        NodeId(UNib32(u32::try_from(index).expect("a node id")))
    }

    /// Every node said yes to the step, one at least.
    fn answered(&self) -> bool {
        self.seq.is_some()
            && self.counted.contains(&true)
            && core::iter::zip(&self.counted, &self.answers)
                .all(|(counted, answer)| !counted || *answer == Some(Answer::Done))
    }

    fn refused(&self) -> Option<NodeId> {
        let refused = |answer: &Option<Answer>| *answer == Some(Answer::Refused);
        self.answers.iter().position(refused).map(Self::node)
    }

    fn silent(&self) -> Option<NodeId> {
        core::iter::zip(&self.counted, &self.answers)
            .position(|(counted, answer)| *counted && answer.is_none())
            .map(Self::node)
    }
}
