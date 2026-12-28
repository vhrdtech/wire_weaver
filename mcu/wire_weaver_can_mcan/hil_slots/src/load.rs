//! Ordinary traffic that fills the bus: published values of one frame each, and split messages to the other board. Each
//! has a number, so the other board finds out which are lost, repeated or out of order.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use heapless::Vec;
use wire_weaver::Priority;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus::ChorusMessage;
use ww_chorus::ww_chorus_api::NodeId;
use ww_client_server::ResourceIndex;
use ww_device::chorus::DiscoveryRx;
use ww_device::{Clock, EmbassyClock, MessageRx, MessageTx};
use ww_link::Kind;
use ww_link::can::{ALL, CanNodeId, SourceId};

use crate::board::{BUSES, OTHER_NODE, RANK};
use crate::driver::OneBus;
use crate::node::{CLOCK, EVERY, TABLE};
use crate::stats::{Spread, add};

/// Bytes of a published value: with its heads it fills a frame of 64.
const VALUE_LEN: usize = 56;
/// Bytes of a split message, about four frames.
const SPLIT_LEN: usize = 200;
/// One split message comes after this many values.
const VALUES_PER_SPLIT: u32 = 4;
/// A number this far back is from a sender that started again.
const FAR_BACK: u32 = 1_000;

/// Whether this board sends the load.
pub static IS_ON: AtomicBool = AtomicBool::new(true);
/// Messages the driver returned an error for.
pub static FAILED: AtomicU32 = AtomicU32::new(0);
/// Received frames that the driver had no room for.
pub static OVERFLOWS: AtomicU32 = AtomicU32::new(0);

/// What the server's task did, and for how long each time, µs: it reads no received frame while it sends or waits.
pub static HANDLED: Turn = Turn::new(0, 5_000);
pub static SENT_VALUE: Turn = Turn::new(0, 5_000);
pub static SENT_SPLIT: Turn = Turn::new(0, 5_000);
/// The other tasks of the executor ran.
pub static YIELDED: Turn = Turn::new(0, 5_000);

/// Steps of 5 ms.
pub type Turn = Spread<20>;

/// Takes the time of `what`.
pub async fn timed<R>(turn: &Turn, what: impl Future<Output = R>) -> R {
    let start = embassy_time::Instant::now();
    let result = what.await;
    let took = start.elapsed().as_micros();
    turn.note(i32::try_from(took).unwrap_or(i32::MAX));
    result
}

/// The two kinds of load. Their item in the role is one it doesn't have, so that no server takes them.
pub static STREAMS: [Stream; 2] = [Stream::new("values", 6), Stream::new("split", 7)];
const VALUES: usize = 0;
const SPLIT: usize = 1;

pub fn add_overflows(lost: u32) {
    add(&OVERFLOWS, lost);
}

/// The messages of one kind from the other board. Written by the server's task.
pub struct Stream {
    pub name: &'static str,
    item: u32,
    /// Sent by this board
    pub sent: AtomicU32,
    pub received: AtomicU32,
    pub missing: AtomicU32,
    pub repeated: AtomicU32,
    pub reordered: AtomicU32,
    /// Starts of the other board seen
    pub starts: AtomicU32,
    /// The values that the sender's driver dropped because of their age, of all kinds, as it told last
    pub dropped: AtomicU32,
    run: AtomicU32,
    last: AtomicU32,
}

impl Stream {
    const fn new(name: &'static str, item: u32) -> Self {
        Stream {
            name,
            item,
            sent: AtomicU32::new(0),
            received: AtomicU32::new(0),
            missing: AtomicU32::new(0),
            repeated: AtomicU32::new(0),
            reordered: AtomicU32::new(0),
            starts: AtomicU32::new(0),
            dropped: AtomicU32::new(0),
            run: AtomicU32::new(0),
            last: AtomicU32::new(0),
        }
    }

    fn note(&self, stamp: Stamp) {
        add(&self.received, 1);
        self.dropped.store(stamp.dropped, Relaxed);
        let last = self.last.load(Relaxed);
        if self.starts.load(Relaxed) == 0 || self.run.load(Relaxed) != stamp.run {
            add(&self.starts, 1);
            self.run.store(stamp.run, Relaxed);
            self.last.store(stamp.number, Relaxed);
            return;
        }
        let ahead = stamp.number.wrapping_sub(last);
        if ahead == 0 {
            add(&self.repeated, 1);
        } else if ahead <= u32::MAX / 2 {
            add(&self.missing, ahead - 1);
            self.last.store(stamp.number, Relaxed);
        } else if ahead.wrapping_neg() <= FAR_BACK {
            // it was counted as missing
            add(&self.reordered, 1);
            self.missing
                .store(self.missing.load(Relaxed).saturating_sub(1), Relaxed);
        } else {
            add(&self.reordered, 1);
        }
    }

    fn message<'b>(&self, data: &[u8], buf: &'b mut [u8]) -> Result<&'b [u8], ShrinkWrapError> {
        let message = ChorusMessage::Publish {
            trait_gid: TABLE.items[0].trait_gid,
            item: ResourceIndex::new(UNib32(self.item)),
            data: TailBytes(data),
        };
        message.to_ww_bytes(buf)
    }
}

/// What each message starts with, 12 bytes.
#[derive(Copy, Clone)]
struct Stamp {
    /// Of the sender's run, to tell when it started again
    run: u32,
    number: u32,
    /// Values its driver dropped so far
    dropped: u32,
}

