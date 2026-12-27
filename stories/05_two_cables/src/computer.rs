//! The rover's computer: the generated client, and its controllers on all buses as one interface.

use std::io;

use tokio::sync::{Mutex, mpsc};
use wire_weaver_client::can::{CanFrame, CanInterface};
use wire_weaver_client::{ClientConfig, Commander, WwClient};
use ww_can_sim::{Bus, Crystal, Driver, Node};
use ww_device::can::redundant::CopyWindow;
use ww_device::can::{CanRx as _, CanTx as _};

use crate::device::{BIT_RATE, Cables};

/// The client of the avionics.
pub(crate) struct AvionicsClient {
    cmd: Commander,
}

impl WwClient for AvionicsClient {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        story_05_two_cables_api::Avionics for crate::computer::AvionicsClient,
        client = "std_client",
    );
}

/// The computer's CAN buses as the one [CanInterface] a `CanBus` takes. [run_cables] moves the frames.
pub(crate) struct CablePort {
    out: mpsc::Sender<CanFrame>,
    received: Mutex<mpsc::Receiver<CanFrame>>,
}

/// The other ends of a [CablePort].
pub(crate) struct CableEnds {
    out: mpsc::Receiver<CanFrame>,
    received: mpsc::Sender<CanFrame>,
}

pub(crate) fn cable_port() -> (CablePort, CableEnds) {
    let (out, taken) = mpsc::channel(1);
    let (received_tx, received) = mpsc::channel(64);
    let port = CablePort {
        out,
        received: Mutex::new(received),
    };
    let ends = CableEnds {
        out: taken,
        received: received_tx,
    };
    (port, ends)
}

impl CanInterface for CablePort {
    async fn send(&self, frame: &CanFrame) -> io::Result<()> {
        self.out.send(*frame).await.map_err(io::Error::other)
    }

    async fn receive(&self) -> io::Result<CanFrame> {
        let frame = self.received.lock().await.recv().await;
        frame.ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        false
    }
}

/// Moves frames between the port and the controllers, until the port is gone.
pub(crate) async fn run_cables<const CABLES: usize>(
    nodes: [Node; CABLES],
    time: Bus,
    mut ends: CableEnds,
) {
    let drivers = nodes.each_ref().map(|node| Driver::new(node.clone()));
    let clock = Crystal::new(&time, core::time::Duration::ZERO, 0);
    let can = Cables::new(drivers, clock, CopyWindow::classic(BIT_RATE));
    let (mut tx, mut rx) = can.split::<_, 32, 8>(nodes.map(Driver::new));
    let sending = async {
        while let Some(frame) = ends.out.recv().await {
            // a send fails only when no bus takes the frame: the call then ends by its timeout
            _ = tx.send(frame.id, frame.data(), None).await;
        }
    };
    let receiving = async {
        let mut buf = [0; 8];
        while let Ok(frame) = rx.receive(&mut buf).await {
            let Some(frame) = CanFrame::new(frame.id, frame.extended, &buf[..frame.len]) else {
                continue;
            };
            if ends.received.send(frame).await.is_err() {
                return;
            }
        }
    };
    tokio::join!(sending, receiving);
}
