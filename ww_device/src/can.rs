//! The bus link on CAN as a medium: [CanSink] and [CanSource] over a CAN driver's two halves ([CanTx], [CanRx]),
//! with [FramedTx](crate::FramedTx) and [FramedRx](crate::FramedRx) on top, see `ww_link::can` for the identifier.
//!
//! A node has a node id; hosts are told apart by theirs, a session each ([Server::with_sessions](crate::Server)).
//! Frames go to the host of the session being answered, events to each host in turn. The source keeps the frames
//! to this node and to every node, drops repeats and tells the framer of a gap in a sender's counts, which drops
//! that sender's split message; [CanSource::stats] says what it dropped.
//!
//! Both take the bus's form: `ww_link::CanFraming` (classic CAN, the default) or `ww_link::CanFdFraming` (CAN FD,
//! frames up to 64 bytes with several messages each).

use core::future::Future;

use ww_framer::can::CanHeadBits;
use ww_framer::traits::MessageKind;
use ww_link::can::{
    ALL, AnonymousId, CanNodeId, CanReceiver, CanSender, CanStats, CanTransmitter, FIRST_GROUP,
    SourceId,
};
use ww_link::{CanForm, CanFraming, OutOfBand};

use wire_weaver::{NodeId, Peer};
pub use ww_link::can::CanFilter;

use crate::Priority;
#[cfg(feature = "chorus")]
use crate::fmt::warn;
use crate::link::SessionKey;
use crate::time::Instant;
use crate::transport::{
    Addressed, Destination, FrameMeta, PacketSink, PacketSource, ReceivedFrame,
};

/// The transmit half of a CAN driver.
pub trait CanTx {
    type Error;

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

    /// Whether the driver can tell when a marked frame started on the wire. False by default: the node is then never
    /// the time master of its bus (CBUS-5).
    fn stamps_tx(&self) -> bool {
        false
    }

    /// The next marked frame that went out since the last call. The driver reads the controller's stamp in its
    /// interrupt, before the counter wraps ([instant_of]).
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

/// The receive half of a CAN driver.
pub trait CanRx {
    type Error;

    /// Read the next frame into `buf` (at least 8 bytes, 64 on CAN FD). Must be cancel-safe.
    fn receive(&mut self, buf: &mut [u8]) -> impl Future<Output = Result<CanRxFrame, Self::Error>>;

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
pub struct CanSink<D, F = CanFraming> {
    driver: D,
    transmitter: CanTransmitter<F>,
    /// The host frames go to, every node before the first session.
    to: u8,
    /// Of the next frame, see [MessageTx::mark](crate::MessageTx::mark)
    mark: Option<u8>,
}

impl<D: CanTx, F: CanForm> CanSink<D, F> {
    /// Frames of node `own` through `driver`.
    pub const fn new(driver: D, own: CanNodeId) -> Self {
        CanSink {
            driver,
            transmitter: CanTransmitter::new(own),
            to: ALL,
            mark: None,
        }
    }

    /// Frames of a node without a node id, from the pseudo-id `pseudo`, until [CanSink::set_source] gives it one.
    pub const fn anonymous(driver: D, pseudo: AnonymousId) -> Self {
        CanSink {
            driver,
            transmitter: CanTransmitter::anonymous(pseudo),
            to: ALL,
            mark: None,
        }
    }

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
}

impl<D: CanTx, F: CanForm> PacketSink for CanSink<D, F> {
    type Error = D::Error;
    type Framing = F;
    type Key = SourceId;
    const USES_PRIORITY: bool = true;

    fn switch_to(&mut self, to: SourceId) {
        self.to = to.get();
    }

    fn mark(&mut self, mark: u8) {
        self.mark = Some(mark);
    }

    /// A frame without head bits, sent as a Full one of channel 0 on classic CAN, with the bits of its first byte
    /// on CAN FD.
    fn write_packet(&mut self, packet: &[u8]) -> impl Future<Output = Result<(), D::Error>> {
        let head = CanHeadBits {
            kind: MessageKind::Full,
            channel: 0,
        };
        self.write_frame(
            packet,
            FrameMeta {
                out_of_band: F::out_of_band(head),
                priority: Priority::NORMAL,
            },
        )
    }

