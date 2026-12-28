//! The host's side of a simulated node, as a [CanInterface].

use wire_weaver_client::can::{CanFormat, CanFrame, CanInterface};
use ww_can_sim::{Format, Frame, Id, Node};

/// The host's controller, and whether it is a CAN FD one.
pub struct SimInterface(pub Node, pub bool);

impl CanInterface for SimInterface {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        let id = Id::extended(frame.id).expect("29 bits");
        let frame = match frame.format() {
            CanFormat::Classic => Frame::classic(id, frame.data()),
            CanFormat::Fd { rate_switch } => Frame::fd(id, frame.data(), rate_switch),
        };
        let frame = frame.map_err(std::io::Error::other)?;
        self.0.send(frame).await.map_err(std::io::Error::other)
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        let frame = self.0.recv().await.frame;
        let id = frame.id();
        let frame = match frame.format() {
            Format::Classic => CanFrame::new(id.raw(), id.is_extended(), frame.data()),
            Format::Fd { rate_switch } => {
                CanFrame::fd(id.raw(), id.is_extended(), frame.data(), rate_switch)
            }
        };
        Ok(frame.expect("a length of a DLC"))
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        self.1
    }
}
