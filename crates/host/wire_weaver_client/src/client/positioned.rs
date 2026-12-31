//! Host side of counted and reliable streams (CLT-23), see `docs/api/stream_reliability.md`.
//!
//! The event loop feeds every event of a stream into its [Shared] state: the `ww_stream` [Receiver] sorts it by
//! position (in order, gap, duplicate, late), accepted items go into a bounded queue, per run. User code takes them
//! out through a [PositionedStream] handle (or the two halves of [PositionedStream::split]); what it took (or
//! confirmed, with [AckMode::Explicit]) goes back into the receiver, whose `Ack` the event loop sends.

use crate::rt::StdInstant as Instant;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use ww_client_server::ResourceIndex;

use tracing::warn;
use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
use ww_client_server::{PathKindOwned, StreamSideband};
use ww_stream::rx::{Gaps, Receiver, Verdict};
use ww_stream::{Opened, StreamCursor, StreamHead};

use crate::client::batch::{Batch, BatchItem, ItemTime, Unpacker};
use crate::client::mount_tags::MountBinding;
use crate::client::run_queue::{Entry, RunQueue};
use crate::event_loop::commander::TransportCommander;
use crate::event_loop::event_queue::events_max;
use crate::{Error, Overrun, StreamError};

pub use wire_weaver::stream::Session;
pub use ww_si::Second;
pub use ww_stream::Run;
pub use ww_stream::rx::{AckMode, Cause, DEFAULT_WINDOW};

/// Default of [ClientConfig::stream_queue_bytes](crate::ClientConfig::stream_queue_bytes): bytes of items queued
/// per stream before plain and counted streams drop new ones.
pub const DEFAULT_STREAM_QUEUE_BYTES: usize = 4 << 20;

/// Event of a counted or reliable stream, see [PositionedStream::recv_event].
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent<T, Tf = Second> {
    /// An item, at position `pos` (of its first unit) in its `run`, `units` long.
    ///
    /// When the device sends an item again from inside it (a resend or a resume from a position in the middle of a
    /// multi-unit item), `pos` and `units` cover only the units that are new to the host; `value` and `t` are the
    /// whole item's.
    ///
    /// A batched stream (API-41) gives one `Item` per entry of a batch, one unit each, with the entry's own time;
    /// the items of a batch the host already had are left out.
    ///
    /// Device times in wrapping storage (`U32` µs, `U16` ms, ..) come unwrapped, as a `U64` in the same prefix that
    /// counts on across wraps, for heads and batch items alike (a timed batched stream's items as the full point,
    /// `DeviceMicros<u64>` from `DeviceMicros<u32>`, CLT-70); the count starts over after a disconnect and at a
    /// new clock epoch (`ext`). Each handle (each half of a split) unwraps its own times.
    Item {
        pos: u64,
        units: u64,
        /// Device time of the first unit, when the device sends one.
        t: Option<Tf>,
        /// Rare markers: a new clock epoch after a reboot.
        ext: Option<ww_stream::HeadExt>,
        run: Run,
        value: T,
    },
    /// `units` from `at` on are missing in `run`, and whose loss it is.
    Gap {
        run: Run,
        at: u64,
        units: u64,
        cause: Cause,
    },
    /// The stream was opened again from `cursor` (a resume after a reconnect, or [PositionedStream] opened with a
    /// cursor): positions go on from there, in `session` as the device answered (where its runs start;
    /// `session.ended`: the cursor's session, when the device is in another one now and positions start over).
    Resumed {
        cursor: StreamCursor,
        session: Session,
    },
    /// The backfill run caught up with the live run: one run from here on.
    BackfillDone,
    /// The link went down. With `disconnect_keep_streams` the stream resumes by itself on the next connection
    /// ([StreamEvent::Resumed]), otherwise nothing comes after this.
    Disconnected,
    /// The device closed the stream.
    Closed,
}

/// What happened to a stream's data on its way to user code, see [PositionedStream::stats].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamStats {
    /// Units accepted.
    pub received: u64,
    /// Units the device dropped (producer overflow, store full, no host).
    pub lost_device: u64,
    /// Units lost on the link (counted streams; reliable ones get them resent).
    pub lost_link: u64,
    /// Units the device's store didn't keep for a resume.
    pub lost_store: u64,
    /// Units dropped because this stream's queue on the host was full (plain and counted streams).
    pub lost_host: u64,
    /// Compressed streams (API-55): units of events that arrived but couldn't be decoded, because an event before
    /// them was lost on the link (until the device's next codec restart) or a block was corrupt. Reported as
    /// `Gap { cause: Link }`; not in `lost_link`.
    pub lost_codec: u64,
    /// Compressed streams (API-55): bytes of events decoded, as they came over the link, and what they decoded to
    /// (the serialized items); the ratio is what compression saved.
    pub codec_bytes_in: u64,
    pub codec_bytes_out: u64,
    /// Events received twice.
    pub duplicates: u64,
    /// Events that arrived after their units were reported as a link gap.
    pub late: u64,
    /// Reliable: events dropped because something before them was missing (resent after).
    pub out_of_order: u64,
    /// Reliable: `Resend` requests sent.
    pub resend_requests: u64,
    /// Events in the queue now, and their bytes.
    pub queued: usize,
    pub queued_bytes: usize,
}

fn run_index(run: Run) -> usize {
    match run {
        Run::Live => 0,
        Run::Backfill => 1,
    }
}

