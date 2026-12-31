//! Bulk transfer from the host (CBUS-7): the same bytes to a group of nodes, to all of them or to one, such as a
//! firmware image to every board of a kind.
//!
//! A [BulkTransfer] announces what it brings, sends the chunks once for all, asks the nodes what they miss and sends
//! only that again, until each node has its verdict. A node that joins late or falls behind has its turn when the
//! others are done. The messages and the node's part are in [ww_chorus::bulk].
//!
//! It goes at the lowest priority and takes no more of the bus than its [share](BulkConfig::share), which
//! [room] reads off a load [budget](super::budget).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;
use tracing::trace;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus::ChorusMessage;
use ww_chorus::bulk::{
    BulkError, BulkMessage, ChunkCount, ChunkIndex, Crc32, Offer, RoundSeq, TransferSeq,
};
use ww_chorus::ww_chorus_api::{BusBitRates, NodeId};
use ww_si::Fixed;
use ww_version::GlobalTypeId;

use super::budget::{Share, Total};
use super::bus_client::{BusTarget, message_time};
use super::{BusMessage, CanBus, CanFormat, ChorusPort, ChorusRecvError, LAST_NODE, SourceId};
use sender::{Limits, Sender, Step};

mod sender;

/// Bytes of a chunk on classic CAN, unless [BulkConfig::chunk_size] says otherwise.
pub const CHUNK_CLASSIC: u16 = 128;
/// Bytes of a chunk on CAN FD, unless [BulkConfig::chunk_size] says otherwise.
pub const CHUNK_FD: u16 = 240;

/// The whole bus, in ppm.
const WHOLE_BUS: u64 = 1_000_000;
/// The time for the handlers of the nodes, on top of their answers' time on the bus.
const REPORT_WAIT: Duration = Duration::from_millis(250);
/// The longest report: the head and a window of 32 bytes.
const REPORT_LEN: usize = 48;
/// How far the pace may catch up after a late wake-up: timers go off on whole milliseconds.
const CATCH_UP: Duration = Duration::from_millis(5);
/// More than the head of any message takes.
const HEAD_MAX: usize = 64;
/// How often an abort is sent: nobody answers it.
const ABORTS: usize = 3;

/// The number of the next transfer of this process. The first is random, so that a program that starts again doesn't
/// take its last one's number.
static NEXT_TRANSFER: LazyLock<AtomicU8> = LazyLock::new(|| {
    let first = super::random_below(256);
    AtomicU8::new(u8::try_from(first).expect("below 256"))
});

/// How a [BulkTransfer] goes.
#[derive(Clone, Debug)]
pub struct BulkConfig {
    chunk_size: Option<u16>,
    share: Share,
    expected: Vec<NodeId>,
    only_expected: bool,
    bit_rates: Option<BusBitRates>,
    number: Option<TransferSeq>,
    silent_after: Duration,
    patience: Duration,
}

impl Default for BulkConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl BulkConfig {
    /// Half of the bus at most, and every node that answers.
    pub fn new() -> Self {
        BulkConfig {
            chunk_size: None,
            share: Share::new(WHOLE_BUS / 2),
            expected: Vec::new(),
            only_expected: false,
            bit_rates: None,
            number: None,
            silent_after: Duration::from_secs(10),
            patience: Duration::from_secs(30),
        }
    }

    /// Bytes of a chunk, [CHUNK_CLASSIC] or [CHUNK_FD] by default. Each node needs a receive buffer 8 bytes larger,
    /// and storage that writes chunks of this size.
    pub fn chunk_size(mut self, bytes: u16) -> Self {
        self.chunk_size = Some(bytes);
        self
    }

    /// The most of the bus's time the transfer takes, half by default: [room] tells what the other traffic leaves.
    pub fn share(mut self, share: Share) -> Self {
        self.share = share;
        self
    }

    /// Nodes that have to take part, for example from [the roster](super::discovery::BusDiscovery::roster): one that
    /// never answers gets the verdict [NodeStatus::Silent] instead of being left out. Others may join.
    pub fn expect(mut self, nodes: impl IntoIterator<Item = NodeId>) -> Self {
        self.expected.extend(nodes);
        self
    }

