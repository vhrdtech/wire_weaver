//! Which client has which stream open and observes which property, and what a poll sends them.
//!
//! Every item has a [Watch] in its [Slot], so any number of streams and properties are watched at once; only the
//! clients are limited ([CLIENTS_MAX]). `ww_stream`'s tables are for a generated server, which knows its properties at
//! build time and plans one update of many. Here each changed property goes in an event of its own, and nothing is kept
//! but the revision that was sent.
//!
//! - Two clients that observe a property share its mode, the one asked for last.
//! - Changes between two updates are one update with the newest value. An update the link didn't take is sent again.
//! - Observed properties share a budget of bytes per second. Without budget left a property stays due and goes first
//!   in the next round.

use shrink_wrap::option_any_vec::OptionAnyVecBuilder;
use shrink_wrap::prelude::*;
use shrink_wrap::{BufWriter, Error, RefVecBuilder, UVlq32, UVlq64};
use wire_weaver::ConnectionId;
use ww_client_server::builder::{EventBuilder, EventKindBuilder};
use ww_client_server::observe::{
    Budget, ObserveEntry, ObserveMode, ObserveRefusal, ObserveRefused, ObserveRequest,
    ser_property_update_event,
};
use ww_client_server::stream::{
    StreamCursor, StreamHead, StreamOpened, StreamStatus, ser_stream_item_event,
};
use ww_client_server::util::ser_err_event;
use ww_client_server::ww_si::{Bytes, Micros};
use ww_client_server::{
    Error as Refused, ErrorKind, EventKindDiscriminants, PathKind, Request, RequestKind,
    ResourceIndex, StreamSideband, err_seq, resource_path,
};
use ww_device::Instant;

use crate::cell::Source;
use crate::registry::{Entry, Kind, Slot, Table};
use crate::stream::{Batch, StreamSource};

/// Clients that have streams open or observe at once, each on a connection of its own. The next one is refused with
/// `Overloaded`.
pub const CLIENTS_MAX: usize = 4;

/// Batches of one stream in one poll: a fast one leaves the rest for the next.
const BATCHES_MAX: u8 = 4;

/// Bytes around the items of a batch, at most: the event, its path and the head with position and losses.
const HEAD_LEN_MAX: usize = 40;

/// Bytes of a batch with one item, at most.
const BATCH_LEN_MIN: usize = HEAD_LEN_MAX + 16;

/// Bytes around the value of an update, at most.
const UPDATE_HEAD_LEN_MAX: usize = 20;

/// The shortest and the longest time between two updates of a property.
const PERIOD_MIN: Micros<u32> = Micros::new(1_000);
const PERIOD_MAX: Micros<u32> = Micros::new(3_600_000_000);

/// Bytes per second for updates: without a wish of the client, and at most.
const BUDGET_DEFAULT: u32 = 5_000;
const BUDGET_MAX: u32 = 20_000;
/// Bytes that may be saved up at least, for an update of a few properties at once.
const BURST_MIN: u32 = 64;

/// Credit is counted in millionths of a byte: bytes per second times microseconds.
const CREDIT_PER_BYTE: i64 = 1_000_000;

/// Who watches an item. Zeros for nobody, as a `static` table is zeros.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum Watch {
    Idle = 0,
    Observed(Observed),
    Streamed(Streamed),
}

/// An observed property.
#[derive(Clone, Copy)]
pub(crate) struct Observed {
    /// A bit for each client.
    clients: u8,
    /// The value goes out whether it changed or not: after a request, and when an update got lost.
    is_new: bool,
    /// The revision of the value sent last.
    revision: u16,
    sent_at: u32,
    mode: ObserveMode,
}

/// A stream that was opened. It stays without a client too, for one that comes back.
#[derive(Clone, Copy)]
pub(crate) struct Streamed {
    clients: u8,
    session: u32,
    sent_at: u32,
    /// Position of the next item, those lost included.
    next: u64,
}

/// Room for the [Watch] of an item. It has no bytes without the feature `live`, when nobody watches anything.
pub(crate) struct WatchPlace {
    #[cfg(feature = "live")]
    watch: critical_section::Mutex<core::cell::Cell<Watch>>,
}