/// How a positioned stream is set up on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PositionedConfig {
    pub delivery: ww_self::Delivery,
    pub ack_mode: AckMode,
    /// Reliable: bytes the device may have in flight beyond what was acknowledged
    pub window: u32,
    /// Counted: bytes of items queued before new ones are dropped
    pub queue_bytes: usize,
    /// Batched: what the host asked as the most a batch may wait on the device, µs, asked again on a resume
    pub max_age_us: Option<u32>,
    /// Counted: offer the device to compress (API-55), again on a resume
    pub compression: bool,
}

/// Reliable: bytes of memory the queue may take for each byte of the window. An event of one byte with a device time
/// takes some 14, so only a device that sends little but heads and gaps gets there.
const MEMORY_PER_BYTE_MAX: usize = 16;

/// What a stream's queue holds.
#[derive(Debug, Clone, Copy, Default)]
struct Held {
    /// Of data
    bytes: usize,
    events: usize,
    memory: usize,
}

/// Receiving state of one counted or reliable stream, shared between the event loop and the user's handles.
pub(crate) struct Shared {
    inner: Mutex<Inner>,
    notify: tokio::sync::Notify,
    cond: Condvar,
    /// What the stream's requests are built for, shared with its handles (SRV-129)
    pub(crate) mount: MountBinding,
}

pub(crate) struct Inner {
    pub(crate) path: Vec<ResourceIndex>,
    config: PositionedConfig,
    rx: Receiver,
    /// Live and backfill run, their entries with a sequence number each for the order they arrived in
    queues: [RunQueue; 2],
    next_seq: u64,
    queued_bytes: usize,
    /// Reliable: what was queued at the last open or resume. The device's window starts anew then
    at_open: Held,
    /// Split into a live and a backfill half: events of no run go into both queues
    split: bool,
    /// Units dropped since the last item that fit, per run (counted streams), reported as one gap
    host_gap: [Option<ww_stream::rx::Gap>; 2],
    lost_host: u64,
    /// The codec the device took at the last open or resume (API-55): events are decoded with it
    decoder: Option<ww_lz4::Decoder>,
    /// The decoder has every event since the device's last codec restart
    in_step: bool,
    /// Units of events that couldn't be decoded since the last decoded one, per run, reported as one gap
    codec_gap: [Option<ww_stream::rx::Gap>; 2],
    lost_codec: u64,
    codec_bytes: (u64, u64),
    /// An event loop feeds this stream (it is registered with a connected dispatcher)
    pub(crate) attached: bool,
    /// Every handle is gone, or closed: the event loop forgets the stream
    pub(crate) closed: bool,
    /// The device closed it
    device_closed: bool,
    /// User handles (two after a split): the last one dropped closes the stream
    handles: usize,
    /// The device's answer to the last open or resume, and whether it was a resume (it queued `Resumed`)
    last_open: Option<(Session, bool)>,
}

impl Shared {
    #[cfg(test)]
    pub(crate) fn new(path: Vec<ResourceIndex>, config: PositionedConfig) -> Arc<Self> {
        Shared::in_mount(path, config, MountBinding::default())
    }

