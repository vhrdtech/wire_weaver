//! The bus link on CAN as a medium: [CanSink] and [CanSource] over a CAN driver's two halves ([CanTx], [CanRx]),
//! with [FramedTx](crate::FramedTx) and [FramedRx](crate::FramedRx) on top, see `ww_link::can` for the identifier.
//!
//! A node has a node id; hosts are told apart by theirs, a session each ([Server::with_sessions](crate::Server)).
//! Frames go to the host of the session being answered, events to each host in turn. The source keeps the frames
//! to this node and to every node, drops repeats and tells the framer of a gap in a sender's counts, which drops
//! that sender's split message; [CanSource::stats] says what it dropped.
//!
//! A [blocking::Server] takes the same two, over a [BlockingCanTx] and without a receive half:
//! its frames are pushed in with [on_can_frame](crate::blocking::Server::on_can_frame).
//!
//! Both take the bus's form: `ww_link::CanFraming` (classic CAN, the default) or `ww_link::CanFdFraming` (CAN FD,
//! frames up to 64 bytes with several messages each).

use core::future::Future;
use core::task::{Context, Waker};
use core::time::Duration;

use ww_framer::can::CanHeadBits;
use ww_framer::traits::MessageKind;
#[cfg(feature = "chorus")]
use ww_framer::traits::{Head, HeadLen};
#[cfg(feature = "chorus")]
use ww_link::Kind;
use ww_link::can::{
    ALL, AnonymousId, CanNodeId, CanReceiver, CanSender, CanStats, CanTransmitter, FIRST_GROUP,
    SourceId,
};
use ww_link::{CanForm, CanFraming, OutOfBand};

#[cfg(feature = "chorus")]
use shrink_wrap::BufReader;
use wire_weaver::{ConnectionId, NodeId, Peer, WireWeaverApiBackend};
pub use ww_link::can::redundant::CanQueueState;
pub use ww_link::can::{CanFilter, CanFilters};

use crate::Priority;
use crate::blocking;
use crate::chorus::{BusMedium, BusRequests};
#[cfg(feature = "chorus")]
use crate::chorus::{DiscoveryRx, DiscoveryTx, TimeTx};
#[cfg(feature = "chorus")]
use crate::fmt::warn;
use crate::link::{LinkEvent, SessionKey};
use crate::time::Instant;
use crate::timed::TimedRequests;
use crate::transport::{
    Addressed, Destination, FrameMeta, PacketSink, PacketSource, ReceivedFrame,
};

pub mod age;
pub mod hold;
#[cfg(feature = "redundant")]
pub mod redundant;
#[cfg(feature = "schedule")]
pub mod schedule;
#[cfg(feature = "urgent")]
mod urgent;
#[cfg(feature = "tx-waits")]
pub mod waits;
#[cfg(any(feature = "redundant", feature = "urgent"))]
pub use embassy_sync::blocking_mutex::raw as mutex;
#[cfg(feature = "urgent")]
pub use urgent::{Urgent, UrgentError, UrgentQueue};

/// The transmit half of a CAN driver.
pub trait CanTx {
    type Error;

    /// Whether the bus has a schedule, whose slots go out at level 6 ([hold]). A [CanSink] then sends the messages of its
    /// server at level 4 at most ([hold::ORDINARY_MAX]), apart from the time sync, so a slot may pass each of them.
    /// Urgent events go out at level 5 at most ([hold::URGENT_MAX]), so a block holds them too. False by default, and
    /// the levels are as they were asked for.
    const IS_SCHEDULED: bool = false;

    /// Queue a frame with the 29-bit identifier `id`, a CAN FD one when `data` is longer than 8 bytes or the
    /// bus is CAN FD (its length is then one of the DLC lengths). Frames go on the bus in the order they are queued, never by
    /// identifier: a split message's count wraps from 63 to 0 and would overtake the frames before it (bxCAN
    /// `TXFP = 1`, M_CAN's TX FIFO mode).
    ///
    /// Waits while the controller's queue is full, but never without a limit: a controller repeats a frame no node
    /// acknowledges for ever, and a server that waits for it serves none of its links. After the limit, drop the
    /// frames in the queue and return an error.
    ///
    /// With a `mark` the controller notes when the frame started on the wire (M_CAN: a TX event with this message
    /// marker), for [take_tx_stamp](Self::take_tx_stamp). Sending never waits for it. A driver that can't
    /// ([stamps_tx](Self::stamps_tx)) gets none.
    fn send(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
    ) -> impl Future<Output = Result<(), Self::Error>>;

    /// Whether the driver drops a published value that waited too long ([age::MaxAge]). It then has a
    /// [send_frame](Self::send_frame) of its own. False by default: a [CanSink] then doesn't look for values.
    const DROPS_OLD: bool = false;