    /// [BulkConfig::expect], and the transfer doesn't wait for others before its first chunk.
    pub fn expect_only(mut self, nodes: impl IntoIterator<Item = NodeId>) -> Self {
        self.only_expected = true;
        self.expect(nodes)
    }

    /// The bus's bit rates, for an interface that doesn't tell them.
    pub fn bit_rates(mut self, rates: BusBitRates) -> Self {
        self.bit_rates = Some(rates);
        self
    }

    /// The transfer's number, instead of the next one of this process, whose first is random (tests). The nodes tell the
    /// transfers of one host apart by it.
    pub fn number(mut self, number: TransferSeq) -> Self {
        self.number = Some(number);
        self
    }

    /// How long a node may say nothing before it is [NodeStatus::Silent], 10 s by default. Only the time in
    /// [BulkTransfer::run] counts, here and for [Self::patience].
    pub fn silent_after(mut self, time: Duration) -> Self {
        self.silent_after = time;
        self
    }

    /// How long a node may answer without getting any further before it is [NodeStatus::Stuck], 30 s by default. Longer
    /// than its storage takes to erase, and to check the whole.
    pub fn patience(mut self, time: Duration) -> Self {
        self.patience = time;
        self
    }
}

/// The share of the bus that is free next to the traffic of `total`, when no more than `limit` is to be used.
pub fn room(total: &Total, limit: Share) -> Share {
    Share::new(limit.get().saturating_sub(total.worst.get()))
}

/// What a transfer brings, see [Offer].
#[derive(Clone, Debug)]
pub struct BulkData {
    /// The trait whose nodes take it.
    pub trait_gid: GlobalTypeId,
    /// What the trait wants to know first, serialized as it says.
    pub about: Vec<u8>,
    /// The bytes themselves.
    pub data: Arc<[u8]>,
}

/// How a node is in a transfer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NodeStatus {
    /// It is expected, and hasn't answered yet.
    Unheard,
    /// It answered and takes no chunks yet: it doesn't know the transfer, or is busy with another one.
    Joining,
    /// It takes chunks.
    Receiving {
        /// The first one it misses.
        next: ChunkIndex,
    },
    /// It takes chunks when the others are done: it joined late, or is slower.
    Behind {
        /// The first one it misses.
        next: ChunkIndex,
    },
    /// It has every chunk and checks them.
    Checking,
    /// Verdict: it has all of it, and the checksum is right.
    Done,
    /// Verdict: it didn't take it, or it went wrong there.
    Failed(BulkError),
    /// Verdict: it said nothing for [BulkConfig::silent_after].
    Silent,
    /// Verdict: it answered and didn't get any further for [BulkConfig::patience], or started over three times without
    /// getting further than before.
    Stuck,
}

impl NodeStatus {
    /// Whether the transfer is over for the node.
    pub fn is_verdict(self) -> bool {
        matches!(
            self,
            NodeStatus::Done | NodeStatus::Failed(_) | NodeStatus::Silent | NodeStatus::Stuck
        )
    }
}

/// How far a transfer is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BulkProgress {
    /// Every node that is expected or answered. One that isn't in it heard of nothing, or doesn't do bulk transfers.
    pub nodes: BTreeMap<NodeId, NodeStatus>,
    /// Chunks of the whole.
    pub chunks: ChunkCount,
    /// Chunks sent, the repeated ones too.
    pub sent: ChunkCount,
}

/// Why a transfer can't start, or stopped.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BulkSendError {
    /// More than 4 GiB.
    #[error("{0} bytes are too many for a bulk transfer, 4 GiB is the most")]
    TooBig(usize),
    /// A chunk size of 0.
    #[error("a chunk has at least one byte")]
    ChunkSize,
    /// No share of the bus, or more than all of it.
    #[error("a transfer takes between 1 and 1000000 ppm of the bus, not {}", .0.get())]
    Share(Share),
    /// The interface doesn't tell the bit rates, and [BulkConfig::bit_rates] neither.
    #[error("the bit rates of CAN bus {0} are not known, and the pace depends on them")]
    BitRates(String),
    /// The target has no address on the bus.
    #[error("{0}")]
    Target(String),
    /// A chunk, or what the offer says about itself, is too long for the bus.
    #[error("a message of the transfer doesn't fit: {0}")]
    Message(String),
    /// The bus is closed.
    #[error("{0}")]
    Closed(String),
}