#[cfg(feature = "live")]
impl WatchPlace {
    #[expect(
        clippy::declare_interior_mutable_const,
        reason = "each use is the place of another item"
    )]
    pub const IDLE: Self = WatchPlace {
        watch: critical_section::Mutex::new(core::cell::Cell::new(Watch::Idle)),
    };

    pub fn get(&self) -> Watch {
        critical_section::with(|cs| self.watch.borrow(cs).get())
    }

    pub fn set(&self, watch: Watch) {
        critical_section::with(|cs| self.watch.borrow(cs).set(watch));
    }
}

#[cfg(not(feature = "live"))]
impl WatchPlace {
    pub const IDLE: Self = WatchPlace {};

    pub fn get(&self) -> Watch {
        Watch::Idle
    }

    pub fn set(&self, _watch: Watch) {}
}

impl Watch {
    fn clients(&self) -> u8 {
        match self {
            Watch::Idle => 0,
            Watch::Observed(Observed { clients, .. })
            | Watch::Streamed(Streamed { clients, .. }) => *clients,
        }
    }

    /// Without the clients of the bits `gone`.
    fn without(mut self, gone: u8) -> Self {
        match &mut self {
            Watch::Idle => {}
            Watch::Observed(Observed { clients, .. })
            | Watch::Streamed(Streamed { clients, .. }) => *clients &= !gone,
        }
        match self {
            Watch::Observed(Observed { clients: 0, .. }) => Watch::Idle,
            other => other,
        }
    }
}

impl Observed {
    /// Whether an update is due at `now`. The property is asked for its `revision` only when that decides, as a source
    /// may read its whole value for it.
    fn is_due(&self, now: u32, revision: impl FnOnce() -> u16) -> bool {
        let waited = now.wrapping_sub(self.sent_at);
        let has_changed = || revision() != self.revision;
        self.is_new
            || match self.mode {
                ObserveMode::OnChange { min } => waited >= min.get().0 && has_changed(),
                ObserveMode::Periodic { every } => waited >= every.get().0,
                ObserveMode::OnChangeOrBeat { min, max } => {
                    waited >= max.get().0 || (waited >= min.get().0 && has_changed())
                }
                _ => false,
            }
    }

    /// The time that counts as that of an update sent at `now`: a period keeps to its grid unless it fell behind.
    fn sent(&self, now: u32) -> u32 {
        let ObserveMode::Periodic { every } = self.mode else {
            return now;
        };
        let every = every.get().0;
        let late = now.wrapping_sub(self.sent_at).wrapping_sub(every);
        match !self.is_new && late < every {
            true => self.sent_at.wrapping_add(every),
            false => now,
        }
    }
}

/// An event of [Watches::message].
pub(crate) struct Message {
    pub len: usize,
    what: What,
}

enum What {
    Batch(Batch),
    /// The value at this revision.
    Value(u16),
}

/// An event on its way to the link, which asks for its bytes once, never, or again.
#[derive(Default)]
pub(crate) struct Attempt {
    message: Option<Message>,
    /// It didn't fit what the link offered.
    has_failed: bool,
}

impl Attempt {
    /// Write the event of `item` into `free`, for the link to send.
    ///
    /// # Errors
    ///
    /// When it doesn't fit.
    pub fn write(
        &mut self,
        watches: &Watches,
        entries: &Table,
        item: usize,
        free: &mut [u8],
    ) -> Result<usize, Error> {
        let message = watches.message(entries, item, free);
        self.has_failed = message.is_err();
        let message = message?;
        let len = message.len;
        self.message = Some(message);
        Ok(len)
    }
}

/// One round over the items, see [Watches::start].
pub(crate) struct Turn {
    at: usize,
    /// Items to look at, that at `at` included.
    left: usize,
    /// Batches of the stream at `at` sent in this turn.
    batches: u8,
    /// An observed property found the budget used up.
    is_short: bool,
}

/// What a request to watch something is about.
pub(crate) enum Ask<'r> {
    Open {
        item: usize,
        resume: Option<StreamCursor>,
    },
    Sideband {
        item: usize,
        sideband: StreamSideband,
    },
    Status {
        item: usize,
    },
    /// `None`: the request doesn't decode.
    Observe(Option<ObserveRequest<'r>>),
}

