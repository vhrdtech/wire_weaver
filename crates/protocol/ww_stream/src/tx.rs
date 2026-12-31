//! Sender state machines of counted and reliable streams.
//!
//! [Counted] only counts: it gives every event its position and the units dropped before it, and keeps counting
//! while no host is there, so the first event after a reconnect says exactly what the host missed.
//!
//! [Reliable] keeps every event in a [StreamStore] until the host acknowledges it, sends while the bytes in flight
//! stay within the host's grant, goes back to where the host asks on `Resend` (go-back-N), and after a resume
//! sends two runs: the live run from the newest event on, and the backlog (backfill run) with what the live run
//! leaves of the link.

pub use crate::window::{DEFAULT_INITIAL_GRANT, DEFAULT_QUERY_INTERVAL_MS};

use crate::counters::{Counting, StreamCnt, TxStats};
use crate::sched::{Priority, StreamReady};
use crate::store::{PushError, StreamStore};
use crate::window::{Window, WindowChange};
use crate::{HeadExt, Opened, ResumeError, Run, StreamCursor, StreamHead};
use wire_weaver::shrink_wrap::{UVlq32, UVlq64};
use ww_client_server::StreamSideband;
use ww_client_server::stream::{StoreStatus, StreamStatus};
use ww_si::{Bytes, Second};

/// Sender of a counted stream: positions, `lost`, sessions. No store, nothing resent.
///
/// The producer asks for the head of each event with [Counted::head] and sends it right away (generated `_send`);
/// [Counted::unsent] when sending failed, [Counted::lost] for units it dropped itself.
pub struct Counted {
    session: Option<u32>,
    attached: bool,
    /// Position of the next unit, the lost ones included
    next: u64,
    /// Units lost since the last event, go into the next event's `lost`
    pending_lost: u64,
    pending_ext: Option<HeadExt>,
    counting: Counting,
}

impl Default for Counted {
    fn default() -> Self {
        Self::new()
    }
}

impl Counted {
    /// No session yet, no host.
    pub const fn new() -> Self {
        Counted {
            session: None,
            attached: false,
            next: 0,
            pending_lost: 0,
            pending_ext: None,
            counting: Counting::new(),
        }
    }

    /// Count into these `cnt` instance counters as well.
    #[cfg(feature = "cnt")]
    pub fn counters(mut self, counters: &'static cnt::Counters<StreamCnt>) -> Self {
        self.counting.cnt = Some(counters);
        self
    }

    /// What happened to the data so far.
    pub fn stats(&self) -> &TxStats {
        &self.counting.stats
    }

    /// Current session, `None` before the first one.
    pub fn session(&self) -> Option<u32> {
        self.session
    }

    /// A host has the stream open.
    pub fn is_attached(&self) -> bool {
        self.attached
    }

    /// Position of the next unit.
    pub fn next_pos(&self) -> u64 {
        self.next
    }

    /// A new session without a host (the device starts the stream by itself): positions from 0, units made until a
    /// host resumes are counted as lost.
    pub fn start_session(&mut self, session: u32) {
        self.session = Some(session);
        self.attached = false;
        self.next = 0;
        self.pending_lost = 0;
    }

    /// The host opened the stream (its function returned `Ok`): a new session, positions from 0.
    pub fn open(&mut self, session: u32) -> Opened {
        self.start_session(session);
        self.attached = true;
        Opened {
            session,
            oldest: 0,
            live_from: 0,
            resume_from: None,
        }
    }

    /// The host resumes from `cursor`: the session goes on, the next event's position tells the host what it missed
    /// (`live_from` is where it continues). A cursor of another session gets the current one, the host reports its
    /// old session as ended.
    pub fn resume(&mut self, cursor: StreamCursor) -> Result<Opened, ResumeError<()>> {
        let session = self.session.ok_or(ResumeError::NoSession)?;
        let _ = cursor;
        self.attached = true;
        Ok(Opened {
            session,
            oldest: self.next,
            live_from: self.next,
            resume_from: None,
        })
    }

    /// The host closed the stream or the link went down: the session goes on, units are counted as lost until a
    /// host resumes.
    pub fn detach(&mut self) {
        self.attached = false;
    }

