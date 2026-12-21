//! [Driver]: a simulated node as the CAN driver of a `ww_device` server or link.

use std::convert::Infallible;

use ww_device::can::{CanRx, CanRxFrame, CanTx};

use crate::{Frame, Id, Node, SendError};

/// A node of the simulated bus as a `ww_device` CAN driver: one for the sink, one for the source.
pub struct Driver {
    node: Node,
    /// The node's lost frames counted so far
    lost: u64,
    /// Sends CAN FD frames, with a rate switch when `Some(true)`
    fd: Option<bool>,
}

impl Driver {
    /// Sends classic frames from `node`.
    pub fn new(node: Node) -> Self {
        Driver {
            node,
            lost: 0,
            fd: None,
        }
    }

    /// Sends CAN FD frames from `node`, switching to the data bit rate when `rate_switch`.
    pub fn fd(node: Node, rate_switch: bool) -> Self {
        Driver {
            fd: Some(rate_switch),
            ..Driver::new(node)
        }
    }
}

impl CanTx for Driver {
    type Error = SendError;

    /// Sends a frame with the 29-bit `id`.
    ///
    /// # Panics
    ///
    /// `id` is wider than 29 bits, or `data` is longer than the format allows or not a DLC length.
    async fn send(&mut self, id: u32, data: &[u8]) -> Result<(), SendError> {
        let id = Id::extended(id).expect("the link sends 29-bit identifiers");
        let frame = match self.fd {
            Some(rate_switch) => Frame::fd(id, data, rate_switch).expect("a DLC length"),
            None => Frame::classic(id, data).expect("at most 8 bytes"),
        };
        self.node.send(frame).await
    }
}

impl CanRx for Driver {
    type Error = Infallible;

    async fn receive(&mut self, buf: &mut [u8]) -> Result<CanRxFrame, Infallible> {
        let frame = self.node.recv().await.frame;
        let data = frame.data();
        buf[..data.len()].copy_from_slice(data);
        Ok(CanRxFrame {
            id: frame.id().raw(),
            extended: frame.id().is_extended(),
            len: data.len(),
        })
    }

    /// # Panics
    ///
    /// More than `u32::MAX` frames were lost since the last call.
    fn take_rx_overflows(&mut self) -> u32 {
        let lost = self.node.stats().rx_lost;
        let new = lost - self.lost;
        self.lost = lost;
        u32::try_from(new).expect("fewer than 2^32 frames lost between two calls")
    }
}
