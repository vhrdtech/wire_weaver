//! The loop's side of the boards it calls: a link and a request table per board, over one transmitter.

use core::future::poll_fn;
use core::task::{Context, Poll};

use embassy_futures::select::select;
use ww_client_core::{Span, Time, Transmit, earliest};
use ww_client_server::ww_si::Millis;
use ww_link::hello::Mismatch;
use ww_link::{CONTROL_PRIORITY, Kind, Role, sender_of};

use super::answer::cut;
use super::call::SEQ_ROOM;
use super::error::Failure;
use super::pool::{LinkState, Pool, slots};
use super::session::{Event, Session, write_seq};
use super::slot::{Ended, Loaned, Seen};
use super::{DisconnectCause, LinkConfig};
use crate::Priority;
use crate::fmt::{debug, warn};
use crate::peers::{PeerCalls, Sealed, Served, Turn};
use crate::server::Clock;
use crate::time::Instant;
use crate::transport::MessageTx;

/// How long an answer waits for its task, which is slow or was leaked.
const ANSWER_KEPT: Millis<u32> = Millis::new(10_000);

/// Which call waits for an answer.
#[derive(Copy, Clone, Debug)]
struct Waiter {
    slot: u8,
    turn: u32,
}

/// The loop's side of one [Peer](super::Peer): give it to [Client::new](super::Client::new) or
/// [Server::with_peers](crate::Server::with_peers).
///
/// It connects when the medium is up, and again after the link was lost. Dropping it ends every call.
pub struct PeerLink<'p, K, const SLOTS: usize> {
    pool: &'p dyn Pool,
    key: K,
    session: Session<Waiter, SLOTS>,
    call_timeout: Millis<u32>,
    in_flight_max: usize,
    retry_after: Millis<u32>,
    /// When to connect again; `None` while there is a link, and while the medium is down.
    retry_at: Option<u64>,
    /// Taken from the link to know whether there is something to send.
    pending: Option<Transmit>,
    /// The next hello is the first one of a session.
    is_new: bool,
}

impl<'p, K, const SLOTS: usize> PeerLink<'p, K, SLOTS> {
    pub(super) fn new(
        pool: &'p dyn Pool,
        key: K,
        config: LinkConfig,
        in_flight_max: usize,
    ) -> Self {
        let had_loop = pool.shared().set_loop(true);
        assert!(!had_loop, "a peer has one loop");
        Self {
            pool,
            key,
            call_timeout: config.call_timeout(),
            // what the medium takes is known once it is up
            session: Session::new(config, 0),
            in_flight_max,
            retry_after: Millis::new(500),
            retry_at: None,
            pending: None,
            is_new: false,
        }
    }

    /// How many requests are sent and wait for their answer at a time; more calls wait in their slots. A board of a
    /// bus has to have room for as many.
    #[must_use]
    pub fn with_in_flight_max(mut self, requests: usize) -> Self {
        self.in_flight_max = requests;
        self
    }

    /// How long after a link was lost, or wasn't answered, to connect again: 500 ms unless changed.
    #[must_use]
    pub fn with_retry_after(mut self, pause: Millis<u32>) -> Self {
        self.retry_after = pause;
        self
    }

    /// Answers so far that nobody waited for: late ones, and events nobody asked for.
    pub fn unwaited(&self) -> u32 {
        self.session.unwaited()
    }

    fn start(&mut self, now: u64) {
        self.retry_at = None;
        self.is_new = true;
        self.session.start(now);
    }

    /// The link ended: every call that waits is told, and a later one is refused.
    fn ended(&mut self, now: u64, failure: Failure) {
        debug!("the link to a peer ended: {:?}", failure);
        let (cause, state) = match failure {
            Failure::Disconnected(cause) => (cause, Failure::NotConnected),
            Failure::Incompatible { .. } | Failure::Generation(Mismatch { .. }) => {
                (DisconnectCause::Client, failure)
            }
            _ => (DisconnectCause::Client, Failure::NotConnected),
        };
        // first, so that a task that wakes finds no link
        self.pool.shared().set_link(LinkState::Down(state));
        self.end_calls(cause, now.after(Span::from_millis(ANSWER_KEPT)));
        self.retry_at = Some(now.after(Span::from_millis(self.retry_after)));
    }