    /// The state of a stream whose requests are built for the API of `mount`.
    pub(crate) fn in_mount(
        path: Vec<ResourceIndex>,
        config: PositionedConfig,
        mount: MountBinding,
    ) -> Arc<Self> {
        let delivery = match config.delivery {
            ww_self::Delivery::Counted => ww_stream::rx::Delivery::Counted,
            ww_self::Delivery::Reliable => ww_stream::rx::Delivery::Reliable,
            // plain streams are opened as Stream<T>, never as positioned ones
            ww_self::Delivery::Plain => unreachable!("a plain stream has no positions"),
        };
        Arc::new(Shared {
            inner: Mutex::new(Inner {
                path,
                config,
                rx: Receiver::new(delivery)
                    .window(config.window)
                    .ack_mode(config.ack_mode),
                queues: [RunQueue::new(Run::Live), RunQueue::new(Run::Backfill)],
                next_seq: 0,
                queued_bytes: 0,
                at_open: Held::default(),
                split: false,
                host_gap: [None, None],
                lost_host: 0,
                decoder: None,
                in_step: false,
                codec_gap: [None, None],
                lost_codec: 0,
                codec_bytes: (0, 0),
                attached: false,
                closed: false,
                device_closed: false,
                handles: 1,
                last_open: None,
            }),
            notify: tokio::sync::Notify::new(),
            cond: Condvar::new(),
            mount,
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wake every waiting handle, after the event loop changed something.
    pub(crate) fn wake(&self) {
        self.notify.notify_waiters();
        self.cond.notify_all();
    }
}

impl Inner {
    pub(crate) fn is_reliable(&self) -> bool {
        self.config.delivery == ww_self::Delivery::Reliable
    }

    pub(crate) fn cursor(&self) -> Option<StreamCursor> {
        self.rx.cursor()
    }

    pub(crate) fn max_age_us(&self) -> Option<u32> {
        self.config.max_age_us
    }

    /// Delivery and whether compression is on, for the requests that resume the stream (API-55).
    pub(crate) fn compression(&self) -> (ww_self::Delivery, bool) {
        (self.config.delivery, self.config.compression)
    }

    /// The device answered the open (or a resume from `cursor`), declaring `codec` (API-55): a codec this host
    /// doesn't know never gets here, the event loop opens such a stream again with `raw`.
    pub(crate) fn opened(
        &mut self,
        cursor: Option<StreamCursor>,
        opened: &Opened,
        codec: Option<ww_client_server::stream::StreamCodec>,
    ) {
        // positions may start over (another session): a drop still being counted ends here
        self.flush_host_gaps();
        // the device starts its history over at the first event (it marks it)
        self.decoder = match codec {
            Some(ww_client_server::stream::StreamCodec::Lz4 { .. }) => {
                Some(self.decoder.take().unwrap_or_default())
            }
            Some(ww_client_server::stream::StreamCodec::Unknown(_)) | None => None,
        };
        self.in_step = false;
        let (gaps, ended) = self.rx.opened(cursor, opened);
        self.attached = true;
        let session = Session {
            session: opened.session,
            oldest: opened.oldest,
            live_from: opened.live_from,
            resume_from: opened.resume_from,
            ended,
        };
        self.last_open = Some((session, cursor.is_some()));
        if let Some(cursor) = cursor {
            self.push(Entry::Resumed { cursor, session });
        }
        self.push_gaps(&gaps);
        self.at_open = self.held();
    }

    /// Events in the queue, of both runs.
    fn queued(&self) -> usize {
        self.queues.iter().map(|q| q.len()).sum()
    }

    fn held(&self) -> Held {
        Held {
            bytes: self.queued_bytes,
            events: self.queued(),
            memory: self.queues.iter().map(|q| q.memory()).sum(),
        }
    }

    /// Counted: events the queue holds, each costs memory without an item in it too.
    fn entries_max(&self) -> usize {
        events_max(self.config.queue_bytes, size_of::<(u64, Entry)>())
    }

    /// Reliable: what a device may send that hears no `Ack`, in bytes and in events (a byte each at least). Its first
    /// grant is its own choice, up to [DEFAULT_WINDOW].
    fn window_max(&self) -> usize {
        self.config.window.max(DEFAULT_WINDOW) as usize
    }

    /// Reliable: the device sent on past its window. It sends an event only while less than the window is on the way,
    /// so an honest device's next event finds less than that queued.
    fn overrun(&self) -> Option<Overrun> {
        let max = self.window_max();
        let (held, at_open) = (self.held(), &self.at_open);
        let is_over = held.bytes >= at_open.bytes.saturating_add(max)
            || held.events >= at_open.events.saturating_add(max)
            || held.memory
                >= at_open
                    .memory
                    .saturating_add(max.saturating_mul(MEMORY_PER_BYTE_MAX));
        (self.is_reliable() && is_over).then(|| Overrun::ReliableWindow {
            path: self.path.iter().map(|p| p.get().0).collect(),
            window: max,
        })
    }

    /// An event of this stream arrived. Err: the device sent more than the stream allows, its link ends.
    pub(crate) fn on_item(&mut self, head: StreamHead, data: &[u8]) -> Result<(), Overrun> {
        match self.rx.on_item(&head) {
            Verdict::Accept {
                run,
                gaps,
                backfill_done,
                skip,
            } => {
                let i = run_index(run);
                if gaps.iter().next().is_some() {
                    // in position order: units not decoded before the new gaps
                    self.flush_codec_gap(i);
                }
                self.push_gaps(&gaps);
                let decoded;
                let data = match self.decode(&head, &gaps, run, skip, data) {
                    Some(Some(bytes)) => {
                        decoded = bytes;
                        decoded.as_slice()
                    }
                    Some(None) => data,
                    None => {
                        if backfill_done {
                            self.push(Entry::BackfillDone);
                        }
                        return Ok(());
                    }
                };
                self.flush_codec_gap(i);
                if let Some(overrun) = self.overrun() {
                    return Err(overrun);
                }
                let is_full = self.queued_bytes + data.len() > self.config.queue_bytes
                    || self.queued() >= self.entries_max();
                if !self.is_reliable() && is_full {
                    // plain drop-newest: reported as one gap once an item fits again
                    let gap = self.host_gap[i].get_or_insert(ww_stream::rx::Gap {
                        run,
                        at: head.pos + skip,
                        units: 0,
                        cause: Cause::Host,
                    });
                    gap.units = head.end() - gap.at;
                    self.lost_host += head.units - skip;
                } else {
                    if let Some(gap) = self.host_gap[i].take() {
                        warn!(
                            "stream {:?}: host queue full, dropped {} units at {}",
                            self.path, gap.units, gap.at
                        );
                        self.push(Entry::Gap(gap));
                    }
                    let seq = self.take_seq();
                    self.queued_bytes += data.len();
                    self.queues[i].push_item(seq, head, skip, data);
                }
                if backfill_done {
                    self.push(Entry::BackfillDone);
                }
            }
            Verdict::Had {
                gaps,
                backfill_done,
            } => {
                self.push_gaps(&gaps);
                if backfill_done {
                    self.push(Entry::BackfillDone);
                }
            }
            Verdict::Duplicate | Verdict::Late | Verdict::OutOfOrder | Verdict::NotOpen => {}
        }
        Ok(())
    }

    /// Sideband from the device.
    pub(crate) fn on_sideband(&mut self, sideband: StreamSideband) {
        match sideband {
            StreamSideband::Query { sent, backfill } => {
                let gaps = self.rx.on_query(sent.0, backfill.map(|b| b.0));
                self.push_gaps(&gaps);
            }
            // once: a device may repeat it for as long as the handle lives
            StreamSideband::Close if !self.device_closed => {
                self.device_closed = true;
                self.rx.close();
                self.push(Entry::Closed);
            }
            _ => {}
        }
    }

    /// Sideband to send now (`Ack`, `Resend`).
    pub(crate) fn poll(&mut self, now_ms: u64) -> Option<StreamSideband> {
        if self.closed || self.device_closed {
            return None;
        }
        self.rx.poll(now_ms)
    }

    /// The link went down (`keep`: the stream stays registered for a resume on the next connection).
    pub(crate) fn disconnected(&mut self, keep: bool) {
        self.flush_host_gaps();
        self.rx.close();
        self.attached = keep;
        self.push(Entry::Disconnected);
    }

    /// A resume failed: nothing more comes.
    pub(crate) fn ended(&mut self) {
        self.attached = false;
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.closed || self.device_closed
    }

    /// Decode an accepted event of a compressed stream (API-55): `Some(None)` for a stream that isn't compressed,
    /// `Some(Some(item))`, or `None` when it can't be decoded (counted as a gap).
    fn decode(
        &mut self,
        head: &StreamHead,
        gaps: &Gaps,
        run: Run,
        skip: u64,
        data: &[u8],
    ) -> Option<Option<Vec<u8>>> {
        let Some(decoder) = &mut self.decoder else {
            return Some(None);
        };
        if head.ext.is_some_and(|e| e.codec_restart) {
            decoder.reset();
            self.in_step = true;
        } else if gaps.iter().any(|g| g.cause == Cause::Link) {
            // the device's history has events the decoder never saw
            self.in_step = false;
        }
        if self.in_step {
            match decoder.decode(data) {
                Ok(item) => {
                    self.codec_bytes.0 += data.len() as u64;
                    self.codec_bytes.1 += item.len() as u64;
                    return Some(Some(item.to_vec()));
                }
                Err(e) => {
                    warn!("stream {:?}: event at {}: {e}", self.path, head.pos);
                    self.in_step = false;
                }
            }
        }
        let gap = self.codec_gap[run_index(run)].get_or_insert(ww_stream::rx::Gap {
            run,
            at: head.pos + skip,
            units: 0,
            cause: Cause::Link,
        });
        gap.units = head.end() - gap.at;
        self.lost_codec += head.units - skip;
        None
    }

    /// Report the units of a run that couldn't be decoded (API-55), once something after them was.
    fn flush_codec_gap(&mut self, i: usize) {
        if let Some(gap) = self.codec_gap[i].take() {
            warn!(
                "stream {:?}: {} units at {} not decoded: an event before them was lost, waiting for the device's codec restart",
                self.path, gap.units, gap.at
            );
            self.push(Entry::Gap(gap));
        }
    }

    /// Report the units dropped because the host queue was full (counted streams) that no item has closed yet.
    fn flush_host_gaps(&mut self) {
        for i in 0..self.codec_gap.len() {
            self.flush_codec_gap(i);
        }
        for i in 0..self.host_gap.len() {
            if let Some(gap) = self.host_gap[i].take() {
                warn!(
                    "stream {:?}: host queue full, dropped {} units at {}",
                    self.path, gap.units, gap.at
                );
                self.push(Entry::Gap(gap));
            }
        }
    }

    fn push_gaps(&mut self, gaps: &Gaps) {
        for gap in gaps.iter() {
            warn!(
                "stream {:?}: {} units lost at {} ({:?}, {:?} run)",
                self.path, gap.units, gap.at, gap.cause, gap.run
            );
            if !self.is_reliable() && self.queued() >= self.entries_max() {
                // no place: part of the one gap reported once an item fits again
                let host_gap = self.host_gap[run_index(gap.run)].get_or_insert(*gap);
                host_gap.cause = Cause::Host;
                host_gap.units = (gap.at + gap.units).saturating_sub(host_gap.at);
                continue;
            }
            self.push(Entry::Gap(*gap));
        }
    }

    fn take_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    fn push(&mut self, entry: Entry) {
        let seq = self.take_seq();
        self.queued_bytes += entry.bytes();
        match entry.run() {
            Some(run) => self.queues[run_index(run)].push(seq, entry),
            None if self.split => {
                let copy = match &entry {
                    Entry::Resumed { cursor, session } => Entry::Resumed {
                        cursor: *cursor,
                        session: *session,
                    },
                    Entry::Disconnected => Entry::Disconnected,
                    Entry::Closed => Entry::Closed,
                    _ => unreachable!("events of a run"),
                };
                self.queues[1].push(seq, copy);
                self.queues[0].push(seq, entry);
            }
            None => self.queues[0].push(seq, entry),
        }
    }

    /// Next entry for a handle of `run` (None: both, in arrival order).
    fn pop(&mut self, run: Option<Run>) -> Option<Entry> {
        let i = match run {
            Some(run) => run_index(run),
            None => match (self.queues[0].front_seq(), self.queues[1].front_seq()) {
                (Some(a), Some(b)) => usize::from(b < a),
                (None, Some(_)) => 1,
                _ => 0,
            },
        };
        let entry = self.queues[i].pop()?;
        self.queued_bytes -= entry.bytes();
        if let Entry::Item { head, bytes, .. } = &entry {
            self.rx.delivered(head, bytes.len());
        }
        Some(entry)
    }

    /// Nothing more will come for a handle: closed, or no event loop feeds the stream.
    fn finished(&self, run: Option<Run>) -> bool {
        let empty = match run {
            Some(run) => self.queues[run_index(run)].is_empty(),
            None => self.queues.iter().all(|q| q.is_empty()),
        };
        empty && (self.closed || self.device_closed || !self.attached)
    }

    fn stats(&self) -> StreamStats {
        let rx = self.rx.stats();
        StreamStats {
            received: rx.received,
            lost_device: rx.lost_device,
            lost_link: rx.lost_link,
            lost_store: rx.lost_store,
            lost_host: self.lost_host,
            lost_codec: self.lost_codec,
            codec_bytes_in: self.codec_bytes.0,
            codec_bytes_out: self.codec_bytes.1,
            duplicates: rx.duplicates,
            late: rx.late,
            out_of_order: rx.out_of_order,
            resend_requests: rx.resend_requests,
            queued: self.queued(),
            queued_bytes: self.queued_bytes,
        }
    }
}

/// Handle of a counted or reliable stream, returned by opening it (`device.samples(config).call().await`), see
/// `docs/api/stream_reliability.md`. Dropping it (both halves after [split](Self::split)) closes the stream.
///
/// ```ignore
/// let (actual, mut samples) = adc.samples(config).call().await??;
/// while let Ok(ev) = samples.recv_event().await {
///     match ev {
///         StreamEvent::Item { pos, t, value, run, .. } => { .. }
///         StreamEvent::Gap { at, units, cause, .. } => { .. }
///         _ => {}
///     }
/// }
/// save(samples.cursor()); // with the data, for samples_resume(cursor) after a restart
/// ```
pub struct PositionedStream<T, Tf = Second> {
    pub(crate) shared: Arc<Shared>,
    pub(crate) transport_cmd_tx: TransportCommander,
    pub(crate) path_kind: PathKindOwned,
    /// Some for a half of [Self::split]
    pub(crate) run: Option<Run>,
    /// Batched streams: how an event becomes items
    pub(crate) unpacker: Unpacker<T, Tf>,
    /// Items of the last batch not taken yet
    pub(crate) pending: VecDeque<StreamEvent<T, Tf>>,
    pub(crate) _phantom: PhantomData<T>,
}

impl<T: DeserializeShrinkWrapOwned, Tf: ItemTime> PositionedStream<T, Tf> {
    /// Next event: an item, a gap, a resume, ...; [StreamError::Closed] once nothing more can come (closed, or the
    /// link went down without `disconnect_keep_streams`).
    pub async fn recv_event(&mut self) -> Result<StreamEvent<T, Tf>, StreamError> {
        let shared = self.shared.clone();
        loop {
            let mut notified = pin!(shared.notify.notified());
            notified.as_mut().enable();
            if let Some(ev) = self.try_take()? {
                return Ok(ev);
            }
            notified.await;
        }
    }

    /// Blocking variant of [Self::recv_event].
    pub fn recv_event_blocking(&mut self) -> Result<StreamEvent<T, Tf>, StreamError> {
        self.take_blocking(None)
    }

    /// Next event if there is one queued, without waiting.
    pub fn try_recv_event(&mut self) -> Result<Option<StreamEvent<T, Tf>>, StreamError> {
        self.try_take()
    }

    /// Same as [Self::recv_event_blocking], but fails with [Error::Timeout] when nothing arrives within `timeout`.
    pub fn recv_event_timeout_blocking(
        &mut self,
        timeout: Duration,
    ) -> Result<StreamEvent<T, Tf>, StreamError> {
        self.take_blocking(Some(Instant::now() + timeout))
    }

    /// Next value; gaps, resumes and disconnects are skipped (they are counted in [Self::stats] and logged).
    pub async fn recv(&mut self) -> Result<T, StreamError> {
        loop {
            if let StreamEvent::Item { value, .. } = self.recv_event().await? {
                return Ok(value);
            }
        }
    }

    /// Blocking variant of [Self::recv].
    pub fn recv_blocking(&mut self) -> Result<T, StreamError> {
        loop {
            if let StreamEvent::Item { value, .. } = self.recv_event_blocking()? {
                return Ok(value);
            }
        }
    }

    /// Next value if there is one queued, without waiting.
    pub fn try_recv(&mut self) -> Result<Option<T>, StreamError> {
        while let Some(ev) = self.try_take()? {
            if let StreamEvent::Item { value, .. } = ev {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    /// The rest of the next batch, or the next one whole (API-41): its items, each with its device time, for code
    /// that works on blocks. Gaps, resumes and disconnects are skipped as by [Self::recv]. An item of a stream that
    /// isn't batched is a batch of one.
    pub async fn recv_batch(&mut self) -> Result<Batch<T, Tf>, StreamError> {
        loop {
            let ev = self.recv_event().await?;
            if let Some(batch) = self.batch_from(ev) {
                return Ok(batch);
            }
        }
    }

    /// Blocking variant of [Self::recv_batch].
    pub fn recv_batch_blocking(&mut self) -> Result<Batch<T, Tf>, StreamError> {
        loop {
            let ev = self.recv_event_blocking()?;
            if let Some(batch) = self.batch_from(ev) {
                return Ok(batch);
            }
        }
    }

    /// `ev` and the items of its batch still pending, if it is an item.
    fn batch_from(&mut self, ev: StreamEvent<T, Tf>) -> Option<Batch<T, Tf>> {
        let StreamEvent::Item {
            pos, t, run, value, ..
        } = ev
        else {
            return None;
        };
        let mut items = vec![BatchItem { t, value }];
        // the pending events are the rest of this item's batch, nothing else
        items.extend(self.pending.drain(..).filter_map(|ev| match ev {
            StreamEvent::Item { t, value, .. } => Some(BatchItem { t, value }),
            _ => None,
        }));
        Some(Batch { pos, run, items })
    }

    fn try_take(&mut self) -> Result<Option<StreamEvent<T, Tf>>, StreamError> {
        loop {
            if let Some(ev) = self.pending.pop_front() {
                return Ok(Some(ev));
            }
            let mut inner = self.shared.lock();
            match inner.pop(self.run) {
                Some(entry) => {
                    drop(inner);
                    if let Some(ev) = self.take_entry(entry)? {
                        return Ok(Some(ev));
                    }
                }
                None if inner.finished(self.run) => return Err(StreamError::Closed),
                None => return Ok(None),
            }
        }
    }

    /// The next event, waiting until `deadline` (forever without one).
    fn take_blocking(
        &mut self,
        deadline: Option<Instant>,
    ) -> Result<StreamEvent<T, Tf>, StreamError> {
        loop {
            if let Some(ev) = self.pending.pop_front() {
                return Ok(ev);
            }
            let shared = self.shared.clone();
            let mut inner = shared.lock();
            let entry = loop {
                if let Some(entry) = inner.pop(self.run) {
                    break entry;
                }
                if inner.finished(self.run) {
                    return Err(StreamError::Closed);
                }
                inner = match deadline {
                    None => shared.cond.wait(inner).unwrap_or_else(|e| e.into_inner()),
                    Some(deadline) => {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            return Err(Error::Timeout.into());
                        }
                        shared
                            .cond
                            .wait_timeout(inner, left)
                            .unwrap_or_else(|e| e.into_inner())
                            .0
                    }
                };
            };
            drop(inner);
            if let Some(ev) = self.take_entry(entry)? {
                return Ok(ev);
            }
        }
    }

    /// The event of an entry; for a batched stream the first new item of its batch, the others go to `pending`
    /// (None: the host had every item of it).
    fn take_entry(&mut self, entry: Entry) -> Result<Option<StreamEvent<T, Tf>>, StreamError> {
        let Entry::Item {
            head,
            skip,
            run,
            bytes,
        } = entry
        else {
            if matches!(entry, Entry::Disconnected) {
                // the device may come back rebooted
                self.unpacker.restart();
            }
            return to_event(entry, None).map(Some);
        };
        self.unpacker.on_head(head.ext.as_ref());
        if !self.unpacker.is_batched() {
            let t = self.unpacker.head_time(head.t);
            return to_event(
                Entry::Item {
                    head,
                    skip,
                    run,
                    bytes,
                },
                t,
            )
            .map(Some);
        }
        let items = self.unpacker.unpack(&bytes)?;
        if items.len() as u64 != head.units {
            warn!(
                "batched stream {:?}: an event of {} units has {} items",
                self.path_kind,
                head.units,
                items.len()
            );
        }
        let mut ext = head.ext;
        for (i, item) in items.into_iter().enumerate().skip(skip as usize) {
            self.pending.push_back(StreamEvent::Item {
                pos: head.pos + i as u64,
                units: 1,
                t: item.t,
                ext: ext.take(),
                run,
                value: item.value,
            });
        }
        Ok(self.pending.pop_front())
    }

    /// Split into the live run and the backfill run, two handles each delivering its run in order (a dashboard
    /// reads the live one, a recorder both). Call it right after opening; resumes, disconnects and closes come
    /// to both halves.
    pub fn split(self) -> (PositionedStream<T, Tf>, PositionedStream<T, Tf>) {
        let mut inner = self.shared.lock();
        inner.split = true;
        inner.handles += 1;
        drop(inner);
        let backfill = PositionedStream {
            shared: self.shared.clone(),
            transport_cmd_tx: self.transport_cmd_tx.clone(),
            path_kind: self.path_kind.clone(),
            run: Some(Run::Backfill),
            unpacker: self.unpacker.fork(),
            pending: VecDeque::new(),
            _phantom: PhantomData,
        };
        let mut live = self;
        live.run = Some(Run::Live);
        (live, backfill)
    }
}

impl<T, Tf> PositionedStream<T, Tf> {
    /// Where to resume from after a restart: every unit before it was received (counted), or acknowledged
    /// (reliable, see [AckMode]). Save it with the data, pass it to `<name>_resume(cursor)` after a restart.
    /// None before the stream was opened.
    pub fn cursor(&self) -> Option<StreamCursor> {
        self.shared.lock().cursor()
    }

    /// Session the stream is in, as numbered by the device.
    pub fn session(&self) -> Option<u32> {
        self.shared.lock().rx.session()
    }

    /// How the device answered the last open or resume: its session and where the runs start. None before the
    /// stream was opened.
    pub fn opened(&self) -> Option<Session> {
        self.shared.lock().last_open.map(|(session, _)| session)
    }

    /// The device's answer to an open without a cursor, while it is the last one: the first item of
    /// `into_item_stream` (an open from a cursor queues [StreamEvent::Resumed] instead).
    pub(crate) fn fresh_open(&self) -> Option<Session> {
        match self.shared.lock().last_open {
            Some((session, false)) => Some(session),
            _ => None,
        }
    }

    /// A backfill run is going on.
    pub fn is_backfilling(&self) -> bool {
        self.shared.lock().rx.is_backfilling()
    }

    /// Confirm every unit before `pos` (an event's end, `pos + units` of an item) with [AckMode::Explicit],
    /// e.g. after writing the data to disk: the device frees it from its store.
    pub fn ack(&self, pos: u64) {
        self.shared.lock().rx.ack(pos);
    }

    pub fn stats(&self) -> StreamStats {
        self.shared.lock().stats()
    }

    /// Close the stream on the device; nothing more is received.
    pub async fn close(&self) -> Result<(), StreamError> {
        self.mark_closed();
        self.transport_cmd_tx
            .send_stream_sideband(self.path_kind.clone(), StreamSideband::Close, None)
            .await?;
        Ok(())
    }

    /// Blocking variant of [Self::close].
    pub fn close_blocking(&self) -> Result<(), StreamError> {
        self.mark_closed();
        self.transport_cmd_tx.send_stream_sideband_blocking(
            self.path_kind.clone(),
            StreamSideband::Close,
            None,
        )?;
        Ok(())
    }

    fn mark_closed(&self) {
        let mut inner = self.shared.lock();
        inner.closed = true;
        inner.rx.close();
        drop(inner);
        self.shared.wake();
    }
}

impl<T, Tf> Drop for PositionedStream<T, Tf> {
    fn drop(&mut self) {
        let mut inner = self.shared.lock();
        inner.handles -= 1;
        // the other half of a split keeps it open
        if inner.handles > 0 || inner.closed {
            return;
        }
        drop(inner);
        self.mark_closed();
        // can't wait here: a place in the command queue, or no Close (the device keeps sending to a host that drops)
        if let Ok(Some(permit)) = self.transport_cmd_tx.try_reserve()
            && let Ok(cmd) = self
                .transport_cmd_tx
                .sideband_command(self.path_kind.clone(), StreamSideband::Close)
        {
            // refused where the device's API changed: no stream of this handle is there
            _ = permit.send(cmd);
        }
    }
}

/// The event of `entry`; an item's time is `t` (its head's, unwrapped).
fn to_event<T: DeserializeShrinkWrapOwned, Tf>(
    entry: Entry,
    t: Option<Tf>,
) -> Result<StreamEvent<T, Tf>, StreamError> {
    Ok(match entry {
        Entry::Item {
            head,
            skip,
            run,
            bytes,
        } => StreamEvent::Item {
            pos: head.pos + skip,
            units: head.units - skip,
            t,
            ext: head.ext,
            run,
            value: T::from_ww_bytes_owned(&bytes)?,
        },
        Entry::Gap(gap) => StreamEvent::Gap {
            run: gap.run,
            at: gap.at,
            units: gap.units,
            cause: gap.cause,
        },
        Entry::Resumed { cursor, session } => StreamEvent::Resumed { cursor, session },
        Entry::BackfillDone => StreamEvent::BackfillDone,
        Entry::Disconnected => StreamEvent::Disconnected,
        Entry::Closed => StreamEvent::Closed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counted(queue_bytes: usize) -> Arc<Shared> {
        Shared::new(
            vec![],
            PositionedConfig {
                delivery: ww_self::Delivery::Counted,
                ack_mode: AckMode::OnReceive,
                window: DEFAULT_WINDOW,
                queue_bytes,
                max_age_us: None,
                compression: true,
            },
        )
    }

    fn entries(inner: &mut Inner) -> Vec<String> {
        core::iter::from_fn(|| inner.pop(None))
            .map(|e| format!("{e:?}"))
            .collect()
    }

    /// A counted stream drops items while the host queue is full, then the device reboots (a new session, positions
    /// from 0): the drop is reported in the old session, the new one starts clean (it panicked on an underflow).
    #[test]
    fn host_queue_gap_ends_at_reopen() {
        let shared = counted(16);
        let mut inner = shared.lock();
        let opened = |session| Opened {
            session,
            oldest: 0,
            live_from: 0,
            resume_from: None,
        };
        inner.opened(None, &opened(1), None);
        for pos in 0..100 {
            inner.on_item(StreamHead::at(pos), &[0; 8]).unwrap();
        }
        assert!(inner.host_gap[0].is_some());
        inner.disconnected(true);
        let cursor = inner.cursor();
        inner.opened(cursor, &opened(2), None);
        inner.on_item(StreamHead::at(0), &[0; 8]).unwrap();
        let got = entries(&mut inner);
        assert!(got[2].contains("at: 2, units: 98, cause: Host"), "{got:?}");
        assert!(got[3].starts_with("Disconnected"), "{got:?}");
        assert!(got[4].starts_with("Resumed"), "{got:?}");
        assert_eq!(got.len(), 5, "{got:?}");
        // the queue was still full: a new drop, in the new session's positions
        let gap = inner.host_gap[0].unwrap();
        assert_eq!((gap.at, gap.units), (0, 1));
        assert_eq!(inner.lost_host, 99);
    }

    /// A compressed counted stream (API-55) from `ww_stream`'s `Compressed`: items come out decoded; an event lost
    /// on the link makes the ones after it undecodable until the device's next codec restart, reported as one gap.
    #[test]
    fn compressed_stream_decodes_and_heals() {
        use ww_stream::codec::{Compressed, CountedState};
        let mut dev = Compressed::new(ww_lz4::Encoder::<1024, 4096>::new(1024)).restart_every(600);
        let (opened, codec) = dev.open_session(1, false);
        assert!(codec.is_some());
        let shared = counted(1 << 20);
        let mut inner = shared.lock();
        inner.opened(None, &opened, codec);
        let item = |i: u64| format!("line {i}: the same text again and again\r\n").into_bytes();
        for i in 0..40 {
            let bytes = item(i);
            let head = dev.head(bytes.len() as u64, None).unwrap();
            let mut buf = [0u8; 256];
            let n = dev
                .write_item(&mut buf, |b: &mut [u8]| {
                    b[..bytes.len()].copy_from_slice(&bytes);
                    Ok(bytes.len())
                })
                .unwrap();
            if i == 10 {
                continue; // lost on the link
            }
            inner.on_item(head, &buf[..n]).unwrap();
        }
        let mut items = vec![];
        let mut gaps = vec![];
        while let Some(e) = inner.pop(None) {
            match e {
                Entry::Item { bytes, .. } => items.push(bytes),
                Entry::Gap(g) => gaps.push((g.at, g.units, g.cause)),
                other => panic!("{other:?}"),
            }
        }
        let len = |i: u64| item(i).len() as u64;
        let at = |i: u64| (0..i).map(len).sum::<u64>();
        // event 10 lost on the link, 11.. not decodable until the restart after 600 bytes (event 15)
        let first_back = (11..40)
            .find(|&i| at(i) >= 600 && at(i) - at(i - 1) > 0 && items.contains(&item(i)))
            .unwrap();
        assert_eq!(gaps[0], (at(10), len(10), Cause::Link));
        assert_eq!(gaps[1], (at(11), at(first_back) - at(11), Cause::Link));
        assert_eq!(gaps.len(), 2, "{gaps:?}");
        let want: Vec<_> = (0..40)
            .filter(|&i| i < 10 || i >= first_back)
            .map(item)
            .collect();
        assert_eq!(items, want);
        let stats = inner.stats();
        assert_eq!(stats.lost_codec, at(first_back) - at(11));
        assert_eq!(stats.lost_link, len(10));
    }

    /// Items without data and gaps cost memory too (CLT-126): past the bound they are one gap of the host's.
    #[test]
    fn counted_queue_is_bounded_in_entries() {
        let shared = counted(16);
        let mut inner = shared.lock();
        let opened = Opened {
            session: 1,
            oldest: 0,
            live_from: 0,
            resume_from: None,
        };
        inner.opened(None, &opened, None);
        let max = inner.entries_max();
        // every second unit is lost on the link: a gap and an item each
        let sent = 2 * max as u64;
        for i in 0..sent {
            inner.on_item(StreamHead::at(2 * i + 1), &[]).unwrap();
        }
        assert_eq!(inner.queued(), max);
        // read: what was dropped is one gap up to the last item sent, no unit is missing
        let mut at = 0;
        while let Some(entry) = inner.pop(None) {
            at = match entry {
                Entry::Item { head, .. } => head.end(),
                Entry::Gap(gap) => gap.at + gap.units,
                other => panic!("{other:?}"),
            };
        }
        inner.flush_host_gaps();
        let Some(Entry::Gap(gap)) = inner.pop(None) else {
            panic!("a gap");
        };
        assert_eq!((gap.at, gap.at + gap.units), (at, 2 * sent));
        assert_eq!(gap.cause, Cause::Host);
    }

    /// A reliable stream without a reader.
    fn unread() -> Arc<Shared> {
        let config = PositionedConfig {
            delivery: ww_self::Delivery::Reliable,
            ack_mode: AckMode::OnReceive,
            window: DEFAULT_WINDOW,
            queue_bytes: DEFAULT_STREAM_QUEUE_BYTES,
            max_age_us: None,
            compression: false,
        };
        let shared = Shared::new(vec![], config);
        let opened = Opened {
            session: 1,
            oldest: 0,
            live_from: 0,
            resume_from: None,
        };
        shared.lock().opened(None, &opened, None);
        shared
    }

    /// An honest device's events of one byte fill the window, in a small multiple of its memory (CLT-133).
    #[test]
    fn a_window_of_tiny_events_takes_little_memory() {
        let shared = unread();
        let mut inner = shared.lock();
        let window = u64::from(DEFAULT_WINDOW);
        for pos in 0..window {
            inner
                .on_item(StreamHead::at(pos), &[1])
                .expect("within the window");
        }
        let held = inner.held();
        assert_eq!(held.bytes, window as usize);
        assert!(held.memory <= 4 * window as usize, "{held:?}");
        let past = inner.on_item(StreamHead::at(window), &[1]);
        assert!(matches!(past, Err(Overrun::ReliableWindow { .. })));
    }

    /// Events of one byte that each report a loss cost more than their data: the memory ends the link (CLT-133).
    #[test]
    fn a_flood_of_gaps_ends_at_the_memory_limit() {
        let shared = unread();
        let mut inner = shared.lock();
        let limit = MEMORY_PER_BYTE_MAX * DEFAULT_WINDOW as usize;
        let mut pos = 1;
        let overrun = loop {
            let head = StreamHead {
                lost: Some(1),
                ..StreamHead::at(pos)
            };
            if let Err(overrun) = inner.on_item(head, &[1]) {
                break overrun;
            }
            pos += 2;
        };
        assert!(matches!(overrun, Overrun::ReliableWindow { .. }));
        let held = inner.held();
        assert!(held.memory < limit + 1024, "{held:?}");
        assert!(held.bytes < DEFAULT_WINDOW as usize / 2, "{held:?}");
    }

    /// A device may repeat `Close` for as long as the handle lives.
    #[test]
    fn repeated_close_is_queued_once() {
        let shared = counted(16);
        let mut inner = shared.lock();
        for _ in 0..1000 {
            inner.on_sideband(StreamSideband::Close);
        }
        assert_eq!(entries(&mut inner), ["Closed"]);
    }
}