    /// [Self::send], and `is_value` tells a published value in a frame of its own from every other frame. A driver that
    /// [drops old ones](Self::DROPS_OLD) returns `Ok` for one it dropped: a newer value follows. A later
    /// [send](Self::send) is no value.
    fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> impl Future<Output = Result<(), Self::Error>> {
        let _ = is_value;
        self.send(id, data, mark)
    }

    /// The next published value of [send_frame](Self::send_frame) is `age` old already, so it is dropped that much
    /// earlier. Without it, the age of a value starts with that call. Frames in between that are no value leave it for
    /// the value, so set it to zero when that one isn't sent after all. Call it on [CanSink::driver_mut]. Only for a
    /// driver that [drops old values](Self::DROPS_OLD).
    fn set_age(&mut self, age: Duration) {
        let _ = age;
    }

    /// Whether the driver can tell when a marked frame started on the wire. False by default: the node is then never
    /// the time leader of its bus (CBUS-5).
    fn stamps_tx(&self) -> bool {
        false
    }

    /// The next marked frame that went out since the last call. The driver reads the controller's stamp in its
    /// interrupt, before the counter wraps ([instant_of]).
    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        None
    }
}

/// What a [CanTx] driver does more to be one of several redundant buses (`redundant::RedundantCan`, TR-49): it queues a
/// frame without waiting, tells about its queue, and takes back frames that wait. Frames leave in the order they were
/// queued, whatever their priority.
///
/// **When the controller leaves the bus, the driver drops all frames that wait at once**, in its bus-off interrupt and
/// not at the next call, and never sends them after the recovery. Another bus delivered them long ago by then, so a
/// receiver would take one for a new frame and run a request twice.
pub trait CanQueue: CanTx {
    /// Queues a frame as [CanTx::send] does, but never waits: false when the queue has no room or the controller is
    /// off the bus, and the frame is then not queued.
    fn try_send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<bool, Self::Error>;

    /// Called after [try_send](Self::try_send) said false, in a critical section of its own. When the driver has work to do
    /// before it can tell whether there is room, it does a piece of it here and says true: then try again at once, as no
    /// change follows that would wake the task. That keeps interrupts masked for a short time only. A type that wraps a
    /// driver has to pass this on. False by default.
    fn tries_again(&mut self) -> bool {
        false
    }

    /// The queue right now, all fields read together (in one critical section).
    fn state(&mut self) -> CanQueueState;

    /// Cancels every frame that waits, without waiting for it. A frame on the wire ends its attempt and is not
    /// repeated when that fails (M_CAN: `TXBCR` for all buffers with a request).
    fn cancel_waiting(&mut self);

    /// Cancels the oldest frames that wait, as [cancel_waiting](Self::cancel_waiting) does, but keeps the `newest` ones,
    /// which still go out in their order. With no more than `newest` frames it does nothing. No later frame may overtake
    /// those that stay: a FIFO has no room while a cancelled frame leaves a hole in it. One that was cancelled on the wire
    /// still counts as [waiting](CanQueueState::waiting) until its attempt ended.
    ///
    /// False when the driver can't do this and cancelled nothing, which is the default. The caller then cancels all
    /// frames, as before this call existed. When a bus is stuck and the only other one has just left, that loses the
    /// frames that neither had sent. A type that wraps a driver has to pass this on.
    fn cancel_all_but(&mut self, newest: usize) -> bool {
        let _ = newest;
        false
    }

    /// Wakes `waker` once with the next change of [state](Self::state): a frame that went out or was cancelled, the
    /// controller off the bus or back. It replaces the waker given before; one task at a time waits here, and
    /// [CanRx::receive] of the same controller must not take its place.
    fn wake_on_change(&mut self, waker: &Waker);

    /// The frame [try_send](Self::try_send) gets from now on is a published value, or another frame. Only for a driver
    /// that [drops old values](CanTx::DROPS_OLD), as is [drop_if_old](Self::drop_if_old): see
    /// [Hold::next_is_value](hold::Hold::next_is_value).
    fn next_is_value(&mut self, is_value: bool) {
        let _ = is_value;
    }

    /// Whether the value that wasn't queued yet is too old: it is counted as dropped, and not tried again. See
    /// [Hold::drop_if_old](hold::Hold::drop_if_old).
    fn drop_if_old(&mut self) -> bool {
        false
    }

    /// Whether the frames that [wait](CanQueueState::waiting) were all dropped: values for their age, or frames picked by
    /// [CanHold::drop_held](hold::CanHold::drop_held). See [Hold::has_only_dropped](hold::Hold::has_only_dropped).
    fn has_only_dropped(&mut self) -> bool {
        false
    }

    /// Whether the driver keeps a [stop](hold::CanStop) until it was acknowledged. It then has the two calls below. False
    /// by default.
    const KEEPS_STOP: bool = false;

    /// The last stop this bus delivered, see [Hold::delivered_stop](hold::Hold::delivered_stop).
    fn delivered_stop(&mut self) -> Option<hold::StopCount> {
        None
    }

