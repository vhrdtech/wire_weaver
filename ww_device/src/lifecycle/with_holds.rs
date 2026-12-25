//! What a server with holds asks: its own requests that wait, with the table beside them.

use core::cell::Cell;
use core::future::poll_fn;

use embassy_futures::select::select;
use wire_weaver::ConnectionId;
use wire_weaver::lifecycle::{Event, Gate, Instant, Levels};
use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use ww_client_server::Request;
use ww_client_server::hold::{HoldEnd, HoldOp};

use super::{By, HoldTable};
use crate::link::earliest;
use crate::timed::{ForgetIf, Next, OwnWrite, TimedRequests, Unanswered, sealed};
/// A server's requests at a shared time or by priority `Q`, with the device's holds beside them, see
/// `with_lifecycle`.
///
/// Dropped, its holds go to any other server of the device: one has to be left that runs their actions.
pub struct WithHolds<Q> {
    timed: Q,
    holds: &'static dyn HoldTable,
    /// This server's number
    link: u32,
    /// The ends of holds whose requests were dropped here
    seen: u32,
    /// What happens to the whole device
    device: Option<Event>,
}

impl<Q: TimedRequests> WithHolds<Q> {
    /// `holds` in front of `timed`, [NoTimed](crate::timed::NoTimed) without any.
    pub fn new(holds: &'static dyn HoldTable, timed: Q) -> Self {
        WithHolds {
            timed,
            holds,
            link: holds.join(),
            seen: holds.ends(),
            device: None,
        }
    }

    /// The server's number in the table of holds.
    pub(crate) fn link(&self) -> u32 {
        self.link
    }
}

impl<Q> Drop for WithHolds<Q> {
    fn drop(&mut self) {
        self.holds.leave(self.link);
    }
}

impl<Q> sealed::Sealed for WithHolds<Q> {}

impl<Q: TimedRequests> TimedRequests for WithHolds<Q> {
    const QUEUES: bool = Q::QUEUES;
    const TURNS: bool = Q::TURNS;
    const HOLDS: bool = true;

    fn arrived<'s>(
        &mut self,
        request: &[u8],
        connection: ConnectionId,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        self.timed.arrived(request, connection, scratch)
    }

    fn due(&self) -> bool {
        self.timed.due()
    }

    fn next<'q, 's>(&'q mut self, scratch: &'s mut [u8]) -> Option<Next<'q, 's>> {
        self.timed.next(scratch)
    }

    fn rearm(&mut self, now: Instant) {
        self.timed.rearm(now);
    }

    fn wake(&self) -> Option<Instant> {
        let holds = earliest(self.holds.wake(By::Link(self.link)), self.device_wake());
        earliest(self.timed.wake(), holds)
    }

    fn forget(&mut self, connection: ConnectionId) {
        self.timed.forget(connection);
    }

    fn clear(&mut self) {
        self.timed.clear();
    }

    fn forget_if(&mut self, gone: &dyn Fn(&[u8]) -> bool) -> Option<Unanswered> {
        self.timed.forget_if(gone)
    }

    fn keep(&mut self, request: &[u8], connection: ConnectionId) -> bool {
        self.timed.keep(request, connection)
    }

    /// A hold is looked at when it arrives, for a sign of life must not wait. Only its end comes after the requests its
    /// program sent before.
    fn turn_before(&mut self, kind: u8, message: &[u8]) -> bool {
        match hold_op_in(kind, message) {
            Some(HoldOp::End {
                how: HoldEnd::Closed | HoldEnd::Leave,
                ..
            }) => self.timed.waits(),
            Some(_) => false,
            None => self.timed.turn_before(kind, message),
        }
    }

    fn next_turn(&mut self) -> Option<(ConnectionId, &[u8])> {
        self.timed.next_turn()
    }

    fn waits(&self) -> bool {
        self.timed.waits()
    }

    fn hold_arrived<'s>(
        &mut self,
        request: &[u8],
        connection: ConnectionId,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &'s mut [u8],
    ) -> Option<&'s [u8]> {
        self.holds
            .arrived(request, self.link, connection, now, levels, scratch)
    }

    fn expire(&mut self, now: Instant, received: bool) {
        self.holds.expire(self.link, now, received);
    }

    fn sign(
        &mut self,
        kind: u8,
        message: &[u8],
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &mut [u8],
    ) {
        if let Some(HoldOp::Feed { .. } | HoldOp::End { .. }) = hold_op_in(kind, message) {
            let nobody = ConnectionId::LOCAL;
            _ = self
                .holds
                .arrived(message, self.link, nobody, now, levels, scratch);
        }
    }

    fn changes(&self) -> u32 {
        self.holds.changes()
    }

    fn or_changed(&self, seen: u32, other: impl Future<Output = ()>) -> impl Future<Output = ()> {
        let holds = self.holds;
        async move {
            select(other, poll_fn(|cx| holds.poll_changed(seen, cx))).await;
        }
    }

    fn next_dropped<'s>(
        &mut self,
        bus: &mut ForgetIf<'_>,
        scratch: &'s mut [u8],
    ) -> Option<(Unanswered, &'s [u8])> {
        let ends = self.holds.ends();
        if ends == self.seen {
            return None;
        }
        let (holds, seen) = (self.holds, self.seen);
        let ended = Cell::new(None);
        let gone = |request: &[u8]| {
            let place = holds.ended_since(request, seen);
            ended.set(place.or(ended.get()));
            place.is_some()
        };
        let dropped = self.timed.forget_if(&gone).or_else(|| bus(&gone));
        let (Some(dropped), Some(place)) = (dropped, ended.get()) else {
            self.seen = ends;
            return None;
        };
        let answer = holds.ser_dropped(place, dropped.seq, scratch);
        Some((dropped, answer))
    }

    fn begin(&mut self, event: Event, now: Instant, levels: Option<&mut dyn Levels>) {
        if let Some(levels) = levels {
            self.device = Some(event);
            self.holds.begin(event, now, levels.levels());
        }
    }

    fn device_wake(&self) -> Option<Instant> {
        self.holds.wake(By::Device(self.device?))
    }

    fn own_write(
        &mut self,
        now: Instant,
        levels: Option<&mut dyn Levels>,
        scratch: &mut [u8],
    ) -> Option<OwnWrite> {
        let Some(levels) = levels else {
            self.device = None;
            return None;
        };
        let of_link = By::Link(self.link);
        if let Some(write) = self.holds.act(of_link, now, &mut *levels, &mut *scratch) {
            return Some(write);
        }
        let device = By::Device(self.device?);
        let write = self.holds.act(device, now, levels, scratch);
        if write.is_none() && self.holds.wake(device).is_none() {
            self.device = None;
        }
        write
    }

    fn written(&mut self, write: OwnWrite, request: &[u8], reply: &[u8]) {
        self.holds.written(write, request, reply);
    }

    fn gate(&self) -> Option<&'static Gate> {
        Some(self.holds.gate())
    }

    fn holds_on(&self, connection: ConnectionId) -> bool {
        self.holds.holds_on(self.link, connection)
    }
}

/// What a received message asks for, when it is a request for a hold.
fn hold_op_in(kind: u8, message: &[u8]) -> Option<HoldOp<'_>> {
    if kind != ww_link::Kind::Data0 as u8 {
        return None;
    }
    Request::from_ww_bytes(message).ok()?.kind.hold()
}