    fn write_frame(
        &mut self,
        frame: &[u8],
        meta: FrameMeta<OutOfBand<F>>,
    ) -> impl Future<Output = Result<(), D::Error>> {
        let head = F::id_head(frame, meta.out_of_band);
        let id = self.transmitter.next_id(self.to, head, meta.priority);
        self.driver.send(id.to_raw(), frame, self.mark.take())
    }
}

/// [PacketSource] on CAN: keeps the frames for this node, by sender (source and priority class, see
/// `ww_link::can::RxCounts`). `SOURCES` node ids from 0 have a count table entry, `LEVELS` (3..=8) priority
/// classes: a node that serves hosts up to id 7 on 3 classes keeps `CanSource<D, 8, 3>` (24 B). `F` is the bus's
/// form: frames of the other one are dropped as foreign.
pub struct CanSource<D, const SOURCES: usize = 64, const LEVELS: usize = 8, F = CanFraming> {
    driver: D,
    receiver: CanReceiver<SOURCES, LEVELS, F>,
    addressed: Addressed,
}

impl<D: CanRx, const SOURCES: usize, const LEVELS: usize, F: CanForm>
    CanSource<D, SOURCES, LEVELS, F>
{
    /// Frames to node `own` through `driver`.
    pub const fn new(driver: D, own: CanNodeId) -> Self {
        CanSource {
            driver,
            receiver: CanReceiver::new(own),
            addressed: Addressed::DEVICE,
        }
    }

    /// Takes the frames to every group too, for a [Server](crate::Server) with a Chorus node.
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

    async fn next(
        &mut self,
        buf: &mut [u8],
    ) -> Result<ReceivedFrame<CanSender, OutOfBand<F>>, D::Error> {
        loop {
            let frame = self.driver.receive(buf).await?;
            self.receiver.count_rx_lost(self.driver.take_rx_overflows());
            if let Some(delivery) = self.receiver.receive(frame.id, frame.extended, frame.len) {
                self.addressed = Addressed {
                    to: match delivery.destination {
                        ALL => Destination::All,
                        group @ FIRST_GROUP.. => Destination::Group(group - FIRST_GROUP),
                        _ => Destination::Device,
                    },
                    priority: delivery.priority,
                    stamp: frame.stamp,
                };
                return Ok(ReceivedFrame {
                    len: frame.len,
                    key: delivery.sender,
                    out_of_band: F::out_of_band(delivery.head),
                    gap: delivery.gap,
                });
            }
        }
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

    async fn wait_connected(&mut self) {}
}

/// Discovery (CBUS-2) sends heartbeats to every node and a node without an id to the allocator's address, from the
/// node id it gave the node or a pseudo-id.
#[cfg(feature = "chorus")]
impl<
    D: CanTx,
    F: CanForm,
    T: ww_tap::Tap,
    W: ww_framer::traits::FrameWriter<UserKind = u8, OutOfBand = OutOfBand<F>>,
> crate::chorus::DiscoveryTx for crate::FramedTx<'_, CanSink<D, F>, T, W>
{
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
            Some(source) => self.sink_mut().set_source(source),
            None => warn!("a node id CAN doesn't have, kept the old source"),
        }
    }
}

/// The bus's time (CBUS-5) goes to every node, from a node with an id whose driver stamps what it sends.
#[cfg(feature = "chorus")]
impl<
    D: CanTx,
    F: CanForm,
    T: ww_tap::Tap,
    W: ww_framer::traits::FrameWriter<UserKind = u8, OutOfBand = OutOfBand<F>>,
> crate::chorus::TimeTx for crate::FramedTx<'_, CanSink<D, F>, T, W>
{
    fn every_node() -> Option<SourceId> {
        SourceId::new(ALL)
    }

    fn time_source(&mut self) -> Option<NodeId> {
        let sink = self.sink_mut();
        match sink.source() {
            SourceId::Node(node) if sink.driver.stamps_tx() => Some(NodeId(u16::from(node.get()))),
            SourceId::Node(_) | SourceId::Anonymous(_) => None,
        }
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        self.sink_mut().driver.take_tx_stamp()
    }
}

/// Discovery (CBUS-2) moves the node to the id it gave it, or to none after a conflict.
#[cfg(feature = "chorus")]
impl<
    D: CanRx,
    const SOURCES: usize,
    const LEVELS: usize,
    F: CanForm,
    T: ww_tap::Tap,
    R: ww_framer::traits::FrameReader<UserKind = u8, Key = CanSender, OutOfBand = OutOfBand<F>>,
> crate::chorus::DiscoveryRx for crate::FramedRx<'_, CanSource<D, SOURCES, LEVELS, F>, T, R>
{
    fn set_own(&mut self, node: Option<ww_chorus::ww_chorus_api::NodeId>) {
        let own = node
            .and_then(|node| u8::try_from(node.0.0).ok())
            .and_then(CanNodeId::new);
        if node.is_some() && own.is_none() {
            warn!("a node id CAN doesn't have, kept frames to every node only");
        }
        self.source_mut().set_own(own);
    }
}