    /// Another bus delivered the stops up to `delivered`: those that wait here are given up after `window`. Whether one
    /// still waits. See [Hold::limit_stops](hold::Hold::limit_stops).
    fn limit_stops(
        &mut self,
        delivered: Option<hold::StopCount>,
        now: Instant,
        window: Duration,
    ) -> bool {
        let _ = (delivered, now, window);
        false
    }
}

/// The transmit half of a CAN driver for a [blocking::Server]: [CanTx] without `async`.
pub trait BlockingCanTx {
    type Error;

    /// See [CanTx::IS_SCHEDULED].
    const IS_SCHEDULED: bool = false;

    /// Queue a frame, as [CanTx::send] does: in order, blocking while the controller's queue is full, but never
    /// without a limit.
    fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Self::Error>;

    /// See [CanTx::DROPS_OLD].
    const DROPS_OLD: bool = false;

    /// See [CanTx::send_frame].
    fn send_frame(
        &mut self,
        id: u32,
        data: &[u8],
        mark: Option<u8>,
        is_value: bool,
    ) -> Result<(), Self::Error> {
        let _ = is_value;
        self.send(id, data, mark)
    }

    /// See [CanTx::set_age].
    fn set_age(&mut self, age: Duration) {
        let _ = age;
    }

    /// See [CanTx::stamps_tx].
    fn stamps_tx(&self) -> bool {
        false
    }

    /// See [CanTx::take_tx_stamp].
    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        None
    }
}

/// When a marked frame started on the wire, see [CanTx::send].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct TxStamp {
    pub mark: u8,
    /// The start of the frame that was acknowledged, on the clock of the server ([Clock](crate::Clock)).
    pub started: Instant,
}

/// The time of a controller's 16-bit timestamp `stamp`, when its counter shows `counter` at `now`. The counter runs
/// free at 1 MHz (STM32 FDCAN: TIM3, `TSCC.TSS = 10`), so call it within 65 ms of the frame, with `now` and `counter`
/// read together.
pub fn instant_of(now: Instant, counter: u16, stamp: u16) -> Instant {
    let ago = u64::from(counter.wrapping_sub(stamp));
    Instant::from_micros(now.as_micros().saturating_sub(ago))
}

/// A frame [CanRx::receive] read.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanRxFrame {
    /// 11 or 29 bits.
    pub id: u32,
    /// A 29-bit identifier.
    pub extended: bool,
    pub len: usize,
    /// When the frame started on the wire, by the controller's own timestamp ([instant_of]) on the clock of the server
    /// ([Clock](crate::Clock)): a node follows the time of its bus with it (CBUS-5). `None` from a driver without
    /// timestamps, never a time read by software.
    pub stamp: Option<Instant>,
}

impl CanRxFrame {
    /// Its priority on the bus link; normal for a frame with an 11-bit identifier.
    pub fn priority(&self) -> Priority {
        match self.extended {
            true => Priority::saturating(Priority::HIGHEST.level() - (self.id >> 26 & 0b111) as u8),
            false => Priority::NORMAL,
        }
    }
}

/// The receive half of a CAN driver.
pub trait CanRx {
    type Error;

    /// Read the next frame into `buf` (at least 8 bytes, 64 on CAN FD). Must be cancel-safe.
    fn receive(&mut self, buf: &mut [u8]) -> impl Future<Output = Result<CanRxFrame, Self::Error>>;

    /// The priority of the frame that [receive](Self::receive) gives next, at once ([CanRxFrame::priority]); `None` without one.
    /// A driver whose queue hands stops and slots out before others implements it: with several buses, one of these may
    /// otherwise hide an older frame of its bus, which then comes too late and is lost.
    ///
    /// By default it says `None`, and then only one frame of the bus is looked at.
    fn next_priority(&mut self) -> Option<Priority> {
        None
    }

    /// Whether [receive](Self::receive) has a frame at once; `None` from a driver that doesn't tell, as by default.
    /// With several buses most looks find nothing, so a driver whose `receive` does more than look implements it.
    ///
    /// Without `upkeep` it is only a short look at the queue: no waker is registered. With the context of the task it
    /// first does all that a poll of `receive` does besides taking a frame: it registers the waker, and brings the
    /// controller back after a bus-off. The frame stays in the queue in both cases.
    ///
    /// A driver that says `Some` has to do that work, and a wrapper passes the whole call on. A wrapper without this
    /// method still works, only slower.
    fn has_frame(&mut self, upkeep: Option<&mut Context<'_>>) -> Option<bool> {
        let _ = upkeep;
        None
    }

    /// How many times the controller lost frames to a full receive FIFO since the last call (M_CAN `RF0L`, bxCAN
    /// `FOVR`), at least one frame each; clears the flag.
    fn take_rx_overflows(&mut self) -> u32;
}

/// A host's node id is its session ([crate::LinkTable]).
impl SessionKey for CanNodeId {
    fn peer(&self) -> Peer {
        Peer::Node(NodeId(u16::from(self.get())))
    }
}