    fn end_calls(&self, cause: DisconnectCause, keep_until: u64) {
        let wakers = &self.pool.shared().wakers;
        for slot in slots(self.pool) {
            slot.end(wakers, Ended::Disconnected(cause), keep_until);
        }
    }

    /// Reads a message of the board; `true` when it was for this side of the link.
    #[inline(never)]
    fn receive(&mut self, now: u64, kind: u8, message: &[u8]) -> bool {
        let sender = sender_of(kind, message);
        // a `Nop` says who is there, to both sides
        if sender != Some(Role::Device) && kind != Kind::Nop as u8 {
            return false;
        }
        let was_up = self.session.is_up();
        match self.session.handle(now, kind, message) {
            Ok(Event::Answer(waiter)) => self.answer(now, waiter, message),
            Ok(Event::Nothing) => {
                if !was_up && let Some(device) = self.session.device() {
                    self.pool.shared().set_link(LinkState::Up {
                        device,
                        call_timeout: self.call_timeout,
                    });
                }
                // the board can have said that it runs a request later
                for (deadline, waiter) in self.session.deadlines() {
                    if let Some(slot) = self.pool.slot(waiter.slot.into()) {
                        slot.extend(waiter.turn, deadline);
                    }
                }
            }
            Err(failure) => self.ended(now, failure),
        }
        sender.is_some()
    }

    /// Puts an answer into the slot of its call.
    fn answer(&self, now: u64, waiter: Waiter, event: &[u8]) {
        let wakers = &self.pool.shared().wakers;
        let Some(mut loaned) = self
            .pool
            .slot(waiter.slot.into())
            .and_then(|slot| slot.lend_for_answer(wakers, waiter.turn))
        else {
            debug!("dropped the answer to a call that was given up");
            return;
        };
        let bytes = loaned.bytes_mut();
        let (ended, len) = if let Some(to) = bytes.get_mut(..event.len()) {
            to.copy_from_slice(event);
            (Ended::Answered, event.len())
        } else if let Some(len) = cut(event, bytes) {
            (Ended::Cut, len)
        } else {
            warn!(
                "dropped an answer of {} bytes, longer than its slot",
                event.len()
            );
            (Ended::TooLong, 0)
        };
        loaned.end(ended, len, now.after(Span::from_millis(ANSWER_KEPT)));
    }

    /// Does what is due. `true`: there is something to send.
    #[inline(never)]
    fn advance(&mut self, now: u64) -> bool {
        if let Err(failure) = self.session.handle_timeout(now) {
            self.ended(now, failure);
        }
        let wakers = &self.pool.shared().wakers;
        while let Some(waiter) = self.session.expire(now) {
            if let Some(slot) = self.pool.slot(waiter.slot.into()) {
                slot.time_out(wakers, waiter.turn);
            }
        }
        for slot in slots(self.pool) {
            slot.expire(wakers, now);
        }
        self.abandon(now);
        if self.retry_at.is_some_and(|at| at.is_due(now)) {
            self.start(now);
        }
        self.pending = self.pending.take().or_else(|| self.session.poll_transmit());
        self.pending.is_some() || self.ready().is_some()
    }

    /// Whether the call of a sent request was given up.
    fn is_gone(&self, waiter: &Waiter) -> bool {
        self.pool
            .slot(waiter.slot.into())
            .is_none_or(|slot| slot.look() != Seen::Waiting(waiter.turn))
    }

    /// Holds back the numbers of calls that were given up.
    fn abandon(&mut self, now: u64) {
        let pool = self.pool;
        self.session.abandon(now, |waiter| {
            pool.slot(waiter.slot.into())
                .is_none_or(|slot| slot.look() != Seen::Waiting(waiter.turn))
        });
    }

    /// The slot and the turn of the oldest request that can go out.
    fn ready(&self) -> Option<(usize, u32)> {
        if !self.session.is_up() || self.session.in_flight() >= self.in_flight_max.min(SLOTS) {
            return None;
        }
        let ready = slots(self.pool).enumerate().filter_map(|(at, slot)| {
            let Seen::Ready(turn) = slot.look() else {
                return None;
            };
            Some((at, turn))
        });
        // turns wrap: the older one is less than half of them behind
        ready.reduce(|a, b| {
            if b.1.wrapping_sub(a.1) > u32::MAX / 2 {
                b
            } else {
                a
            }
        })
    }