/// The time a transfer runs: it stands still between two calls of [BulkTransfer::run].
#[derive(Debug, Default)]
struct Clock {
    /// Up to `since`
    ran: Duration,
    /// When it was started, `None` while it stands still
    since: Option<Instant>,
}

impl Clock {
    fn start(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }

    fn stop(&mut self) {
        self.ran = self.now();
        self.since = None;
    }

    fn now(&self) -> Duration {
        self.ran + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    /// What it showed `at` a moment since it was started.
    fn then(&self, at: Instant) -> Duration {
        let since = self.since.unwrap_or(at);
        self.ran + at.saturating_duration_since(since)
    }

    /// When it shows `time`, if it runs until then.
    fn at(&self, time: Duration) -> Instant {
        self.since.unwrap_or_else(Instant::now) + time.saturating_sub(self.ran)
    }
}

/// Stops the transfer's clock when `run` ends or its future is dropped.
struct Running<'a>(&'a mut BulkTransfer);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.clock.stop();
    }
}

/// One transfer to many nodes. Nothing happens on its own: [BulkTransfer::run] does the work.
///
/// Dropping it, or the future of `run`, stops the transfer and leaves the nodes where they are. The same
/// `run`, or a new transfer of the same [BulkData] with the same chunk size, goes on from there. [BulkTransfer::abort]
/// makes them forget it.
///
/// A node takes one transfer at a time: while it has another one, also of this host, it is [BulkError::Busy].
pub struct BulkTransfer {
    port: ChorusPort,
    destination: u8,
    number: TransferSeq,
    what: BulkData,
    chunk_size: u16,
    size: u32,
    crc: Crc32,
    share: Share,
    /// Given by the config: they win over the interface's
    fixed_rates: Option<BusBitRates>,
    rates: BusBitRates,
    format: CanFormat,
    clock: Clock,
    sender: Sender,
    /// Begun and not done: `run` was dropped meanwhile
    step: Option<Step>,
    /// The transfer's share of the bus is used up to this time
    free_at: Duration,
    chunks: u32,
    sent: u32,
    progress: watch::Sender<BulkProgress>,
}

impl BulkTransfer {
    /// A transfer of `what` to `target` over `bus`.
    ///
    /// # Errors
    ///
    /// Something in `what`, `target` or `config` doesn't fit the bus.
    pub fn new(
        bus: &CanBus,
        target: BusTarget,
        what: BulkData,
        config: BulkConfig,
    ) -> Result<Self, BulkSendError> {
        let format = bus.format();
        let default_size = match format {
            CanFormat::Classic => CHUNK_CLASSIC,
            CanFormat::Fd { .. } => CHUNK_FD,
        };
        let chunk_size = config.chunk_size.unwrap_or(default_size);
        if chunk_size == 0 {
            return Err(BulkSendError::ChunkSize);
        }
        if !(1..=WHOLE_BUS).contains(&config.share.get()) {
            return Err(BulkSendError::Share(config.share));
        }
        let len = what.data.len();
        let Ok(size) = u32::try_from(len) else {
            return Err(BulkSendError::TooBig(len));
        };
        let destination = target
            .address()
            .map_err(|e| BulkSendError::Target(e.to_string()))?;
        let rates = config.bit_rates.or_else(|| bus.bit_rates());
        let rates = rates.ok_or_else(|| BulkSendError::BitRates(bus.name().to_string()))?;
        let time =
            |len: usize| message_time(format, rates, &vec![0; len]).map_err(BulkSendError::Message);
        // both fit the framer, or the transfer would stop on its way
        time(HEAD_MAX + what.about.len())?;
        time(HEAD_MAX + usize::from(chunk_size))?;
        let limits = Limits {
            report_wait: REPORT_WAIT + time(REPORT_LEN)? * u32::from(LAST_NODE),
            silent_after: config.silent_after,
            patience: config.patience,
        };

        let mut expected = config.expected;
        let mut complete = config.only_expected;
        if let BusTarget::Node(node) = target {
            expected = vec![node];
            complete = true;
        }
        let chunks = size.div_ceil(u32::from(chunk_size));
        let sender = Sender::new(chunks, expected, complete, limits, Duration::ZERO);
        let progress = watch::Sender::new(BulkProgress {
            nodes: sender.statuses(Duration::ZERO),
            chunks: ChunkCount::new(UNib32(chunks)),
            sent: ChunkCount::new(UNib32(0)),
        });
        let next = || TransferSeq::new(NEXT_TRANSFER.fetch_add(1, Ordering::Relaxed));
        Ok(BulkTransfer {
            port: bus.chorus(),
            destination,
            number: config.number.unwrap_or_else(next),
            chunk_size,
            size,
            crc: Crc32(ww_crc::CRC32_ISO_HDLC.checksum(&what.data)),
            what,
            share: config.share,
            fixed_rates: config.bit_rates,
            rates,
            format,
            clock: Clock::default(),
            sender,
            step: None,
            free_at: Duration::ZERO,
            chunks,
            sent: 0,
            progress,
        })
    }