/// The source of a frame is its session: a host's node id, or the anonymous source of a node without one.
impl SessionKey for SourceId {
    fn peer(&self) -> Peer {
        Peer::Node(NodeId(u16::from(self.get())))
    }
}

/// [PacketSink] on CAN: each frame gets the identifier of its head bits, priority, the host it goes to and the
/// next count of its priority. `F` is the bus's form, classic CAN or CAN FD.
///
/// `U` holds events that go out before what the server sends (`with_urgent`, feature `urgent`), none by default.
pub struct CanSink<D, F = CanFraming, U = NoUrgent> {
    driver: D,
    transmitter: CanTransmitter<F>,
    /// The host frames go to, every node before the first session.
    to: u8,
    /// Of the next frame, see [MessageTx::mark](crate::MessageTx::mark)
    mark: Option<u8>,
    urgent: U,
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::NoUrgent {}
}
use sealed::Sealed;

/// The events of a [CanSink] that go out before what the server sends. Implemented by [NoUrgent] and `Urgent`,
/// sealed.
pub trait UrgentEvents: Sealed {
    /// The sessions it keeps the hosts of, 0 when it has no events at all: the code for them is then left out.
    const HOSTS: usize;

    /// Waits until an event waits. Cancel-safe.
    fn wait(&self) -> impl Future<Output = ()>;

    /// Makes the next event the [current](Self::current) one. `passing` is the priority of the frame it would go
    /// before, `None` between two messages; false when there is no event, or it may not pass that one.
    fn take(&mut self, passing: Option<Priority>) -> bool;

    /// [Self::take] on a bus with a schedule: the event's level is [hold::URGENT_MAX] at most, also where it is
    /// compared with `passing`.
    fn take_below_slots(&mut self, passing: Option<Priority>) -> bool;

    /// The host in `slot`, when the current event is for it.
    fn destination(&self, slot: usize) -> Option<u8>;

    /// The current event's frame: its head, priority and bytes.
    fn current(&self) -> (CanHeadBits, Priority, &[u8]);

    /// The session in `slot` is up on this connection with this host, or down.
    fn set_session(&mut self, slot: usize, host: Option<(ConnectionId, SourceId)>);
}

/// No events that go out before others: a [CanSink]'s default.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoUrgent;

impl UrgentEvents for NoUrgent {
    const HOSTS: usize = 0;

    fn wait(&self) -> impl Future<Output = ()> {
        core::future::pending()
    }

    #[inline(always)]
    fn take(&mut self, _passing: Option<Priority>) -> bool {
        false
    }

    #[inline(always)]
    fn take_below_slots(&mut self, _passing: Option<Priority>) -> bool {
        false
    }

    #[inline(always)]
    fn destination(&self, _slot: usize) -> Option<u8> {
        None
    }

    #[inline(always)]
    fn current(&self) -> (CanHeadBits, Priority, &[u8]) {
        (CanHeadBits::default(), Priority::URGENT, &[])
    }

    #[inline(always)]
    fn set_session(&mut self, _slot: usize, _host: Option<(ConnectionId, SourceId)>) {}
}

impl<D, F: CanForm> CanSink<D, F> {
    /// Frames of node `own` through `driver`.
    pub const fn new(driver: D, own: CanNodeId) -> Self {
        CanSink {
            driver,
            transmitter: CanTransmitter::new(own),
            to: ALL,
            mark: None,
            urgent: NoUrgent,
        }
    }

    /// Frames of a node without a node id, from the pseudo-id `pseudo`, until [CanSink::set_source] gives it one.
    pub const fn anonymous(driver: D, pseudo: AnonymousId) -> Self {
        CanSink {
            driver,
            transmitter: CanTransmitter::anonymous(pseudo),
            to: ALL,
            mark: None,
            urgent: NoUrgent,
        }
    }
}

impl<D, F: CanForm, U: UrgentEvents> CanSink<D, F, U> {
    /// The address frames go out from.
    pub fn source(&self) -> SourceId {
        self.transmitter.source()
    }

    /// Frames go out from `source` from now on: the node id plug-and-play gave the node, or a pseudo-id after it lost
    /// its id in a conflict.
    pub fn set_source(&mut self, source: SourceId) {
        self.transmitter.set_source(source);
    }

    pub fn driver_mut(&mut self) -> &mut D {
        &mut self.driver
    }

    /// What goes beside a packet without head bits: a Full one of channel 0 on classic CAN, the bits of its first
    /// byte on CAN FD.
    fn packet_meta() -> FrameMeta<OutOfBand<F>> {
        let head = CanHeadBits {
            kind: MessageKind::Full,
            channel: 0,
        };
        FrameMeta {
            out_of_band: F::out_of_band(head),
            priority: Priority::NORMAL,
        }
    }

    /// `priority` on a bus with a schedule: the level of a server's message is limited, that of the time sync isn't. The
    /// sync is the one message with a mark, and a frame holds messages of one level only.
    fn below_slots(&self, priority: Priority) -> Priority {
        match self.mark {
            Some(_) => priority,
            None => priority.min(hold::ORDINARY_MAX),
        }
    }