    /// Whether a task did something since [Self::advance].
    fn has_changed(&self) -> bool {
        self.ready().is_some() || self.session.deadlines().any(|(_, w)| self.is_gone(w))
    }

    fn poll_timeout(&self) -> Option<u64> {
        let mut due = earliest(self.session.poll_timeout(), self.retry_at);
        for slot in slots(self.pool) {
            due = earliest(due, slot.poll_timeout());
        }
        due
    }

    /// What to write next, until `None`.
    fn next(&mut self, now: u64) -> Option<Next<'p>> {
        if let Some(step) = self.pending.take().or_else(|| self.session.poll_transmit()) {
            return Some(Next::Link(step));
        }
        while let Some((at, turn)) = self.ready() {
            let wakers = &self.pool.shared().wakers;
            // given up since `ready` looked
            let Some(mut request) = self.pool.slot(at).and_then(|slot| slot.lend(wakers, turn))
            else {
                continue;
            };
            if self.number(now, at, &mut request).is_some() {
                return Some(Next::Request(request));
            }
            request.end(
                Ended::NoNumber,
                0,
                now.after(Span::from_millis(ANSWER_KEPT)),
            );
        }
        None
    }

    /// Writes the number of `request` in front of it, and has its call wait for the answer.
    fn number(&mut self, now: u64, slot: usize, request: &mut Loaned<'_>) -> Option<()> {
        let max = self.session.device()?.message_len_max;
        let seq = self.session.number(now)?;
        // its first byte is a placeholder for the number, which ends there
        let end = SEQ_ROOM + 1;
        let start = write_seq(request.bytes_mut().get_mut(..end)?, seq)?;
        request.range.start = start;
        if u32::try_from(request.range.len()).is_ok_and(|len| len > max) {
            return None;
        }
        let waiter = Waiter {
            slot: u8::try_from(slot).ok()?,
            turn: request.turn(),
        };
        let timeout = request.deadline.since(now);
        self.session.sent(now, seq, timeout, waiter).ok()
    }

    /// Writes one message.
    async fn write<Tx: MessageTx>(
        &mut self,
        next: Next<'_>,
        clock: &impl Clock,
        tx: &mut Tx,
        scratch: &mut [u8],
    ) -> Result<(), Tx::Error> {
        // one place writes every message: the transmitter's code is there once for each
        let (kind, priority, message) = match &next {
            Next::Request(request) => (
                Kind::Data0 as u8,
                Priority::NORMAL,
                request.bytes().get(request.range.clone()).unwrap_or(&[]),
            ),
            Next::Link(Transmit::Flush) => return tx.flush().await,
            Next::Link(Transmit::Hello(hello)) => {
                if core::mem::take(&mut self.is_new) {
                    tx.new_session();
                }
                return tx.write_hello(hello).await;
            }
            Next::Link(step) => match self.session.link_message(*step, scratch) {
                Some((kind, message)) => (kind, CONTROL_PRIORITY, message),
                None => return Ok(()),
            },
        };
        let written = tx.write_message(kind, priority, message).await;
        if let Next::Request(request) = next {
            self.written(clock.now().as_micros(), request, written.is_ok());
        }
        written
    }

    /// A request went out, or the medium failed.
    fn written(&mut self, now: u64, request: Loaned<'_>, is_ok: bool) {
        if !is_ok {
            let ended = Ended::Disconnected(DisconnectCause::Line);
            request.end(ended, 0, now.after(Span::from_millis(ANSWER_KEPT)));
            return;
        }
        if !request.sent() {
            self.abandon(now);
        }
        self.session.flush(now);
    }
}

impl<K, const SLOTS: usize> Drop for PeerLink<'_, K, SLOTS> {
    fn drop(&mut self) {
        let shared = self.pool.shared();
        shared.set_link(LinkState::Down(Failure::NotConnected));
        // no loop will forget a call that was leaked: the next one does at once
        self.end_calls(DisconnectCause::Client, 0);
        shared.set_loop(false);
    }
}

/// What a link writes next.
enum Next<'p> {
    Link(Transmit),
    Request(Loaned<'p>),
}

/// Every board one loop calls: what [Server::with_peers](crate::Server::with_peers) makes of its array.
///
/// `S` is what the transmitter keeps for each of them ([MessageTx::PeerState]).
pub struct Peers<'p, K, S, const SLOTS: usize, const PEERS: usize> {
    links: [PeerLink<'p, K, SLOTS>; PEERS],
    states: [S; PEERS],
    is_transport_up: bool,
}