    /// How far it is, changed with every report of a node. It outlives the transfer.
    pub fn progress(&self) -> watch::Receiver<BulkProgress> {
        self.progress.subscribe()
    }

    /// Goes on until every node has its verdict, and returns them all. Without any answer it ends after
    /// [BulkConfig::silent_after], with an empty list.
    ///
    /// A future dropped before that stops the transfer: call it again to go on. The time until then counts against no
    /// node.
    ///
    /// # Errors
    ///
    /// The bus is closed.
    pub async fn run(&mut self) -> Result<BulkProgress, BulkSendError> {
        self.clock.start();
        let running = Running(self);
        running.0.go_on().await
    }

    async fn go_on(&mut self) -> Result<BulkProgress, BulkSendError> {
        loop {
            let now = self.now();
            let step = self.step.take();
            let step = step.unwrap_or_else(|| self.sender.poll(now));
            self.step = Some(step);
            match step {
                Step::Chunk(index) => {
                    let message = self.chunk(index);
                    self.send(&message).await?;
                    self.sent = self.sent.saturating_add(1);
                }
                Step::Ask { round, announce } => {
                    let message = self.question(RoundSeq::new(round), announce);
                    let sent = self.send(&message).await?;
                    self.sender.asked(sent);
                }
                Step::Wait(until) => {
                    self.listen(until).await?;
                }
                Step::Finished => {
                    let progress = self.snapshot();
                    self.progress.send_replace(progress.clone());
                    return Ok(progress);
                }
            }
            self.step = None;
        }
    }

    /// Makes the nodes forget the transfer: what they wrote is of no use. A node that hears none of it is free for
    /// another transfer all the same, 10 s later.
    ///
    /// # Errors
    ///
    /// The bus is closed.
    pub async fn abort(mut self) -> Result<(), BulkSendError> {
        self.clock.start();
        let transfer = self.number;
        let message = self.encode(&BulkMessage::Abort { transfer }, 0);
        for _ in 0..ABORTS {
            self.send(&message).await?;
        }
        Ok(())
    }

    fn now(&self) -> Duration {
        self.clock.now()
    }

    fn snapshot(&self) -> BulkProgress {
        BulkProgress {
            nodes: self.sender.statuses(self.now()),
            chunks: ChunkCount::new(UNib32(self.chunks)),
            sent: ChunkCount::new(UNib32(self.sent)),
        }
    }

    /// The bytes of `message`, `len` of them more than its head.
    fn encode(&self, message: &BulkMessage<'_>, len: usize) -> Vec<u8> {
        let mut buf = vec![0; HEAD_MAX + len];
        let message = ChorusMessage::Bulk(message.clone());
        let bytes = message.to_ww_bytes(&mut buf).expect("room for the head");
        bytes.to_vec()
    }

    fn chunk(&self, index: u32) -> Vec<u8> {
        let size = usize::from(self.chunk_size);
        let start = index as usize * size;
        let data = &self.what.data[start..self.what.data.len().min(start + size)];
        let message = BulkMessage::Chunk {
            transfer: self.number,
            index: ChunkIndex::new(UNib32(index)),
            data: TailBytes(data),
        };
        self.encode(&message, data.len())
    }

