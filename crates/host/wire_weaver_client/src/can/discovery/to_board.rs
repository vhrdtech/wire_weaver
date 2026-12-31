//! Requests to one board by its unique id: a node id, bit rates on trial and their confirmation. Each waits for the
//! board's answer a bounded time, so the caller knows what became of it.

use std::time::Duration;

use tokio::time::{Instant, timeout_at};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::discovery::request::{self, BoardRefusal};
use ww_chorus::discovery::{Source, listen_max};
use ww_chorus::ww_chorus_api::KEEP_WAIT;
use ww_chorus::{ChorusError, ChorusMessage};
use ww_client_server::ErrorKind;

use super::{
    ALL, BusBitRates, BusDiscovery, ChorusPort, ChorusRecvError, IdOrigin, MESSAGE_MAX, NodeId,
    PRIORITY, UniqueId, source_of,
};
use crate::can::BusMessage;

#[cfg(doc)]
use super::DiscoveryEvent;
#[cfg(doc)]
use crate::can::CanBus;

/// How often [BusDiscovery::keep_bit_rate] sends its message, until the board answers: a lost copy costs nothing.
pub const KEEP_COPIES: u32 = 3;

/// The time before the first copy of [BusDiscovery::keep_bit_rate] and between two of them: a board refuses one that
/// comes in the first [KEEP_WAIT] of its trial.
pub const KEEP_EVERY: Duration = Duration::from_millis(100);

const _: () = assert!(
    KEEP_EVERY.as_millis() > KEEP_WAIT.get() as u128,
    "the first copy counts"
);

/// How long a board has to answer a request it does at once, on a busy bus. The trial of a bit rate goes on meanwhile.
pub const ANSWER_WAIT: Duration = Duration::from_millis(500);

/// Why a board did not do what [BusDiscovery::set_node_id], [BusDiscovery::set_bit_rate] or
/// [BusDiscovery::keep_bit_rate] asked for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BoardError {
    /// The board is locked against lasting changes (CBUS-26): somebody opens its lock at the board.
    #[error("locked: press the button of the device")]
    Locked,
    /// The board keeps the node id a person gave it.
    #[error("the node id of the board is fixed")]
    NodeIdFixed,
    /// The board can't have this node id.
    #[error("the board can't have this node id: it is out of range")]
    NodeIdOutOfRange,
    /// The board's CAN controller can't run at these bit rates.
    #[error("the board does not support these bit rates")]
    BitRateNotSupported,
    /// The board takes part in another bit-rate switch.
    #[error("another bit-rate switch of the board runs")]
    SwitchRuns,
    /// The board doesn't try these bit rates: its trial is over, or never started.
    #[error("the board has no such bit-rate switch")]
    NoSuchSwitch,
    /// The board doesn't keep the bit rates it tries.
    #[error("the bit rates are not kept, the board goes back to its old ones: {why}")]
    NotKept {
        /// What it answered.
        why: Box<BoardError>,
    },
    /// The board answered with an error of another kind.
    #[error("the board refused: {0}")]
    Refused(String),
    /// Nothing came back in time: the board is off or on another bus, a frame was lost, or the board has no node id to
    /// answer from. It may have done what it was asked for.
    #[error("no answer from the board")]
    NoAnswer,
    /// The bus is shared through the ww hub, whose interface can't follow one board to other bit rates. Nothing was sent.
    #[error(
        "CAN bus {bus} is shared through the ww hub, which can't follow one board to other bit rates: open the bus \
         directly, with WW_HUB=off or the hub stopped"
    )]
    ThroughHub {
        /// The bus's name.
        bus: String,
    },
    /// The bus is closed, or the ww hub that shares it is away.
    #[error("{0}")]
    Bus(String),
}

impl BoardError {
    fn of(error: &ChorusError<'_>) -> BoardError {
        match request::refusal(error) {
            Some(BoardRefusal::Locked) => BoardError::Locked,
            Some(BoardRefusal::NodeIdFixed) => BoardError::NodeIdFixed,
            Some(BoardRefusal::NodeIdOutOfRange) => BoardError::NodeIdOutOfRange,
            Some(BoardRefusal::BitRateNotSupported) => BoardError::BitRateNotSupported,
            Some(BoardRefusal::SwitchRuns) => BoardError::SwitchRuns,
            Some(BoardRefusal::NoSuchSwitch) => BoardError::NoSuchSwitch,
            None => BoardError::Refused(match error {
                ChorusError::Request(error) => match error.kind() {
                    ErrorKind::UserStr(text) => (*text).to_owned(),
                    kind => format!("{kind:?}"),
                },
                error => format!("{error:?}"),
            }),
        }
    }
}

