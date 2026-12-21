//! A bit-rate change of a whole bus, sans-IO, in two phases: [BusNode::switch_bit_rate](ww_chorus_api::BusNode)
//! inside [ChorusMessage::At] is staged on every node, each answering when it queued it; at the shared time every
//! node switches, and the host with them once every node of its [Roster] queued it.
//!
//! A node that refused or didn't answer keeps the old bit rate: the host either waits for it to answer before the
//! time comes, or leaves it behind and reaches it later alone, with
//! [BusNode::set_bit_rate](ww_chorus_api::BusNode) on a bench. A queued switch can't be called back.

use wire_weaver::prelude::*;
use ww_chorus_api::{BusBitRates, NodeId};
use ww_si::origins::UnixMicros;

use super::roster::Roster;
use super::{Destination, Source, Transmit, request};
use crate::ChorusMessage;

/// A node's answer to the staged switch.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Answer {
    Queued,
    Refused,
}

/// Where a [BitRateSwitch] stands.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SwitchStatus {
    /// Every online node of the roster queued the switch: the host switches at the shared time too.
    Queued,
    /// This node, online, has not answered yet (the lowest such node id).
    Waiting(NodeId),
    /// This node refused the switch (the lowest such node id); it stays at the old bit rate.
    Refused(NodeId),
}

/// One bit-rate change of a bus, `N` as the [Roster]'s.
pub struct BitRateSwitch<const N: usize> {
    rates: BusBitRates,
    t: UnixMicros<u64>,
    seq: Option<UNib32>,
    answers: [Option<Answer>; N],
}

impl<const N: usize> BitRateSwitch<N> {
    /// A switch of every node to `rates` at the bus's shared time `t`, far enough ahead for every node to answer.
    pub fn new(rates: BusBitRates, t: UnixMicros<u64>) -> Self {
        BitRateSwitch {
            rates,
            t,
            seq: None,
            answers: [None; N],
        }
    }

    /// The bit rates it switches to.
    pub fn rates(&self) -> BusBitRates {
        self.rates
    }

    /// The staging request to All, written into `buf` (96 bytes hold it), with a request id from `roster`. Sent
    /// again, it gets a new id and asks the nodes that haven't answered once more.
    pub fn request<'b>(
        &mut self,
        roster: &mut Roster<N>,
        buf: &'b mut [u8],
    ) -> Option<Transmit<'b>> {
        let seq = roster.next_seq();
        self.seq = Some(seq);
        let bytes = request::switch_bit_rate_at(seq, self.t, self.rates, buf)?;
        Some(Transmit {
            source: Source::Node(roster.own()),
            destination: Destination::All,
            bytes,
        })
    }

    /// Takes a Chorus message received from `source`: `true` when it was a node's answer to the staging request.
    pub fn handle(&mut self, source: Source, message: &ChorusMessage<'_>) -> bool {
        let Source::Node(node) = source else {
            return false;
        };
        let (seq, answer) = match message {
            ChorusMessage::Value { seq, .. } => (*seq, Answer::Queued),
            ChorusMessage::Refused { seq, .. } => (*seq, Answer::Refused),
            _ => return false,
        };
        if self.seq != Some(seq) {
            return false;
        }
        let Some(slot) = self.answers.get_mut(node.0.0 as usize) else {
            return false;
        };
        *slot = Some(answer);
        true
    }

    /// Where the switch stands against the nodes `roster` has online.
    pub fn status(&self, roster: &Roster<N>) -> SwitchStatus {
        let answer = |node: NodeId| self.answers[node.0.0 as usize];
        if let Some(member) = roster
            .online()
            .find(|member| answer(member.node) == Some(Answer::Refused))
        {
            return SwitchStatus::Refused(member.node);
        }
        match roster.online().find(|member| answer(member.node).is_none()) {
            Some(member) => SwitchStatus::Waiting(member.node),
            None => SwitchStatus::Queued,
        }
    }
}