impl<'r> Ask<'r> {
    /// `None` for a request about something else, wrong ones included: the flat API answers them.
    pub fn of(request: &Request<'r>, entries: &Table) -> Option<Self> {
        if cfg!(not(feature = "live")) {
            return None;
        }
        let PathKind::Absolute { path } = &request.path_kind else {
            return None;
        };
        let mut path = path.iter();
        let Some(first) = path.next() else {
            return match &request.kind {
                RequestKind::Observe { cfg } => Some(Ask::Observe(cfg.read().ok())),
                _ => None,
            };
        };
        let item = usize::try_from(first.ok()?.get().0).ok()?;
        if path.next().is_some() || !matches!(kind(entries, item), Some(Kind::Stream { .. })) {
            return None;
        }
        match &request.kind {
            RequestKind::StreamOpen { resume, .. } => Some(Ask::Open {
                item,
                resume: *resume,
            }),
            RequestKind::StreamSideband { sideband } => Some(Ask::Sideband {
                item,
                sideband: *sideband,
            }),
            RequestKind::Read => Some(Ask::Status { item }),
            _ => None,
        }
    }
}

fn kind(entries: &Table, item: usize) -> Option<Kind> {
    entries.get(item)?.entry().map(|entry| entry.kind)
}

/// The clients, the time and the budget of what is watched; the rest is in the items' slots.
pub(crate) struct Watches {
    /// The connection of each client; its place is its bit.
    clients: [Option<ConnectionId>; CLIENTS_MAX],
    /// Microseconds of the last poll. All times here wrap after 71 minutes, which delays an update by its `min` at
    /// most.
    now: u32,
    /// Sessions begun.
    sessions: u32,
    /// Where the next round starts.
    first: usize,
    /// Bytes per second.
    budget: u32,
    credit: i64,
}