impl Stamp {
    fn write(self, data: &mut [u8]) {
        let words = [self.run, self.number, self.dropped];
        for (bytes, word) in data.chunks_exact_mut(4).zip(words) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
    }

    fn read(data: &[u8]) -> Option<Self> {
        let word = |n: usize| {
            let bytes = data.get(4 * n..4 * n + 4)?;
            Some(u32::from_le_bytes(bytes.try_into().ok()?))
        };
        Some(Stamp {
            run: word(0)?,
            number: word(1)?,
            dropped: word(2)?,
        })
    }
}

/// Sends the load.
pub struct Load {
    run: u32,
    turn: u32,
    buses: [OneBus; BUSES],
}

impl Load {
    pub fn new(run: u32, buses: [OneBus; BUSES]) -> Self {
        Load {
            run,
            turn: 0,
            buses,
        }
    }

    /// The copies that were dropped on all buses: another bus may have brought such a value.
    fn values_dropped(&self) -> u32 {
        let each = self.buses.iter().map(OneBus::values_dropped);
        each.fold(0, u32::wrapping_add)
    }

    /// Sends the next message. Waits until the driver took all of it.
    ///
    /// Its priority changes with each cycle of the schedule and is the opposite of the other board's, so both get the bus
    /// as often.
    pub async fn send_next<Tx: MessageTx<Key = SourceId>>(&mut self, tx: &mut Tx) {
        let is_split = self.turn % (VALUES_PER_SPLIT + 1) == VALUES_PER_SPLIT;
        self.turn = self.turn.wrapping_add(1);
        let now = EmbassyClock.now();
        let time = CLOCK
            .read(now)
            .map_or(now.as_micros(), |reading| reading.shared.raw());
        let is_first = (time / u64::from(EVERY)) & 1 == u64::from(RANK);
        let priority = Priority::saturating(if is_first { 3 } else { 1 });
        let other = CanNodeId::new(OTHER_NODE).map(SourceId::Node);
        let (stream, to, len) = if is_split {
            (&STREAMS[SPLIT], other, SPLIT_LEN)
        } else {
            (&STREAMS[VALUES], SourceId::new(ALL), VALUE_LEN)
        };
        let number = stream.sent.load(Relaxed);
        stream.sent.store(number.wrapping_add(1), Relaxed);
        let mut data = [0x5A; SPLIT_LEN];
        let data = &mut data[..len];
        let stamp = Stamp {
            run: self.run,
            number,
            dropped: self.values_dropped(),
        };
        stamp.write(data);
        let mut buf = [0; SPLIT_LEN + 16];
        let is_sent = match (to, stream.message(data, &mut buf)) {
            (Some(to), Ok(message)) => {
                let turn = if is_split { &SENT_SPLIT } else { &SENT_VALUE };
                let sent = timed(turn, send(tx, to, priority, message)).await;
                sent.is_ok()
            }
            _ => false,
        };
        if !is_sent {
            add(&FAILED, 1);
        }
    }
}

async fn send<Tx: MessageTx<Key = SourceId>>(
    tx: &mut Tx,
    to: SourceId,
    priority: Priority,
    message: &[u8],
) -> Result<(), Tx::Error> {
    // in frames of its own
    tx.flush().await?;
    tx.switch_to(to, Tx::PeerState::default());
    tx.write_message(Kind::Data1 as u8, priority, message)
        .await?;
    tx.flush().await
}

/// The receiving half of the server's link, which notes the load as the server is done with it.
pub struct Checked<R> {
    rx: R,
    /// How the messages of each stream start
    heads: [Vec<u8, 8>; 2],
}

impl<R> Checked<R> {
    pub fn new(rx: R) -> Self {
        let head = |stream: &Stream| {
            let mut buf = [0; 16];
            let head = stream
                .message(&[], &mut buf)
                .expect("the head has a few bytes");
            Vec::from_slice(head).expect("the head has a few bytes")
        };
        Checked {
            rx,
            heads: [head(&STREAMS[VALUES]), head(&STREAMS[SPLIT])],
        }
    }
}

impl<R: MessageRx<Key = SourceId>> Checked<R> {
    fn note(&self) {
        let Some((from, kind, message)) = self.rx.message() else {
            return;
        };
        if kind != Kind::Data1 as u8 || from.get() != OTHER_NODE {
            return;
        }
        for (stream, head) in STREAMS.iter().zip(&self.heads) {
            if let Some(stamp) = message.strip_prefix(head.as_slice()).and_then(Stamp::read) {
                stream.note(stamp);
            }
        }
    }
}

impl<R: MessageRx<Key = SourceId>> MessageRx for Checked<R> {
    type Error = R::Error;
    type Key = SourceId;

    fn wait_message(&mut self) -> impl Future<Output = Result<(), R::Error>> {
        self.rx.wait_message()
    }

    fn message(&self) -> Option<(SourceId, u8, &[u8])> {
        self.rx.message()
    }

    fn addressed(&self) -> ww_device::Addressed {
        self.rx.addressed()
    }

    fn consume(&mut self) {
        self.note();
        self.rx.consume();
    }

    fn received(&self) -> u64 {
        self.rx.received()
    }

    fn wait_connected(&mut self) -> impl Future<Output = ()> {
        self.rx.wait_connected()
    }

    fn reset(&mut self) {
        self.rx.reset();
    }

    fn max_message_len(&self) -> usize {
        self.rx.max_message_len()
    }
}

impl<R: DiscoveryRx> DiscoveryRx for Checked<R> {
    fn set_own(&mut self, node: Option<NodeId>) {
        self.rx.set_own(node);
    }
}