    /// Makes the next urgent event the current one, see [UrgentEvents::take]. `is_scheduled` is a constant of the
    /// driver, so only one of the two calls is built.
    #[inline(always)]
    fn take_urgent(&mut self, is_scheduled: bool, passing: Option<Priority>) -> bool {
        if is_scheduled {
            self.urgent.take_below_slots(passing)
        } else {
            self.urgent.take(passing)
        }
    }

    /// Whether the next frame, `frame` with `meta`, holds a published value and nothing else: a whole message of the bus
    /// API to every node. Called only for a driver that [drops old values](CanTx::DROPS_OLD).
    #[cfg(feature = "chorus")]
    fn is_value(&self, frame: &[u8], meta: &FrameMeta<OutOfBand<F>>) -> bool {
        if self.to != ALL || self.mark.is_some() {
            return false;
        }
        let mut rd = BufReader::new(frame);
        let Ok((MessageKind::Full, kind, len)) = <F::Head as Head>::read(&mut rd, meta.out_of_band)
        else {
            return false;
        };
        let len = match len {
            HeadLen::Field(len) => len,
            HeadLen::FrameRest => rd.bytes_left(),
        };
        let Ok(message) = rd.read_raw_slice(len) else {
            return false;
        };
        // on CAN FD the padding, or another message
        let is_alone =
            rd.bytes_left() == 0 || <F::Head as Head>::read(&mut rd, meta.out_of_band).is_err();
        kind == Kind::Data1 as u8 && is_alone && ww_chorus::is_publication(message)
    }

    /// Without the bus API nothing is published.
    #[cfg(not(feature = "chorus"))]
    fn is_value(&self, _frame: &[u8], _meta: &FrameMeta<OutOfBand<F>>) -> bool {
        false
    }

    /// The identifier of the next frame, and its mark.
    fn identify(&mut self, frame: &[u8], meta: FrameMeta<OutOfBand<F>>) -> (u32, Option<u8>) {
        let head = F::id_head(frame, meta.out_of_band);
        let id = self.transmitter.next_id(self.to, head, meta.priority);
        (id.to_raw(), self.mark.take())
    }
}

impl<D: CanTx, F: CanForm, U: UrgentEvents> PacketSink for CanSink<D, F, U> {
    type Error = D::Error;
    type Framing = F;
    type Key = SourceId;
    const USES_PRIORITY: bool = true;
    const URGENT: bool = U::HOSTS > 0;

    fn wait_urgent(&mut self) -> impl Future<Output = ()> {
        self.urgent.wait()
    }

    async fn write_urgent(&mut self, passing: Option<Priority>) -> Result<(), D::Error> {
        if !self.take_urgent(D::IS_SCHEDULED, passing) {
            return Ok(());
        }
        for slot in 0..U::HOSTS {
            let Some(to) = self.urgent.destination(slot) else {
                continue;
            };
            let (head, priority, bytes) = self.urgent.current();
            let id = self.transmitter.next_id(to, head, priority);
            self.driver.send(id.to_raw(), bytes, None).await?;
        }
        Ok(())
    }

    fn set_session(&mut self, slot: usize, host: Option<(ConnectionId, SourceId)>) {
        self.urgent.set_session(slot, host);
    }

    fn switch_to(&mut self, to: SourceId) {
        self.to = to.get();
    }

    fn mark(&mut self, mark: u8) {
        self.mark = Some(mark);
    }

    fn write_packet(&mut self, packet: &[u8]) -> impl Future<Output = Result<(), D::Error>> {
        self.write_frame(packet, Self::packet_meta())
    }

    fn write_frame(
        &mut self,
        frame: &[u8],
        mut meta: FrameMeta<OutOfBand<F>>,
    ) -> impl Future<Output = Result<(), D::Error>> {
        if D::IS_SCHEDULED {
            meta.priority = self.below_slots(meta.priority);
        }
        let is_value = D::DROPS_OLD && self.is_value(frame, &meta);
        let (id, mark) = self.identify(frame, meta);
        self.driver.send_frame(id, frame, mark, is_value)
    }
}

impl<D: BlockingCanTx, F: CanForm, U: UrgentEvents> blocking::PacketSink for CanSink<D, F, U> {
    type Error = D::Error;
    type Framing = F;
    const USES_PRIORITY: bool = true;
    const URGENT: bool = U::HOSTS > 0;

    fn write_urgent(&mut self, passing: Option<Priority>) -> Result<bool, D::Error> {
        if !self.take_urgent(D::IS_SCHEDULED, passing) {
            return Ok(false);
        }
        for slot in 0..U::HOSTS {
            let Some(to) = self.urgent.destination(slot) else {
                continue;
            };
            let (head, priority, bytes) = self.urgent.current();
            let id = self.transmitter.next_id(to, head, priority);
            self.driver.send(id.to_raw(), bytes, None)?;
        }
        Ok(true)
    }

