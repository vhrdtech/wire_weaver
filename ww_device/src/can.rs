//! The bus link on CAN as a medium: [CanSink] and [CanSource] over a CAN driver's two halves ([CanTx], [CanRx]),
//! with [FramedTx](crate::FramedTx) and [FramedRx](crate::FramedRx) on top, see `ww_link::can` for the identifier.
//!
//! A node has a node id; hosts are told apart by theirs, a session each ([Server::with_sessions](crate::Server)).
//! Frames go to the host of the session being answered, events to each host in turn. The source keeps the frames
//! to this node and to every node, drops repeats and tells the framer of a gap in a sender's counts, which drops
//! that sender's split message; [CanSource::stats] says what it dropped.

use core::future::Future;

use ww_framer::can::CanHeadBits;
use ww_framer::traits::MessageKind;
use ww_link::CanFraming;
use ww_link::can::{
    ALL, CLASSIC_FRAME_LEN, CanNodeId, CanReceiver, CanSender, CanStats, CanTransmitter,
};

use wire_weaver::{NodeId, Peer};

use crate::Priority;
use crate::link::SessionKey;
use crate::transport::{FrameMeta, PacketSink, PacketSource, ReceivedFrame};

/// The transmit half of a CAN driver.
pub trait CanTx {
    type Error;

    /// Queue a frame with the 29-bit identifier `id`. Frames go on the bus in the order they are queued, never by
    /// identifier: a split message's count wraps from 63 to 0 and would overtake the frames before it (bxCAN
    /// `TXFP = 1`, M_CAN's TX FIFO mode). Waits while the controller's queue is full.
    fn send(&mut self, id: u32, data: &[u8]) -> impl Future<Output = Result<(), Self::Error>>;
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
}

/// The receive half of a CAN driver.
pub trait CanRx {
    type Error;

    /// Read the next frame into `buf` (at least 8 bytes). Must be cancel-safe.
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

/// [PacketSink] on CAN: each frame gets the identifier of its head bits, priority, the host it goes to and the
/// next count of its priority.
pub struct CanSink<D> {
    driver: D,
    transmitter: CanTransmitter,
    /// The host frames go to, every node before the first session.
    to: u8,
}

impl<D: CanTx> CanSink<D> {
    /// Frames of node `own` through `driver`.
    pub const fn new(driver: D, own: CanNodeId) -> Self {
        CanSink {
            driver,
            transmitter: CanTransmitter::new(own),
            to: ALL,
        }
    }

    pub fn driver_mut(&mut self) -> &mut D {
        &mut self.driver
    }
}

impl<D: CanTx> PacketSink for CanSink<D> {
    type Error = D::Error;
    type Framing = CanFraming;
    type Key = CanNodeId;
    const USES_PRIORITY: bool = true;

    fn switch_to(&mut self, to: CanNodeId) {
        self.to = to.get();
    }

    /// A frame without head bits, sent as a Full one of channel 0.
    fn write_packet(&mut self, packet: &[u8]) -> impl Future<Output = Result<(), D::Error>> {
        let head = CanHeadBits {
            kind: MessageKind::Full,
            channel: 0,
        };
        self.write_frame(
            packet,
            FrameMeta {
                out_of_band: head,
                priority: Priority::NORMAL,
            },
        )
    }

    fn write_frame(
        &mut self,
        frame: &[u8],
        meta: FrameMeta<CanHeadBits>,
    ) -> impl Future<Output = Result<(), D::Error>> {
        let id = self
            .transmitter
            .next_id(self.to, meta.out_of_band, meta.priority);
        self.driver.send(id.to_raw(), frame)
    }
}

/// [PacketSource] on CAN: keeps the frames for this node, by sender (source and priority class, see
/// `ww_link::can::RxCounts`). `SOURCES` node ids from 0 have a count table entry, `LEVELS` (3..=8) priority
/// classes: a node that serves hosts up to id 7 on 3 classes keeps `CanSource<D, 8, 3>` (24 B).
pub struct CanSource<D, const SOURCES: usize = 64, const LEVELS: usize = 8> {
    driver: D,
    receiver: CanReceiver<SOURCES, LEVELS>,
}

impl<D: CanRx, const SOURCES: usize, const LEVELS: usize> CanSource<D, SOURCES, LEVELS> {
    /// Frames to node `own` through `driver`.
    pub const fn new(driver: D, own: CanNodeId) -> Self {
        CanSource {
            driver,
            receiver: CanReceiver::new(own),
        }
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
    ) -> Result<ReceivedFrame<CanSender, CanHeadBits>, D::Error> {
        loop {
            let frame = self.driver.receive(buf).await?;
            self.receiver.count_rx_lost(self.driver.take_rx_overflows());
            if let Some(delivery) = self.receiver.receive(frame.id, frame.extended, frame.len) {
                return Ok(ReceivedFrame {
                    len: frame.len,
                    key: delivery.sender,
                    out_of_band: delivery.head,
                    gap: delivery.gap,
                });
            }
        }
    }
}

impl<D: CanRx, const SOURCES: usize, const LEVELS: usize> PacketSource
    for CanSource<D, SOURCES, LEVELS>
{
    type Error = D::Error;
    type Framing = CanFraming;
    type Key = CanSender;

    fn max_packet_len(&self) -> usize {
        CLASSIC_FRAME_LEN
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, CanSender), D::Error> {
        let frame = self.next(buf).await?;
        Ok((frame.len, frame.key))
    }

    fn read_frame(
        &mut self,
        buf: &mut [u8],
    ) -> impl Future<Output = Result<ReceivedFrame<CanSender, CanHeadBits>, D::Error>> {
        self.next(buf)
    }

    async fn wait_connected(&mut self) {}
}