    fn question(&self, round: RoundSeq, announce: bool) -> Vec<u8> {
        let transfer = self.number;
        if !announce {
            return self.encode(&BulkMessage::Query { transfer, round }, 0);
        }
        let offer = Offer {
            chunk_size: Fixed::new(self.chunk_size),
            size: Fixed::new(self.size),
            crc: self.crc,
            trait_gid: self.what.trait_gid,
            about: TailBytes(&self.what.about),
        };
        let message = BulkMessage::Announce {
            transfer,
            round,
            offer,
        };
        self.encode(&message, self.what.about.len())
    }

    /// Sends `message` once the transfer's share of the bus allows, and takes reports meanwhile. Returns when it left
    /// the bus's queue: on a busy bus that takes long, and the next one waits until then instead of filling the queue,
    /// which the host's other messages need too.
    async fn send(&mut self, message: &[u8]) -> Result<Duration, BulkSendError> {
        while self.listen(self.free_at).await? {}
        let pause = self.charge(message);
        let ticket = self
            .port
            .send_tracked(self.destination, Priority::LOWEST, message)
            .await
            .map_err(BulkSendError::Closed)?;
        let sent = ticket.sent();
        tokio::pin!(sent);
        let sent = loop {
            tokio::select! {
                biased;
                sent = &mut sent => break sent.map_err(BulkSendError::Closed)?,
                message = self.port.recv() => self.received(message)?,
            }
        };
        let sent = self.clock.then(sent);
        // what waited for other traffic is not made up for
        self.free_at = self.free_at.max((sent + pause).saturating_sub(CATCH_UP));
        Ok(sent)
    }

    /// Takes the time of `message` off the transfer's share of the bus. Returns how long the transfer pauses after it.
    fn charge(&mut self, message: &[u8]) -> Duration {
        // another program may have moved the bus to another bit rate
        let rates = self.fixed_rates.or_else(|| self.port.bus().bit_rates());
        self.rates = rates.unwrap_or(self.rates);
        // a message that came over the bus fits it
        let time = message_time(self.format, self.rates, message).unwrap_or_default();
        let nanos = time.as_nanos() * u128::from(WHOLE_BUS) * u128::from(self.sender.pace())
            / (u128::from(self.share.get()) * u128::from(sender::FULL_PACE));
        let share = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
        let from = self.free_at.max(self.now().saturating_sub(CATCH_UP));
        self.free_at = from.saturating_add(share);
        share.saturating_sub(time)
    }

    /// Takes the next message from the bus. `false` when there is none by `until`.
    async fn listen(&mut self, until: Duration) -> Result<bool, BulkSendError> {
        let until = self.clock.at(until);
        let message = tokio::select! {
            // what is here already comes first, so the port doesn't fall behind
            biased;
            message = self.port.recv() => message,
            () = tokio::time::sleep_until(until) => return Ok(false),
        };
        self.received(message)?;
        Ok(true)
    }

    /// Takes what the port received.
    fn received(
        &mut self,
        message: Result<BusMessage, ChorusRecvError>,
    ) -> Result<(), BulkSendError> {
        match message {
            Ok(message) => self.take(&message),
            Err(ChorusRecvError::Missed(missed)) => {
                trace!("bulk transfer missed {missed} messages")
            }
            Err(ChorusRecvError::Closed(reason)) => return Err(BulkSendError::Closed(reason)),
        }
        Ok(())
    }

    /// Takes a report for this transfer, and leaves everything else.
    fn take(&mut self, message: &BusMessage) {
        let SourceId::Node(from) = message.source else {
            return;
        };
        if message.destination != self.port.bus().own().get() {
            return;
        }
        let Ok(ChorusMessage::Bulk(BulkMessage::Report {
            transfer,
            round,
            progress,
        })) = ChorusMessage::from_ww_bytes(&message.bytes)
        else {
            return;
        };
        if transfer != self.number {
            return;
        }
        self.charge(&message.bytes);
        let from = NodeId(UNib32(u32::from(from.get())));
        self.sender.report(self.now(), from, round.get(), &progress);
        self.progress.send_replace(self.snapshot());
    }
}