    /// The producer dropped `units` before they reached the stream (its own ring overflowed): they go into the
    /// next event's `lost`.
    pub fn lost(&mut self, units: u64) {
        self.next += units;
        self.pending_lost += units;
        self.counting.add(StreamCnt::LostProducer, units);
    }

    /// Mark the next event: after a reboot, the clock epoch the timestamps from here on belong to.
    pub fn set_ext(&mut self, ext: HeadExt) {
        self.pending_ext = Some(ext);
    }

    /// Head of the next event of `units` units made at `t`, to send right away. `None` while no host has the
    /// stream open: the units are counted as lost (and go into the next event's `lost` when there is a session).
    pub fn head(&mut self, units: u64, t: Option<Second>) -> Option<StreamHead> {
        if !self.attached {
            if self.session.is_some() {
                self.next += units;
                self.pending_lost += units;
            }
            self.counting.add(StreamCnt::LostNoHost, units);
            return None;
        }
        let head = StreamHead {
            pos: self.next,
            units,
            lost: (self.pending_lost > 0).then_some(self.pending_lost),
            t,
            ext: self.pending_ext.take(),
        };
        self.next += units;
        self.pending_lost = 0;
        self.counting.add(StreamCnt::Sent, units);
        Some(head)
    }

    /// Drop a codec restart marker an unsent event left for the next one (API-55): the codec marks its own.
    pub(crate) fn clear_codec_restart(&mut self) {
        if let Some(ext) = &mut self.pending_ext {
            ext.codec_restart = false;
            if *ext == HeadExt::default() {
                self.pending_ext = None;
            }
        }
    }

    /// State for a read on the stream.
    pub fn status(&self) -> StreamStatus {
        StreamStatus {
            open: self.attached,
            session: self.session.map(UVlq32),
            next: UVlq64(self.next),
            oldest: None,
            newest: None,
            in_flight: Bytes::new(UVlq64(0)),
            store: None,
        }
    }

    /// The event with `head` couldn't be sent: its units, and the `lost` it carried, go into the next event's
    /// `lost`, so the host sees a device loss instead of a link loss.
    pub fn unsent(&mut self, head: &StreamHead) {
        self.pending_lost += head.units + head.lost_units();
        if let Some(ext) = head.ext {
            self.pending_ext.get_or_insert(ext);
        }
        self.counting.stats.sent = self.counting.stats.sent.saturating_sub(head.units);
        self.counting.add(StreamCnt::LostNoHost, head.units);
    }
}

/// What [Reliable::push] did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pushed {
    Stored,
    /// Dropped (store full, no session) and counted, its units go into the next event's `lost`.
    Lost,
}

/// Why a generated `<stream>_push` failed: the item didn't serialize (nothing was pushed or counted), or the store
/// failed (the units were counted as lost).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushItemError<E> {
    Serialize(wire_weaver::shrink_wrap::Error),
    Store(E),
}

/// An event to send, see [Reliable::next_event].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outgoing<'b> {
    /// Head as stored, with `lost` covering what the host won't get before it in this run.
    pub head: StreamHead,
    pub item: &'b [u8],
    pub run: Run,
}

/// Sender of a reliable stream over a [StreamStore] `S`, with up to `K` in-flight records per run (see the
/// [module docs](self)).
///
/// The producer [pushes](Self::push) events into the store, whether a host is there or not. The event loop asks
/// [ready](Self::ready) (or the [Scheduler](crate::sched::Scheduler) does), takes the [next event](Self::next_event)
/// of a run, sends it, and feeds sideband commands from the host to [on_sideband](Self::on_sideband).
/// [poll_query](Self::poll_query) asks the host where it is when acknowledgements stop coming.
pub struct Reliable<S, const K: usize = 16> {
    store: S,
    session: Option<u32>,
    /// Position of the next unit, the lost ones included
    next: u64,
    pending_lost: u64,
    pending_ext: Option<HeadExt>,
    window: Window<K>,
    /// Released from the store up to here
    released: u64,
    /// The store's `dropped_units` when last looked at
    store_dropped: u64,
    /// Position of the newest event stored and where the previous one ended (`pos - lost`)
    newest_stored: Option<(u64, u64)>,
    priority: Priority,
    counting: Counting,
}