    fn mark(&mut self, mark: u8) {
        self.mark = Some(mark);
    }

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), D::Error> {
        blocking::PacketSink::write_frame(self, packet, Self::packet_meta())
    }

    fn write_frame(
        &mut self,
        frame: &[u8],
        mut meta: FrameMeta<OutOfBand<F>>,
    ) -> Result<(), D::Error> {
        if D::IS_SCHEDULED {
            meta.priority = self.below_slots(meta.priority);
        }
        let is_value = D::DROPS_OLD && self.is_value(frame, &meta);
        let (id, mark) = self.identify(frame, meta);
        self.driver.send_frame(id, frame, mark, is_value)
    }
}

impl<D: blocking::LimitWait, F: CanForm, U: UrgentEvents> blocking::LimitWait for CanSink<D, F, U> {
    fn limit_wait(&mut self, until: Option<Instant>) {
        self.driver.limit_wait(until);
    }

    fn now(&self) -> Option<Instant> {
        self.driver.now()
    }
}

impl<D: BlockingCanTx, F: CanForm, U: UrgentEvents> blocking::SwitchTo<SourceId>
    for CanSink<D, F, U>
{
    fn switch_to(&mut self, to: SourceId) {
        self.to = to.get();
    }

    fn set_session(&mut self, host: Option<(ConnectionId, SourceId)>) {
        self.urgent.set_session(0, host);
    }
}

/// [PacketSource] on CAN: keeps the frames for this node, by sender (source and priority class, see
/// `ww_link::can::RxCounts`). `SOURCES` node ids from 0 have a count table entry, `LEVELS` (3..=8) priority
/// classes: a node that serves hosts up to id 7 on 3 classes keeps `CanSource<D, 8, 3>` (72 B). `F` is the bus's
/// form: frames of the other one are dropped as foreign.
pub struct CanSource<D, const SOURCES: usize = 64, const LEVELS: usize = 8, F = CanFraming> {
    driver: D,
    receiver: CanReceiver<SOURCES, LEVELS, F>,
    addressed: Addressed,
}

impl<D, const SOURCES: usize, const LEVELS: usize, F: CanForm> CanSource<D, SOURCES, LEVELS, F> {
    /// Frames to node `own` through `driver`.
    pub const fn new(driver: D, own: CanNodeId) -> Self {
        CanSource {
            driver,
            receiver: CanReceiver::new(own),
            addressed: Addressed::DEVICE,
        }
    }

    /// Takes the frames to every group too, for a server with a Chorus node.
    #[must_use]
    pub fn with_groups(self) -> Self {
        CanSource {
            receiver: self.receiver.with_groups(),
            ..self
        }
    }

    /// Frames of a node without a node id: those to every node, until [CanSource::set_own] gives it one.
    pub const fn unaddressed(driver: D) -> Self {
        CanSource {
            driver,
            receiver: CanReceiver::unaddressed(),
            addressed: Addressed::DEVICE,
        }
    }

    /// The node id frames are kept for, besides those to every node.
    pub fn own(&self) -> Option<CanNodeId> {
        self.receiver.own()
    }

    /// Keeps frames to `own` from now on, or only those to every node with `None`.
    pub fn set_own(&mut self, own: Option<CanNodeId>) {
        self.receiver.set_own(own);
    }

    /// What was dropped so far, frames the controller lost included.
    pub fn stats(&self) -> CanStats {
        self.receiver.stats()
    }

    pub fn driver_mut(&mut self) -> &mut D {
        &mut self.driver
    }

    /// Counts frames the controller lost to a full receive FIFO ([CanRx::take_rx_overflows]), for a source whose
    /// frames are pushed in.
    pub fn count_rx_lost(&mut self, frames: u32) {
        self.receiver.count_rx_lost(frames);
    }

    /// The frame when it is for this node: [accepted_for](Self::accepted_for) then says whom it went to.
    pub(crate) fn accept(
        &mut self,
        frame: &CanRxFrame,
        data: &[u8],
    ) -> Option<ReceivedFrame<CanSender, OutOfBand<F>>> {
        debug_assert!(
            frame.len <= data.len(),
            "a driver's length is that of its data"
        );
        let data = &data[..frame.len.min(data.len())];
        let delivery = self.receiver.receive(frame.id, frame.extended, data)?;
        self.addressed = Addressed {
            to: match delivery.destination {
                ALL => Destination::All,
                group @ FIRST_GROUP.. => Destination::Group(group - FIRST_GROUP),
                _ => Destination::Device,
            },
            priority: delivery.priority,
            stamp: frame.stamp,
        };
        Some(ReceivedFrame {
            len: frame.len,
            key: delivery.sender,
            out_of_band: F::out_of_band(delivery.head),
            gap: delivery.gap,
        })
    }

    /// Whom the frame [accept](Self::accept) took last went to.
    pub(crate) fn accepted_for(&self) -> Addressed {
        self.addressed
    }
}