type Answer<T> = Result<T, (u32, ErrorKind<'static>)>;

impl Watches {
    pub const fn new() -> Self {
        Watches {
            clients: [None; CLIENTS_MAX],
            now: 0,
            sessions: 0,
            first: 0,
            budget: BUDGET_DEFAULT,
            credit: 0,
        }
    }

    /// Whether a client has something open: only then a poll without a call or a request before it does anything.
    pub fn is_any(&self, entries: &Table) -> bool {
        cfg!(feature = "live") && entries.iter().any(|slot| slot.watch().clients() != 0)
    }

    /// Answer `ask`, which came on `connection`; nothing for the seq 0. `can_observe`: the properties can be observed.
    pub fn answer<'a>(
        &mut self,
        entries: &Table,
        ask: Ask<'_>,
        connection: ConnectionId,
        can_observe: bool,
        (seq, reply): (u32, &'a mut [u8]),
    ) -> Result<&'a [u8], Error> {
        use EventKindDiscriminants::{Value, Written};
        let refused = match ask {
            Ask::Open { item, resume } => match self.open(entries, item, resume, connection) {
                Ok(opened) => {
                    let es = err_seq::stream::OPENED;
                    return event(reply, seq, es, Value, |wr| opened.ser_head(wr));
                }
                Err(refused) => refused,
            },
            Ask::Sideband { item, sideband } => match sideband {
                StreamSideband::Close | StreamSideband::Ack { .. } => {
                    if matches!(sideband, StreamSideband::Close) {
                        self.close(entries, item, connection);
                    }
                    let es = err_seq::stream::SIDEBAND;
                    return event(reply, seq, es, Written, |_| Ok(()));
                }
                _ => (
                    err_seq::stream::KIND_NOT_TAKEN,
                    ErrorKind::OperationNotSupported,
                ),
            },
            Ask::Status { item } => {
                let status = status(entries, item);
                let es = err_seq::stream::STATUS;
                return event(reply, seq, es, Value, |wr| {
                    wr.align_byte();
                    status.ser_shrink_wrap(wr)
                });
            }
            Ask::Observe(None) => (err_seq::OBSERVE_MALFORMED, ErrorKind::ArgsDesFailed),
            Ask::Observe(Some(request)) => {
                match self.wish(entries, request, connection, can_observe) {
                    Ok(wish) => return self.grant(entries, &wish, seq, reply),
                    Err(refused) => refused,
                }
            }
        };
        if seq == 0 {
            return Ok(&[]);
        }
        let (es, kind) = refused;
        ser_err_event(reply, seq, Refused::new(es, kind))
    }

    /// Open a stream for a client, or resume it from its cursor.
    fn open(
        &mut self,
        entries: &Table,
        item: usize,
        resume: Option<StreamCursor>,
        connection: ConnectionId,
    ) -> Answer<StreamOpened<'static>> {
        let (Some(slot), Some(Kind::Stream { source, interval })) =
            (entries.get(item), kind(entries, item))
        else {
            return Err((err_seq::LEVEL_BAD_PATH, ErrorKind::BadPath));
        };
        let before = match slot.watch() {
            Watch::Streamed(watch) => Some(watch),
            _ => None,
        };
        let mut watch = match (before, resume) {
            (Some(watch), Some(_)) => watch,
            // the clients of a stream share its session
            (Some(watch), None) if watch.clients != 0 => watch,
            (None, Some(_)) => {
                return Err((err_seq::stream::RESUME, ErrorKind::StreamNoSession));
            }
            (_, None) => {
                source.clear();
                self.sessions = self.sessions.wrapping_add(1);
                Streamed {
                    clients: 0,
                    // with the time in it, a cursor from before a restart hardly meets a session of its number
                    session: self.now.wrapping_add(self.sessions),
                    sent_at: self.now,
                    next: 0,
                }
            }
        };
        watch.clients |= self
            .client(entries, connection)
            .ok_or((err_seq::stream::OPEN, ErrorKind::Overloaded))?;
        slot.set_watch(Watch::Streamed(watch));
        let opened = StreamOpened {
            session: UVlq32(watch.session),
            oldest: UVlq64(watch.next),
            live_from: UVlq64(watch.next),
            ..StreamOpened::closed()
        };
        Ok(opened.with_max_age(Some(Micros::new(UNib32(interval.get())))))
    }

    fn close(&mut self, entries: &Table, item: usize, connection: ConnectionId) {
        if let (Some(slot), Some(client)) = (entries.get(item), self.known(connection)) {
            slot.set_watch(slot.watch().without(client));
        }
    }

    /// Check what a client wants to observe. Nothing changes yet.
    fn wish<'r>(
        &mut self,
        entries: &Table,
        request: ObserveRequest<'r>,
        connection: ConnectionId,
        can_observe: bool,
    ) -> Answer<Wish<'r>> {
        let mut is_ascending = true;
        let mut last = None;
        for entry in request.entries.iter() {
            let Ok(entry) = entry else {
                return Err((err_seq::OBSERVE_MALFORMED, ErrorKind::ArgsDesFailed));
            };
            let index = Some(entry.index.get().0);
            is_ascending &= last < index;
            last = index;
        }
        // more than there are items: each entry is compared with those before it, which has to end soon
        if request.entries.len() > entries.len() {
            return Err((err_seq::OBSERVE_REFUSED, ErrorKind::Overloaded));
        }
        let client = self
            .client(entries, connection)
            .ok_or((err_seq::OBSERVE_REFUSED, ErrorKind::Overloaded))?;
        let budget = request.budget.map_or(self.budget, |budget| {
            budget.get().0.clamp(BURST_MIN, BUDGET_MAX)
        });
        Ok(Wish {
            request,
            is_ascending,
            client,
            can_observe,
            budget,
            now: self.now,
        })
    }

    /// Answer `wish` with what is observed after it, then do it: an answer that doesn't fit changes nothing.
    fn grant<'a>(
        &mut self,
        entries: &Table,
        wish: &Wish<'_>,
        seq: u32,
        reply: &'a mut [u8],
    ) -> Result<&'a [u8], Error> {
        let write = |wr: &mut BufWriter<'_>| wish.write_granted(entries, wr);
        let Ok(len) = write_event(reply, seq, EventKindDiscriminants::Value, write) else {
            let error = Refused::new(err_seq::OBSERVE_SER, ErrorKind::ResponseSerFailed);
            return ser_err_event(reply, seq, error);
        };
        for (_, slot, after) in wish.watches(entries) {
            slot.set_watch(after);
        }
        self.budget = wish.budget;
        Ok(reply.get(..len).unwrap_or_default())
    }

    /// The bit of the client on `connection`.
    fn known(&self, connection: ConnectionId) -> Option<u8> {
        let place = self.clients.iter().position(|c| *c == Some(connection))?;
        Some(1 << place)
    }

    /// The bit of the client on `connection`, a new one if it has none. `None` when all are in use.
    fn client(&mut self, entries: &Table, connection: ConnectionId) -> Option<u8> {
        if let Some(client) = self.known(connection) {
            return Some(client);
        }
        let used = entries
            .iter()
            .fold(0, |used, slot| used | slot.watch().clients());
        let place = (0..CLIENTS_MAX).find(|place| used & (1 << place) == 0)?;
        *self.clients.get_mut(place)? = Some(connection);
        Some(1 << place)
    }

    /// Begin the round of a poll at `now`. What clients that aren't there anymore had open is closed first.
    pub fn start(
        &mut self,
        entries: &Table,
        now: Instant,
        is_here: impl Fn(ConnectionId) -> bool,
    ) -> Turn {
        let mut gone = 0;
        for (place, client) in self.clients.iter_mut().enumerate() {
            if client.is_some_and(|connection| !is_here(connection)) {
                *client = None;
                gone |= 1 << place;
            }
        }
        if gone != 0 {
            for slot in entries {
                slot.set_watch(slot.watch().without(gone));
            }
        }
        let [a, b, c, d, ..] = now.as_micros().to_le_bytes();
        let now = u32::from_le_bytes([a, b, c, d]);
        let earned = u64::from(now.wrapping_sub(self.now)) * u64::from(self.budget);
        let burst = i64::from((self.budget / 10).max(BURST_MIN)) * CREDIT_PER_BYTE;
        self.credit = self.credit.saturating_add_unsigned(earned).min(burst);
        self.now = now;
        Turn {
            at: self.first,
            left: entries.len(),
            batches: 0,
            is_short: false,
        }
    }

    /// The next item with something to send, `None` at the end of the turn.
    pub fn next(&mut self, entries: &Table, turn: &mut Turn) -> Option<usize> {
        // all that sends live values is behind this and `Ask::of`: the linker leaves it out
        if cfg!(not(feature = "live")) {
            return None;
        }
        while turn.left > 0 {
            if self.is_due(entries, turn) {
                return Some(turn.at);
            }
            self.pass(entries, turn);
        }
        None
    }

    /// Go on to the item after the one of this turn.
    fn pass(&mut self, entries: &Table, turn: &mut Turn) {
        turn.left = turn.left.saturating_sub(1);
        turn.batches = 0;
        turn.at += 1;
        if turn.at >= entries.len() {
            turn.at = 0;
        }
    }

    fn is_due(&mut self, entries: &Table, turn: &mut Turn) -> bool {
        let Some(slot) = entries.get(turn.at) else {
            return false;
        };
        match (slot.watch(), kind(entries, turn.at)) {
            (Watch::Observed(watch), Some(Kind::Property { source, .. })) => {
                let is_due = watch.is_due(self.now, || source.revision());
                if is_due && self.credit <= 0 {
                    if !turn.is_short {
                        turn.is_short = true;
                        self.first = turn.at;
                    }
                    return false;
                }
                is_due
            }
            (Watch::Streamed(mut watch), Some(Kind::Stream { source, .. }))
                if watch.clients == 0 =>
            {
                // one that comes back is told these by the position it goes on from
                watch.next += u64::from(source.clear());
                slot.set_watch(Watch::Streamed(watch));
                false
            }
            (Watch::Streamed(watch), Some(Kind::Stream { source, interval })) => {
                let batch = source.waiting(usize::MAX);
                let has_waited = self.now.wrapping_sub(watch.sent_at) >= interval.get();
                let is_time = match turn.batches {
                    0 => has_waited || batch.is_pressing,
                    batches => batches < BATCHES_MAX,
                };
                batch.items > 0 && is_time
            }
            // nobody ever opened it
            (Watch::Idle, Some(Kind::Stream { source, .. })) => {
                source.clear();
                false
            }
            _ => false,
        }
    }

    /// Bytes the next event of `item` may take: a batch fits less too, this is one of a single item.
    pub fn len_max(&self, entries: &Table, item: usize) -> usize {
        match kind(entries, item) {
            Some(Kind::Property { source, .. }) => {
                source.shape().len_max().saturating_add(UPDATE_HEAD_LEN_MAX)
            }
            _ => BATCH_LEN_MIN,
        }
    }

    /// Write the next event of `item` into `scratch`: the value of a property, or as many items of a stream as fit.
    fn message(&self, entries: &Table, item: usize, scratch: &mut [u8]) -> Result<Message, Error> {
        let Ok(id) = u32::try_from(item) else {
            return Err(Error::LenTooLong);
        };
        let watch = entries.get(item).map(Slot::watch);
        match (watch, kind(entries, item)) {
            (Some(Watch::Streamed(watch)), Some(Kind::Stream { source, .. })) => {
                batch_event(id, &watch, source, scratch)
            }
            (_, Some(Kind::Property { source, .. })) => update_event(id, source, scratch),
            _ => Err(Error::OptionAnyVecWrongSlot),
        }
    }

    /// The link had the event of the item of this turn; `is_sent`: it took it.
    pub fn done(&mut self, entries: &Table, attempt: Attempt, is_sent: bool, turn: &mut Turn) {
        match attempt.message {
            Some(message) if is_sent => self.sent(entries, message, turn),
            _ if attempt.has_failed => self.skip(entries, turn),
            _ => self.stop(turn),
        }
    }

    /// The link takes no more: the item of this turn stays due and is the first of the next.
    pub fn stop(&mut self, turn: &mut Turn) {
        self.first = turn.at;
        turn.left = 0;
    }

    fn sent(&mut self, entries: &Table, message: Message, turn: &mut Turn) {
        let Message { len, what } = message;
        let Some(slot) = entries.get(turn.at) else {
            return;
        };
        match (slot.watch(), what) {
            (Watch::Streamed(mut watch), What::Batch(batch)) => {
                if let Some(Kind::Stream { source, .. }) = kind(entries, turn.at) {
                    source.remove(batch);
                }
                watch.next += u64::from(batch.lost) + batch.items as u64;
                watch.sent_at = self.now;
                slot.set_watch(Watch::Streamed(watch));
                turn.batches += 1;
            }
            (Watch::Observed(watch), What::Value(revision)) => {
                slot.set_watch(Watch::Observed(Observed {
                    is_new: false,
                    revision,
                    sent_at: watch.sent(self.now),
                    ..watch
                }));
                self.spend(len);
                self.pass(entries, turn);
            }
            _ => self.pass(entries, turn),
        }
    }

    /// An update that counted as sent got lost, whichever it was: each observed property is due again.
    pub fn send_again(&mut self, entries: &Table) {
        for slot in entries {
            if let Watch::Observed(watch) = slot.watch() {
                let is_new = true;
                slot.set_watch(Watch::Observed(Observed { is_new, ..watch }));
            }
        }
    }

    /// The event of the item of this turn never fits: leave it out, a property until it changes again.
    fn skip(&mut self, entries: &Table, turn: &mut Turn) {
        if let (Some(slot), Some(Kind::Property { source, .. })) =
            (entries.get(turn.at), kind(entries, turn.at))
            && let Watch::Observed(watch) = slot.watch()
        {
            slot.set_watch(Watch::Observed(Observed {
                is_new: false,
                revision: source.revision(),
                sent_at: self.now,
                ..watch
            }));
        }
        self.pass(entries, turn);
    }

    fn spend(&mut self, len: usize) {
        let len = i64::try_from(len).unwrap_or(i64::MAX);
        let cost = len.saturating_mul(CREDIT_PER_BYTE);
        self.credit = self.credit.saturating_sub(cost);
    }
}