/// The copies of one request and the answers to them.
struct Asked {
    port: ChorusPort,
    /// The request id of each copy
    seqs: Vec<UNib32>,
}

impl Asked {
    /// Sends a copy to All, which the board finds itself in by its unique id. Returns once it went out.
    async fn send(&mut self, seq: UNib32, bytes: &[u8]) -> Result<(), BoardError> {
        self.seqs.push(seq);
        let ticket = self.port.send_tracked(ALL, PRIORITY, bytes).await;
        let sent = ticket.map_err(BoardError::Bus)?.sent().await;
        sent.map(|_| ()).map_err(BoardError::Bus)
    }

    /// Waits up to `wait` until `is_done` finds that the board did it: `false` when nothing came. A refusal is an error.
    async fn answered(
        &mut self,
        wait: Duration,
        is_done: impl Fn(&BusMessage, &ChorusMessage<'_>, bool) -> bool,
    ) -> Result<bool, BoardError> {
        let deadline = Instant::now() + wait;
        loop {
            let message = match timeout_at(deadline, self.port.recv()).await {
                Ok(Ok(message)) => message,
                Ok(Err(ChorusRecvError::Missed(_))) => continue,
                Ok(Err(ChorusRecvError::Closed(why))) => return Err(BoardError::Bus(why)),
                Err(_) => return Ok(false),
            };
            let Ok(chorus) = ChorusMessage::from_ww_bytes(&message.bytes) else {
                continue;
            };
            let is_mine = |seq: &UNib32| self.seqs.contains(seq);
            let is_value = match &chorus {
                ChorusMessage::Refused { seq, error } if is_mine(seq) => {
                    return Err(BoardError::of(error));
                }
                ChorusMessage::Value { seq, .. } => is_mine(seq),
                _ => false,
            };
            if is_done(&message, &chorus, is_value) {
                return Ok(true);
            }
        }
    }
}

/// The board answered that it did it.
fn said_so(_message: &BusMessage, _chorus: &ChorusMessage<'_>, is_value: bool) -> bool {
    is_value
}

impl BusDiscovery {
    fn asked(&self) -> Asked {
        Asked {
            port: self.bus.chorus(),
            seqs: Vec::new(),
        }
    }

    /// Tells the board `unique_id` to take the node id `node` ([BusNode::set_node_id](ww_chorus::ww_chorus_api::BusNode)
    /// to All), and returns once it has it: it answered from there, or its heartbeat came from there. The id is fixed
    /// from then on, as a person set it: the board leaves it only by another `set_node_id`. It listens for a heartbeat
    /// period and a half first, so this takes 1.5 to 1.8 s with a heartbeat a second. When another board has that id,
    /// [DiscoveryEvent::Silent] comes, and no answer.
    ///
    /// The allocator's table follows the board: it has the new id for it once the board does. After
    /// [BoardError::NoAnswer] a heartbeat from the new id still counts, for 5 s from the request.
    ///
    /// # Errors
    ///
    /// The board refused, or didn't answer within what it listens and [ANSWER_WAIT]; a silent board has no node id to
    /// refuse from. The bus is closed, or the ww hub that shares it is away or refuses.
    pub async fn set_node_id(&self, unique_id: UniqueId, node: NodeId) -> Result<(), BoardError> {
        let mut asked = self.asked();
        let (seq, bytes, was_there, wait) = {
            let now = self.shared.now();
            let mut state = self.shared.state.lock().expect("not poisoned");
            state.expect(now, unique_id, node);
            let on_it = state.roster.get(node).filter(|member| member.online);
            let was_there =
                on_it.is_some_and(|member| member.heartbeat.uid_hash == unique_id.hash());
            let listens = listen_max(state.roster.heartbeat_period());
            let seq = state.roster.next_seq();
            let mut buf = [0u8; MESSAGE_MAX];
            let bytes = request::set_node_id(seq, unique_id, node, IdOrigin::Set, &mut buf)
                .expect("room for set_node_id")
                .to_vec();
            let wait = Duration::from_micros(listens.get()) + ANSWER_WAIT;
            (seq, bytes, was_there, wait)
        };
        let has_id = |message: &BusMessage, chorus: &ChorusMessage<'_>, is_value: bool| {
            let is_there = match chorus {
                // of a board that was there before, it says nothing about the request
                ChorusMessage::Heartbeat(heartbeat) => {
                    !was_there && heartbeat.uid_hash == unique_id.hash()
                }
                _ => is_value,
            };
            is_there && source_of(message.source) == Source::Node(node)
        };
        let outcome = match asked.send(seq, &bytes).await {
            Ok(()) => asked.answered(wait, has_id).await,
            Err(e) => Err(e),
        };
        let outcome = outcome.and_then(done);
        let mut state = self.shared.state.lock().expect("not poisoned");
        if let Some(allocator) = state.serving_mut()
            // without an answer, its heartbeat may still come
            && outcome != Err(BoardError::NoAnswer)
        {
            allocator.withdraw(unique_id);
            if outcome.is_ok() {
                allocator.insert(unique_id, node);
            }
        }
        outcome
    }