impl<D: CanRx, const SOURCES: usize, const LEVELS: usize, F: CanForm>
    CanSource<D, SOURCES, LEVELS, F>
{
    async fn next(
        &mut self,
        buf: &mut [u8],
    ) -> Result<ReceivedFrame<CanSender, OutOfBand<F>>, D::Error> {
        loop {
            let frame = self.driver.receive(buf).await?;
            self.receiver.count_rx_lost(self.driver.take_rx_overflows());
            if let Some(received) = self.accept(&frame, buf) {
                return Ok(received);
            }
        }
    }
}

/// The senders of a [blocking::Server] on CAN. Its frames are pushed in, so `D` is `()`.
impl<const SOURCES: usize, const LEVELS: usize, F: CanForm> blocking::Senders
    for CanSource<(), SOURCES, LEVELS, F>
{
    type Key = CanSender;
    type Host = SourceId;

    fn session_started(&mut self, sender: CanSender) {
        self.receiver.session_started(sender);
    }
}

impl<P, M, Q, H, const SOURCES: usize, const LEVELS: usize, F: CanForm, const N: usize>
    blocking::Server<'_, P, M, Q, H, CanSource<(), SOURCES, LEVELS, F>, N>
where
    P: blocking::SwitchTo<SourceId> + blocking::PacketSink<Framing = F>,
    M: Copy,
    Q: TimedRequests,
    H: BusRequests<SourceId> + BusMedium<SourceId, P, CanSource<(), SOURCES, LEVELS, F>>,
{
    /// Feed a frame the CAN controller received, `data` being its bytes: a frame for another node is dropped, the
    /// messages it completes are processed right away. Returns a link state change, if any.
    pub fn on_can_frame<B: WireWeaverApiBackend<Medium = M>>(
        &mut self,
        now: Instant,
        frame: CanRxFrame,
        data: &[u8],
        backend: &mut B,
    ) -> Option<LinkEvent> {
        let received = self.source_mut().accept(&frame, data)?;
        let addressed = self.source_mut().accepted_for();
        self.on_received(now, data, received, addressed, backend)
    }
}