impl<'p, K, S: Copy + Default, const SLOTS: usize, const PEERS: usize>
    Peers<'p, K, S, SLOTS, PEERS>
{
    /// The boards of `links`, for [Server::init_with_peers](crate::Server::init_with_peers).
    pub fn new(links: [PeerLink<'p, K, SLOTS>; PEERS]) -> Self {
        Self {
            links,
            states: [S::default(); PEERS],
            is_transport_up: false,
        }
    }

    /// Answers so far that nobody waited for, of each board.
    pub fn unwaited(&self) -> [u32; PEERS] {
        core::array::from_fn(|at| self.links.get(at).map_or(0, PeerLink::unwaited))
    }

    /// Ready when a task made a call or gave one up; wakes `cx` for the next one.
    pub(super) fn poll_changed(&self, cx: &Context<'_>) -> Poll<()> {
        let mut has_changed = false;
        for link in &self.links {
            link.pool.shared().wakers.driver.set(cx);
            has_changed |= link.has_changed();
        }
        if has_changed {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    /// Whether messages to one board can be told from those to another: only then the transmitter switches.
    const SWITCHES: bool = size_of::<K>() != 0;
}

impl<K, S, const SLOTS: usize, const PEERS: usize> Sealed for Peers<'_, K, S, SLOTS, PEERS> {}

impl<K: Copy + PartialEq, S: Copy + Default, const SLOTS: usize, const PEERS: usize> PeerCalls<K, S>
    for Peers<'_, K, S, SLOTS, PEERS>
{
    const CALLS: bool = true;

    fn transport_up(&mut self, now: Instant, message_len_max: usize) {
        // it can be up again before anyone saw it down
        self.transport_down(now);
        self.is_transport_up = true;
        for link in &mut self.links {
            link.session.set_message_len_max(message_len_max);
            link.start(now.as_micros());
        }
    }

    fn transport_down(&mut self, now: Instant) {
        if !core::mem::take(&mut self.is_transport_up) {
            return;
        }
        for link in &mut self.links {
            let failure = link.session.lost(DisconnectCause::Line);
            link.ended(now.as_micros(), failure);
            // it connects once the medium is back
            link.retry_at = None;
            link.pending = None;
        }
    }

    fn receive(&mut self, now: Instant, from: K, kind: u8, message: &[u8]) -> bool {
        self.links
            .iter_mut()
            .find(|link| link.key == from)
            .is_some_and(|link| link.receive(now.as_micros(), kind, message))
    }

    fn poll_timeout(&self) -> Option<Instant> {
        let due = self.links.iter().filter_map(PeerLink::poll_timeout).min();
        due.map(Instant::from_micros)
    }

    async fn or_changed(&self, other: impl Future<Output = ()>) {
        select(other, poll_fn(|cx| self.poll_changed(cx))).await;
    }

    async fn finish(turn: &mut impl Turn) {
        turn.drain().await;
        turn.urgent().await;
        turn.calls().await;
    }

    fn advance(&mut self, now: Instant) -> bool {
        let mut has_work = false;
        for link in &mut self.links {
            has_work |= link.advance(now.as_micros());
        }
        has_work
    }

    async fn transmit<Tx: MessageTx<Key = K, PeerState = S>>(
        &mut self,
        clock: &impl Clock,
        tx: &mut Tx,
        scratch: &mut [u8],
        mut served: Served<'_, K, S>,
    ) -> Result<(), Tx::Error> {
        for (link, state) in self.links.iter_mut().zip(&mut self.states) {
            let mut next = link.next(clock.now().as_micros());
            if next.is_none() {
                continue;
            }
            let of_session = served.state(link.key);
            if Self::SWITCHES {
                // what this returns belongs to nobody: whoever sent before took its state back
                tx.switch_to(link.key, of_session.as_deref().copied().unwrap_or(*state));
            }
            let mut written = Ok(());
            while let Some(message) = next {
                written = link.write(message, clock, tx, scratch).await;
                if written.is_err() {
                    break;
                }
                next = link.next(clock.now().as_micros());
            }
            if Self::SWITCHES {
                *state = tx.switch_to(link.key, S::default());
                if let Some(of_session) = of_session {
                    *of_session = *state;
                }
            }
            written?;
        }
        Ok(())
    }
}