/// The state a read of a stream answers with.
fn status(entries: &Table, item: usize) -> StreamStatus {
    let watch = match entries.get(item).map(Slot::watch) {
        Some(Watch::Streamed(watch)) => Some(watch),
        _ => None,
    };
    StreamStatus {
        open: watch.is_some_and(|watch| watch.clients != 0),
        session: watch.map(|watch| UVlq32(watch.session)),
        next: UVlq64(watch.map_or(0, |watch| watch.next)),
        oldest: None,
        newest: None,
        in_flight: Bytes::new(UVlq64(0)),
        store: None,
    }
}

fn batch_event(
    id: u32,
    watch: &Streamed,
    source: &dyn StreamSource,
    scratch: &mut [u8],
) -> Result<Message, Error> {
    let batch = source.waiting(scratch.len().saturating_sub(HEAD_LEN_MAX));
    if batch.items == 0 {
        return Err(Error::OutOfBoundsWriteRawSlice);
    }
    let lost = u64::from(batch.lost);
    let head = StreamHead {
        units: batch.items as u64,
        lost: (lost > 0).then_some(lost),
        ..StreamHead::at(watch.next + lost)
    };
    let event = ser_stream_item_event(scratch, &resource_path([id]), &head, |free| {
        let mut wr = BufWriter::new(free);
        source.write(batch.items, &mut wr)?;
        Ok(wr.finish()?.len())
    })?;
    Ok(Message {
        len: event.len(),
        what: What::Batch(batch),
    })
}

