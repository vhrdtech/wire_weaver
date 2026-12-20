//! Faults a test puts on the bus, one transmission at a time.

use std::time::Duration;

use crate::frame::Frame;
use crate::node::NodeKey;

/// A part of a frame, in the order they are sent.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Field {
    /// From the start of frame through the DLC.
    Control,
    /// The payload.
    Data,
    /// The CRC, with the stuff bit count of CAN FD.
    Crc,
    /// The CRC delimiter and the ACK slot.
    Ack,
    /// The ACK delimiter and the end of frame.
    Eof,
}

/// What goes wrong with one transmission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The transmitter sees a wrong bit at the end of this field and sends an error frame. Nobody receives the
    /// frame, and the transmitter sends it again.
    Error(Field),
    /// One receiver sees a wrong CRC. While that node is error active, its error frame destroys the frame for all,
    /// and the transmitter sends it again. An error passive node can't: it alone misses the frame. Nothing happens
    /// when the node is not receiving this frame.
    ReceiverError(NodeKey),
    /// The last bit of the end of frame is wrong. The receivers have taken the frame one bit earlier, while the
    /// transmitter needs the last bit too, so it sends the frame again and the receivers get it twice.
    LastEofBit {
        /// Receivers that saw the error one bit earlier and dropped the frame. They get only the repeated one, or
        /// none if the transmitter is gone by then.
        missed_by: Vec<NodeKey>,
    },
    /// This receiver loses the frame as if its RX FIFO was full. The bus doesn't notice.
    Overrun(NodeKey),
}

/// One transmission, as a fault hook sees it ([Bus::set_faults](crate::Bus::set_faults)).
#[derive(Copy, Clone, Debug)]
pub struct Attempt<'a> {
    /// Which transmission on this bus it is, from 0. Repeated frames count again.
    pub number: u64,
    /// The frame.
    pub frame: &'a Frame,
    /// The node that won the bus.
    pub sender: NodeKey,
    /// How often this frame failed before.
    pub retries: u32,
    /// When its start of frame is sent, since the bus was made.
    pub at: Duration,
}