impl<D: CanRx, const SOURCES: usize, const LEVELS: usize, F: CanForm> PacketSource
    for CanSource<D, SOURCES, LEVELS, F>
{
    type Error = D::Error;
    type Framing = F;
    type Key = CanSender;

    /// 8 bytes on classic CAN, 64 on CAN FD.
    fn max_packet_len(&self) -> usize {
        F::FRAME_LEN
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, CanSender), D::Error> {
        let frame = self.next(buf).await?;
        Ok((frame.len, frame.key))
    }

    fn read_frame(
        &mut self,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<ReceivedFrame<CanSender, OutOfBand<F>>, D::Error>> {
        self.next(buf)
    }

    fn addressed(&self) -> Addressed {
        self.addressed
    }

    fn session_started(&mut self, sender: CanSender) {
        self.receiver.session_started(sender);
    }

    async fn wait_connected(&mut self) {}
}

/// Discovery (CBUS-2) sends heartbeats to every node and a node without an id to the allocator's address, from the
/// node id it gave the node or a pseudo-id.
#[cfg(feature = "chorus")]
impl<D, F: CanForm, U: UrgentEvents> DiscoveryTx<SourceId> for CanSink<D, F, U> {
    fn key_of(to: ww_chorus::discovery::Destination) -> Option<SourceId> {
        use ww_chorus::discovery::Destination;
        match to {
            Destination::All => SourceId::new(ALL),
            Destination::Allocator => SourceId::new(ww_link::can::ALLOCATOR),
            Destination::Node(node) => {
                CanNodeId::new(u8::try_from(node.0.0).ok()?).map(SourceId::Node)
            }
        }
    }

    fn set_source(&mut self, source: ww_chorus::discovery::Source) {
        use ww_chorus::discovery::{PseudoId, Source};
        let source = match source {
            Source::Node(node) => u8::try_from(node.0.0)
                .ok()
                .and_then(CanNodeId::new)
                .map(SourceId::Node),
            Source::Anonymous(PseudoId(bits)) => {
                Some(SourceId::Anonymous(AnonymousId::from_bits(bits)))
            }
        };
        match source {
            Some(source) => self.transmitter.set_source(source),
            None => warn!("a node id CAN doesn't have, kept the old source"),
        }
    }
}

/// As its [CanSink] does.
#[cfg(feature = "chorus")]
impl<
    D: CanTx,
    F: CanForm,
    U: UrgentEvents,
    T: ww_tap::Tap,
    W: ww_framer::traits::FrameWriter<UserKind = u8, OutOfBand = OutOfBand<F>>,
> DiscoveryTx<SourceId> for crate::FramedTx<'_, CanSink<D, F, U>, T, W>
{
    fn key_of(to: ww_chorus::discovery::Destination) -> Option<SourceId> {
        <CanSink<D, F, U> as DiscoveryTx<SourceId>>::key_of(to)
    }

    fn set_source(&mut self, source: ww_chorus::discovery::Source) {
        // the sink's own `set_source` takes the medium's address
        DiscoveryTx::<SourceId>::set_source(self.sink_mut(), source);
    }
}

/// The address of whom a node asks (CLT-130).
#[cfg(all(feature = "chorus", feature = "client"))]
fn call_key(to: ww_chorus::caller::CallTo) -> Option<SourceId> {
    use ww_chorus::caller::CallTo;
    match to {
        CallTo::All => SourceId::new(ALL),
        CallTo::Group { id, .. } => {
            let address = ww_link::can::FIRST_GROUP.checked_add(id.0)?;
            (address <= ww_link::can::LAST_GROUP).then(|| SourceId::new(address))?
        }
        CallTo::Node(node) => CanNodeId::new(u8::try_from(node.0.0).ok()?).map(SourceId::Node),
    }
}

/// A node that asks others (CLT-130) sends to every node, a group or one node.
#[cfg(all(feature = "chorus", feature = "client"))]
impl<D, F: CanForm, U: UrgentEvents> crate::chorus::caller::CallTx<SourceId> for CanSink<D, F, U> {
    fn key_of(to: ww_chorus::caller::CallTo) -> Option<SourceId> {
        call_key(to)
    }
}

/// As its [CanSink] does.
#[cfg(all(feature = "chorus", feature = "client"))]
impl<
    D: CanTx,
    F: CanForm,
    U: UrgentEvents,
    T: ww_tap::Tap,
    W: ww_framer::traits::FrameWriter<UserKind = u8, OutOfBand = OutOfBand<F>>,
> crate::chorus::caller::CallTx<SourceId> for crate::FramedTx<'_, CanSink<D, F, U>, T, W>
{
    fn key_of(to: ww_chorus::caller::CallTo) -> Option<SourceId> {
        call_key(to)
    }
}

/// The bus's time (CBUS-5) goes out from a node with an id whose driver stamps what it sends.
#[cfg(feature = "chorus")]
fn time_source(source: SourceId, stamps: bool) -> Option<NodeId> {
    match source {
        SourceId::Node(node) if stamps => Some(NodeId(u16::from(node.get()))),
        SourceId::Node(_) | SourceId::Anonymous(_) => None,
    }
}

/// The bus's time (CBUS-5) goes to every node.
#[cfg(feature = "chorus")]
impl<D: BlockingCanTx, F: CanForm, U: UrgentEvents> TimeTx<SourceId> for CanSink<D, F, U> {
    fn every_node() -> Option<SourceId> {
        SourceId::new(ALL)
    }

    fn time_source(&mut self) -> Option<NodeId> {
        time_source(self.source(), self.driver.stamps_tx())
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.driver.take_tx_stamp()
    }
}

/// The bus's time (CBUS-5) goes to every node.
#[cfg(feature = "chorus")]
impl<
    D: CanTx,
    F: CanForm,
    U: UrgentEvents,
    T: ww_tap::Tap,
    W: ww_framer::traits::FrameWriter<UserKind = u8, OutOfBand = OutOfBand<F>>,
> TimeTx<SourceId> for crate::FramedTx<'_, CanSink<D, F, U>, T, W>
{
    fn every_node() -> Option<SourceId> {
        SourceId::new(ALL)
    }

    fn time_source(&mut self) -> Option<NodeId> {
        let sink = self.sink_mut();
        time_source(sink.source(), sink.driver.stamps_tx())
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.sink_mut().driver.take_tx_stamp()
    }
}

/// Discovery (CBUS-2) moves the node to the id it gave it, or to none after a conflict.
#[cfg(feature = "chorus")]
impl<D, const SOURCES: usize, const LEVELS: usize, F: CanForm> DiscoveryRx
    for CanSource<D, SOURCES, LEVELS, F>
{
    fn set_own(&mut self, node: Option<ww_chorus::ww_chorus_api::NodeId>) {
        let own = node
            .and_then(|node| u8::try_from(node.0.0).ok())
            .and_then(CanNodeId::new);
        if node.is_some() && own.is_none() {
            warn!("a node id CAN doesn't have, kept frames to every node only");
        }
        self.receiver.set_own(own);
    }
}

/// As its [CanSource] does.
#[cfg(feature = "chorus")]
impl<
    D: CanRx,
    const SOURCES: usize,
    const LEVELS: usize,
    F: CanForm,
    T: ww_tap::Tap,
    R: ww_framer::traits::FrameReader<UserKind = u8, Key = CanSender, OutOfBand = OutOfBand<F>>,
> DiscoveryRx for crate::FramedRx<'_, CanSource<D, SOURCES, LEVELS, F>, T, R>
{
    fn set_own(&mut self, node: Option<ww_chorus::ww_chorus_api::NodeId>) {
        DiscoveryRx::set_own(self.source_mut(), node);
    }
}