fn update_event(id: u32, source: &dyn Source, scratch: &mut [u8]) -> Result<Message, Error> {
    // before the value: a change in between is sent by the next update
    let revision = source.revision();
    let event = ser_property_update_event(scratch, &[], None, None, None, |free| {
        let mut wr = BufWriter::new(free);
        let mut update = OptionAnyVecBuilder::new(&mut wr, [id])?;
        // no value here needs a length around it: a text brings its own
        update.start_slot(id)?;
        read(source, &mut wr)?;
        update.finish(&mut wr)?;
        Ok(wr.finish()?.len())
    })?;
    Ok(Message {
        len: event.len(),
        what: What::Value(revision),
    })
}

/// The value of `source`. A source that refuses has none to send, as one whose value doesn't fit.
fn read(source: &dyn Source, wr: &mut BufWriter<'_>) -> Result<(), Error> {
    match source.read(wr) {
        Ok(()) => Ok(()),
        Err(_) => Err(Error::OutOfBoundsWriteRawSlice),
    }
}

/// The event `kind` under `seq` with what `write` writes, or `ResponseSerFailed` at `es` when it doesn't fit; nothing
/// for the seq 0.
fn event(
    reply: &mut [u8],
    seq: u32,
    es: u32,
    kind: EventKindDiscriminants,
    write: impl FnOnce(&mut BufWriter<'_>) -> Result<(), Error>,
) -> Result<&[u8], Error> {
    match write_event(reply, seq, kind, write) {
        Ok(len) => Ok(reply.get(..len).unwrap_or_default()),
        Err(_) => ser_err_event(reply, seq, Refused::new(es, ErrorKind::ResponseSerFailed)),
    }
}

/// Write the event `kind` under `seq` with what `write` writes: its length, 0 for the seq 0.
fn write_event(
    reply: &mut [u8],
    seq: u32,
    kind: EventKindDiscriminants,
    write: impl FnOnce(&mut BufWriter<'_>) -> Result<(), Error>,
) -> Result<usize, Error> {
    if seq == 0 {
        return Ok(0);
    }
    let mut wr = BufWriter::new(reply);
    let event = EventBuilder::new(seq, &mut wr)?;
    let event_kind = EventKindBuilder::new(&mut wr)?;
    write(&mut wr)?;
    event_kind.finish_with_kind(kind, &mut wr);
    event.finish(true, &mut wr);
    wr.finish_and_take().map(<[u8]>::len)
}

/// A checked request to observe.
struct Wish<'r> {
    request: ObserveRequest<'r>,
    /// Each entry has a larger index than the one before it, so none is listed twice.
    is_ascending: bool,
    /// The bit of the client.
    client: u8,
    /// The properties can be observed.
    can_observe: bool,
    /// Bytes per second.
    budget: u32,
    now: u32,
}

impl Wish<'_> {
    /// Every item with its id and its watch once this is done.
    ///
    /// To decode an entry takes about 1000 instructions, so a request in the order of the items, what clients send, is
    /// read once beside them. One in another order is searched for each item.
    fn watches<'s>(&'s self, entries: &'s Table) -> impl Iterator<Item = (u32, &'s Slot, Watch)> {
        let mut ahead = self.request.entries.iter().flatten().peekable();
        (0..).zip(entries).map(move |(id, slot)| {
            let is_asked = |entry: &ObserveEntry| entry.index.get().0 == id;
            // a second entry of an item is refused
            let entry = match self.is_ascending {
                true => ahead.next_if(is_asked),
                false => self.request.entries.iter().flatten().find(is_asked),
            };
            (id, slot, self.after(slot, entry))
        })
    }

    /// The watch of `slot` once its `entry` of the request is done.
    fn after(&self, slot: &Slot, entry: Option<ObserveEntry>) -> Watch {
        let before = match slot.watch() {
            watch @ Watch::Observed(_) if !self.request.patch => watch.without(self.client),
            watch => watch,
        };
        let Some(entry) = entry else {
            return before;
        };
        if self.refusal(Some(slot), &entry).is_some() {
            return before;
        }
        match granted_mode(entry.mode) {
            Some(mode) => Watch::Observed(Observed {
                clients: before.clients() | self.client,
                is_new: true,
                // the first update sets it
                revision: 0,
                sent_at: self.now,
                mode,
            }),
            None => before.without(self.client),
        }
    }

    /// Why `entry`, the first about `slot`, isn't observed, `None` when it is.
    fn refusal(&self, slot: Option<&Slot>, entry: &ObserveEntry) -> Option<ObserveRefusal> {
        let Some(slot) = slot else {
            return Some(ObserveRefusal::NoSuchIndex);
        };
        let is_property = matches!(
            slot.entry(),
            Some(Entry {
                kind: Kind::Property { .. },
                ..
            })
        );
        if !is_property || !self.can_observe {
            return Some(ObserveRefusal::NotObservable);
        }
        if matches!(
            entry.mode,
            ObserveMode::Samples { .. } | ObserveMode::Unknown(_)
        ) {
            return Some(ObserveRefusal::ModeNotSupported);
        }
        None
    }

    /// Whether the entry at the place `at` of the request is about an item that one before it is about.
    fn is_repeated(&self, at: usize, entry: &ObserveEntry) -> bool {
        let mut earlier = self.request.entries.iter().flatten().take(at);
        !self.is_ascending && earlier.any(|earlier| earlier.index == entry.index)
    }

    /// Write the `ObserveGranted`: every property observed after this, in order, and the entries refused.
    fn write_granted(&self, entries: &Table, wr: &mut BufWriter<'_>) -> Result<(), Error> {
        wr.align_byte();
        let mut granted = RefVecBuilder::<ObserveEntry>::new(wr)?;
        for (id, _, after) in self.watches(entries) {
            if let Watch::Observed(watch) = after {
                let entry = ObserveEntry {
                    index: ResourceIndex::new(UNib32(id)),
                    mode: watch.mode,
                };
                granted.push(wr, &entry)?;
            }
        }
        granted.finish(wr)?;
        let mut refused = RefVecBuilder::<ObserveRefused>::new(wr)?;
        for (at, entry) in self.request.entries.iter().flatten().enumerate() {
            let index = entry.index;
            let slot = usize::try_from(index.get().0).ok();
            let refusal = self.refusal(slot.and_then(|slot| entries.get(slot)), &entry);
            let repeated = || self.is_repeated(at, &entry);
            if let Some(reason) =
                refusal.or_else(|| repeated().then_some(ObserveRefusal::Duplicate))
            {
                refused.push(wr, &ObserveRefused { index, reason })?;
            }
        }
        refused.finish(wr)?;
        wr.write(&Budget::new(UNib32(self.budget)))
    }
}

/// `mode` with its times within the limits, `None` for `Off`.
fn granted_mode(mode: ObserveMode) -> Option<ObserveMode> {
    let within = |time: Micros<UNib32>| {
        Micros::new(UNib32(
            time.get().0.clamp(PERIOD_MIN.get(), PERIOD_MAX.get()),
        ))
    };
    match mode {
        ObserveMode::OnChange { min } => Some(ObserveMode::OnChange { min: within(min) }),
        ObserveMode::Periodic { every } => Some(ObserveMode::Periodic {
            every: within(every),
        }),
        ObserveMode::OnChangeOrBeat { min, max } => Some(ObserveMode::OnChangeOrBeat {
            min: within(min),
            max: within(max),
        }),
        _ => None,
    }
}