impl<S: StreamStore, const K: usize> Reliable<S, K> {
    /// No session yet, no host, normal priority.
    pub const fn new(store: S) -> Self {
        Reliable {
            store,
            session: None,
            next: 0,
            pending_lost: 0,
            pending_ext: None,
            window: Window::new(),
            released: 0,
            store_dropped: 0,
            newest_stored: None,
            priority: Priority::Normal,
            counting: Counting::new(),
        }
    }

    /// Priority against other streams in the [Scheduler](crate::sched::Scheduler).
    pub const fn priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }

    /// Bytes in flight allowed before the host's first `Ack` ([DEFAULT_INITIAL_GRANT]).
    pub const fn initial_grant(mut self, bytes: u64) -> Self {
        self.window.set_initial_grant(bytes);
        self
    }

    /// How long to wait for an `Ack` with data in flight before sending a `Query` ([DEFAULT_QUERY_INTERVAL_MS]).
    pub const fn query_interval_ms(mut self, ms: u64) -> Self {
        self.window.set_query_interval_ms(ms);
        self
    }

    /// Count into these `cnt` instance counters as well.
    #[cfg(feature = "cnt")]
    pub fn counters(mut self, counters: &'static cnt::Counters<StreamCnt>) -> Self {
        self.counting.cnt = Some(counters);
        self
    }

    /// What happened to the data so far.
    pub fn stats(&self) -> &TxStats {
        &self.counting.stats
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    /// Current session, `None` before the first one.
    pub fn session(&self) -> Option<u32> {
        self.session
    }

    /// A host has the stream open.
    pub fn is_attached(&self) -> bool {
        self.window.is_attached()
    }

    /// Position of the next unit.
    pub fn next_pos(&self) -> u64 {
        self.next
    }

    /// A backfill run is going on.
    pub fn is_backfilling(&self) -> bool {
        self.window.is_backfilling()
    }

    /// Bytes sent and not acknowledged, both runs.
    pub fn in_flight(&self) -> u64 {
        self.window.in_flight()
    }

    /// Continue the session a persistent store holds (after a reboot): session and position from the store. Does
    /// nothing when the store holds no session (`next` is 0 and it is empty).
    pub fn continue_stored_session(&mut self) {
        let state = self.store.state();
        if state.next > 0 || state.oldest.is_some() {
            self.session = Some(state.session);
            self.next = state.next;
            self.pending_lost = 0;
            self.released = state.oldest.unwrap_or(state.next);
            self.store_dropped = state.dropped_units;
        }
    }

    /// A new session without a host (a logger starting by itself): the store is emptied, positions from 0; events
    /// are kept until a host resumes and acknowledges them.
    pub async fn start_session(&mut self, session: u32) -> Result<(), S::Error> {
        self.store.reset(session).await?;
        self.session = Some(session);
        self.next = 0;
        self.pending_lost = 0;
        self.released = 0;
        self.store_dropped = 0;
        self.newest_stored = None;
        self.window.restart();
        Ok(())
    }

    /// The host opened the stream (its function returned `Ok`): a new session, positions from 0.
    pub async fn open(&mut self, session: u32) -> Result<Opened, S::Error> {
        self.start_session(session).await?;
        self.window.attach(0, None);
        Ok(Opened {
            session,
            oldest: 0,
            live_from: 0,
            resume_from: None,
        })
    }

    /// The host resumes from `cursor`. Live events start at the newest event kept (so the host sees the latest value
    /// at once; `live_from` is where the units it says were lost before it start), the backlog from the cursor (or
    /// the oldest event kept) up to there is sent as the backfill run.
    /// A cursor of another session resumes the current one from its start, the host reports its old session as
    /// ended.
    pub async fn resume(&mut self, cursor: StreamCursor) -> Result<Opened, ResumeError<S::Error>> {
        let session = self.session.ok_or(ResumeError::NoSession)?;
        let same_session = cursor.session.0 == session;
        let from = if same_session {
            cursor.pos.0.min(self.next)
        } else {
            0
        };
        if same_session && from > self.released {
            self.store.release(from).await.map_err(ResumeError::Store)?;
            self.released = from;
        }
        let state = self.store.state();
        let live_from = match state.newest {
            // the newest event's own `lost` stays in the live run, before it
            Some(newest) if newest >= from => match self.newest_stored {
                Some((pos, after_previous)) if pos == newest => after_previous.max(from),
                _ => newest,
            },
            _ => self.next,
        };
        let backfill_from = state.oldest.map(|oldest| oldest.max(from));
        let resume_from = backfill_from.filter(|&b| b < live_from);
        self.window.attach(live_from, resume_from);
        Ok(Opened {
            session,
            oldest: state.oldest.unwrap_or(live_from),
            live_from,
            resume_from,
        })
    }

    /// The host closed the stream or the link went down: nothing is sent, events stay in the store (unless
    /// acknowledged) for a resume.
    pub fn detach(&mut self) {
        self.window.detach();
    }

    /// The producer dropped `units` before they reached the stream (its own ring overflowed): they go into the
    /// next event's `lost`.
    pub fn lost(&mut self, units: u64) {
        self.next += units;
        self.pending_lost += units;
        self.counting.add(StreamCnt::LostProducer, units);
    }

    /// Mark the next event: after a reboot, the clock epoch the timestamps from here on belong to.
    pub fn set_ext(&mut self, ext: HeadExt) {
        self.pending_ext = Some(ext);
    }

    /// Put an event of `units` units made at `t` into the store, host or not. Never waits for the link.
    ///
    /// No room (or no session yet): the units are counted as lost and go into the next event's `lost`. A store
    /// error is returned after the units were counted as lost the same way.
    pub async fn push(
        &mut self,
        item: &[u8],
        units: u64,
        t: Option<Second>,
    ) -> Result<Pushed, S::Error> {
        if self.session.is_none() {
            self.counting.add(StreamCnt::LostNoHost, units);
            return Ok(Pushed::Lost);
        }
        let head = StreamHead {
            pos: self.next,
            units,
            lost: (self.pending_lost > 0).then_some(self.pending_lost),
            t,
            ext: self.pending_ext.take(),
        };
        self.next += units;
        let result = self.store.push(&head, item).await;
        let dropped = self.store.state().dropped_units;
        self.counting.add(
            StreamCnt::LostStoreFull,
            dropped.saturating_sub(self.store_dropped),
        );
        self.store_dropped = dropped;
        match result {
            Ok(()) => {
                self.pending_lost = 0;
                self.newest_stored = Some((head.pos, head.after_previous()));
                Ok(Pushed::Stored)
            }
            Err(e) => {
                self.pending_lost += units;
                self.pending_ext = head.ext;
                self.counting.add(StreamCnt::LostStoreFull, units);
                match e {
                    PushError::Full | PushError::TooBig => Ok(Pushed::Lost),
                    PushError::Store(e) => Err(e),
                }
            }
        }
    }

    /// Units made while there is no session, counted as [push](Self::push) counts them (a batch not encoded).
    pub(crate) fn lost_no_session(&mut self, units: u64) {
        self.counting.add(StreamCnt::LostNoHost, units);
    }

    /// What this stream could send now, for the [Scheduler](crate::sched::Scheduler).
    pub fn ready(&self) -> StreamReady {
        let credit = self.window.has_credit();
        let state = self.store.state();
        let from = self.window.live_next();
        // the newest event is at or after `from`, or holds it (a resend from inside it); not `state.next`, which
        // goes past it when units were lost after it
        let live_ready = state.newest.is_some_and(|n| n >= from)
            || state.newest_end.is_some_and(|end| end > from);
        StreamReady {
            priority: self.priority,
            live: credit && live_ready,
            // also when the store has nothing there: next_event finds out the backlog is gone
            backfill: credit && self.window.to_send(Run::Backfill).is_some(),
        }
    }

    /// Read the next event of `run` into `buf` and mark it sent; `None` when the run has nothing to send or no
    /// credit is left. Send the returned event right away; the stream is not borrowed by it.
    ///
    /// `buf` must hold the biggest item. An event may go out while fewer bytes than its own are left of the grant
    /// (the host grants room for at least its biggest item).
    pub async fn next_event<'b>(
        &mut self,
        run: Run,
        buf: &'b mut [u8],
    ) -> Result<Option<Outgoing<'b>>, S::Error> {
        if !self.window.has_credit() {
            return Ok(None);
        }
        let Some((from, end)) = self.window.to_send(run) else {
            return Ok(None);
        };
        let event = self.store.read(from, buf).await?;
        // nothing before the run's end: the rest of the backlog is gone (dropped oldest)
        let Some(event) = event.filter(|event| event.head.pos < end) else {
            if run == Run::Backfill {
                let change = self.window.backfill_gone();
                self.count(change);
                // the run may have ended: the live run's acknowledgements free the store now
                self.release_acked().await?;
            }
            return Ok(None);
        };
        let mut head = event.head;
        // an event that holds `from` (a resend or a resume from inside it) goes whole with its own position, the
        // host drops the units it has
        let skipped = head.pos.saturating_sub(from);
        head.lost = (skipped > 0).then_some(skipped);
        let resend = self
            .window
            .sent(run, head.pos, head.end(), event.item.len() as u64);
        self.counting.add(
            if resend {
                StreamCnt::Resent
            } else {
                StreamCnt::Sent
            },
            head.units,
        );
        Ok(Some(Outgoing {
            head,
            item: event.item,
            run,
        }))
    }

    /// The host's `Ack` or `Resend` (other sideband commands are ignored). Acknowledged events are released
    /// from the store.
    pub async fn on_sideband(
        &mut self,
        sideband: &StreamSideband,
        now_ms: u64,
    ) -> Result<(), S::Error> {
        self.on_sideband_at(sideband, Some(now_ms)).await
    }

    /// [on_sideband](Self::on_sideband) where the time isn't at hand (generated request dispatch): the host counts
    /// as heard at the next [poll_query](Self::poll_query).
    pub async fn on_host_sideband(&mut self, sideband: &StreamSideband) -> Result<(), S::Error> {
        self.on_sideband_at(sideband, None).await
    }

    async fn on_sideband_at(
        &mut self,
        sideband: &StreamSideband,
        now_ms: Option<u64>,
    ) -> Result<(), S::Error> {
        if !self.window.is_attached() {
            return Ok(());
        }
        if matches!(sideband, StreamSideband::Resend { .. }) {
            self.counting.add(StreamCnt::ResendRequests, 1);
        }
        let change = self.window.on_sideband(sideband, now_ms);
        self.count(change);
        self.release_acked().await
    }

    fn count(&mut self, change: WindowChange) {
        if change.acked > 0 {
            self.counting.add(StreamCnt::Acked, change.acked);
        }
        if change.is_overrun {
            self.counting.add(StreamCnt::Overruns, 1);
        }
    }

    /// Free the store up to what is acknowledged: the backfill run's position while there is one, else the live
    /// run's.
    async fn release_acked(&mut self) -> Result<(), S::Error> {
        let release = self.window.acked();
        if release > self.released {
            self.store.release(release).await?;
            self.released = release;
        }
        Ok(())
    }

    /// A `Query` to send when events are in flight and the host was silent for the query interval (once per
    /// interval), or right away when the backfill run ended early because the store dropped the rest of the
    /// backlog (its `backfill` is `None` then, the host reports the rest as lost).
    pub fn poll_query(&mut self, now_ms: u64) -> Option<StreamSideband> {
        self.window.poll_query(now_ms)
    }

    /// State for a read on the stream.
    pub fn status(&self) -> StreamStatus {
        let state = self.store.state();
        StreamStatus {
            open: self.window.is_attached(),
            session: self.session.map(UVlq32),
            next: UVlq64(self.next),
            oldest: state.oldest.map(UVlq64),
            newest: state.newest.map(UVlq64),
            in_flight: Bytes::new(UVlq64(self.in_flight())),
            store: Some(StoreStatus {
                used: Bytes::new(UVlq64(state.used_bytes)),
                capacity: Bytes::new(UVlq64(state.capacity_bytes)),
                persistent: state.persistent,
                dropped_units: UVlq64(state.dropped_units),
            }),
        }
    }

    /// The cursor the host would need to have everything acknowledged so far.
    pub fn acked_cursor(&self) -> Option<StreamCursor> {
        Some(StreamCursor {
            session: UVlq32(self.session?),
            pos: UVlq64(self.window.acked()),
        })
    }
}

#[cfg(test)]
impl<S: StreamStore, const K: usize> Reliable<S, K> {
    pub(crate) fn debug_state(&self) -> std::string::String {
        std::format!(
            "window {:?} next {} released {} store {:?}",
            self.window,
            self.next,
            self.released,
            self.store.state()
        )
    }
}
