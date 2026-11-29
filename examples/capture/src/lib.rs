//! The logic analyzer example ([capture_api]): the device simulated on this PC, and its host side.
//!
//! [Analyzer] is the host side: the generated calls, `samples()`, `edges()`, `record()` and the observers.
//! [simulated] runs [SimAnalyzer] over WebSocket: from a TCP listener in the `capture_sim` example, or in process for
//! tests. [simulated_udp] runs it over a datagram socket, where datagrams can be lost.
//!
//! `cargo run -p capture --example capture_sim` serves it at `ws://127.0.0.1:8082/ww`.

mod device;

use std::future::Future;

use futures_util::Stream;
use futures_util::io::{AsyncRead, AsyncWrite};
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_client::{ClientConfig, Commander, WwClient};
use ww_device::udp::{DatagramSocket, UdpBuffers, UdpConnection, udp_server};
use ww_device::ws::{IoSocket, WsBuffers, WsConnection, ws_server};

pub use device::{EDGES_PER_BURST_MAX, SimAnalyzer};

/// URL path the simulated device serves the API at.
pub const WS_PATH: &str = "/ww";

/// Longest message either side sends.
const MAX_MESSAGE_LEN: usize = 1024;

/// The host side of the logic analyzer: the calls `ww_codegen!` generates for [capture_api::Capture] live on it.
pub struct Analyzer {
    cmd: Commander,
}

impl WwClient for Analyzer {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

impl Analyzer {
    /// The connection's own controls: its events, its state and `disconnect()`.
    pub fn cmd(&self) -> &Commander {
        &self.cmd
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        capture_api :: Capture for crate::Analyzer,
        client = "std_client",
    );
}

/// Serves a simulated analyzer to the WebSocket clients `incoming` yields, one at a time, until `stop` resolves.
/// The device's futures are not `Send`: run it on a current-thread runtime or in a `LocalSet`.
pub async fn simulated<I, S>(incoming: I, stop: impl Future<Output = ()>)
where
    I: Stream<Item = S> + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut device = Box::new(SimAnalyzer::new());
    let conn = WsConnection::new(IoSocket::new(incoming));
    let mut buffers = Box::new(WsBuffers::<MAX_MESSAGE_LEN>::new());
    let mut server = ws_server(
        SimAnalyzer::link_config(),
        &conn,
        TokioClock::new(),
        &mut buffers,
    );
    device::serve(&mut server, &mut device, stop).await;
}

/// Serves a simulated analyzer to the one UDP host that talks to `socket` at a time, until `stop` resolves. Over
/// UDP a datagram can be lost, which a counted stream reports as a gap. Not `Send`, like [simulated].
pub async fn simulated_udp<S: DatagramSocket>(socket: S, stop: impl Future<Output = ()>) {
    let mut device = Box::new(SimAnalyzer::new());
    let conn = UdpConnection::new(socket);
    let mut buffers = Box::new(UdpBuffers::<MAX_MESSAGE_LEN>::new());
    let mut server = udp_server(
        SimAnalyzer::link_config(),
        &conn,
        0,
        TokioClock::new(),
        &mut buffers,
    );
    device::serve(&mut server, &mut device, stop).await;
}