    /// Tells the board `unique_id` to take the bit rates `rates` ([BusNode::set_bit_rate](ww_chorus::ww_chorus_api::BusNode)
    /// to All), and returns once it answered, before it takes them: a board alone with the host on a bench, or one left
    /// behind by a switch of the bus. It takes them on trial: switch the host's interface too
    /// ([CanBus::set_bit_rates]), and confirm them with [BusDiscovery::keep_bit_rate] within
    /// [SWITCH_TRIAL](ww_chorus::ww_chorus_api::SWITCH_TRIAL), 4 s. Else the board returns to its old bit rates.
    ///
    /// # Errors
    ///
    /// The board refused, or didn't answer within [ANSWER_WAIT]: after [BoardError::NoAnswer] it may be at the new bit
    /// rates, for the rest of the 4 s. The bus is closed. The bus goes through the ww hub: nothing is sent then.
    pub async fn set_bit_rate(
        &self,
        unique_id: UniqueId,
        rates: BusBitRates,
    ) -> Result<(), BoardError> {
        self.has_own_interface()?;
        let mut asked = self.asked();
        let mut buf = [0u8; MESSAGE_MAX];
        let seq = self.next_seq();
        let bytes = request::set_bit_rate(seq, unique_id, rates, &mut buf);
        asked
            .send(seq, bytes.expect("room for set_bit_rate"))
            .await?;
        asked.answered(ANSWER_WAIT, said_so).await.and_then(done)
    }

    /// Tells the board `unique_id` to keep the bit rates `rates` over reboots, which it tries since
    /// [BusDiscovery::set_bit_rate], and returns once it answered. Call it once the host's interface is at them too. It
    /// is sent up to [KEEP_COPIES] times, [KEEP_EVERY] before each, until the board answers: a board that gets one copy keeps
    /// them, and one that gets none returns to its old bit rates, so the roster has it offline.
    ///
    /// # Errors
    ///
    /// The board refused ([BoardError::NotKept]): it returns to its old bit rates, or did already. It didn't answer
    /// within [ANSWER_WAIT] of the last copy; boards of versions before the trial never do, and keep the bit rates. The
    /// bus is closed. The bus goes through the ww hub: nothing is sent then.
    pub async fn keep_bit_rate(
        &self,
        unique_id: UniqueId,
        rates: BusBitRates,
    ) -> Result<(), BoardError> {
        self.has_own_interface()?;
        let mut asked = self.asked();
        tokio::time::sleep(KEEP_EVERY).await;
        for copy in 1..=KEEP_COPIES {
            let mut buf = [0u8; MESSAGE_MAX];
            let seq = self.next_seq();
            let bytes = request::keep_bit_rate(seq, unique_id, rates, &mut buf);
            asked
                .send(seq, bytes.expect("room for keep_bit_rate"))
                .await?;
            let wait = if copy < KEEP_COPIES {
                KEEP_EVERY
            } else {
                ANSWER_WAIT
            };
            match asked.answered(wait, said_so).await {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(e @ BoardError::Bus(_)) => return Err(e),
                Err(why) => return Err(BoardError::NotKept { why: Box::new(why) }),
            }
        }
        Err(BoardError::NoAnswer)
    }

    fn next_seq(&self) -> UNib32 {
        let mut state = self.shared.state.lock().expect("not poisoned");
        state.roster.next_seq()
    }

    /// The host can follow a board to other bit rates.
    fn has_own_interface(&self) -> Result<(), BoardError> {
        if self.bus.shared.has_interface() {
            return Ok(());
        }
        Err(BoardError::ThroughHub {
            bus: self.bus.name().to_owned(),
        })
    }
}

/// An answer that didn't come is an error of its own.
fn done(is_done: bool) -> Result<(), BoardError> {
    is_done.then_some(()).ok_or(BoardError::NoAnswer)
}
