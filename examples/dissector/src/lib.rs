//! Client of the packet dissector example device ([dissector_api]), and the device simulated on a PC: [simulated]
//! serves it over WebSocket for [Dissector] to connect to.
//!
//! The device holds a short capture. It numbers the flows in the order it reads them, so [Dissector::replay], which
//! reads the capture newest first, gives the same flows other indices.
//!
//! ```text
//! terminal 1: cargo run -p dissector --example dissector_sim
//! terminal 2: cargo run -p dissector --example dissector_flows
//! ```
use std::future::Future;

use dissector_api::{DetectorName, Endpoint, FlowKey, Port, Proto};
use embassy_futures::select::{Either, select};
use futures_util::Stream;
use futures_util::io::{AsyncRead, AsyncWrite};
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
pub use wire_weaver_client::ClientConfig;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_client::{Commander, WwClient};
use ww_client_server::ResourceIndex;
use ww_device::ws::{IoSocket, WsBuffers, WsConnection, ws_server};
use ww_keyed::KeyEvent;
use ww_si::origins::DeviceMicros;
use ww_si::{Bytes, Fixed, prefix::One, units::Packet};

/// URL path the simulated device serves the API at.
pub const WS_PATH: &str = "/ww";

/// Longest message either side sends.
const MAX_MESSAGE_LEN: usize = 1024;

/// Flows in the capture.
pub const FLOWS: usize = 3;

/// One flow of the capture.
#[derive(Clone, Copy)]
struct Record {
    key: FlowKey,
    bytes: Bytes<u64>,
    packets: Fixed<Packet, One, u32>,
}

/// A flow from `client:port` to `server:service`, first seen at `first_seen` on the device's clock.
const fn flow(
    proto: Proto,
    (client, port): ([u8; 4], u16),
    (server, service): ([u8; 4], u16),
    first_seen: DeviceMicros<u64>,
) -> FlowKey {
    FlowKey {
        proto,
        src: Endpoint {
            addr: client,
            port: Port(port),
        },
        dst: Endpoint {
            addr: server,
            port: Port(service),
        },
        first_seen,
    }
}

/// The capture, oldest flow first: a web request, a name lookup and a remote shell.
const CAPTURE: [Record; FLOWS] = [
    Record {
        key: flow(
            Proto::Tcp,
            ([10, 0, 0, 1], 50_000),
            ([10, 0, 0, 2], 443),
            DeviceMicros::from_raw(100),
        ),
        bytes: Bytes::new(48_213),
        packets: Fixed::new(61),
    },
    Record {
        key: flow(
            Proto::Udp,
            ([10, 0, 0, 1], 50_001),
            ([10, 0, 0, 9], 53),
            DeviceMicros::from_raw(250),
        ),
        bytes: Bytes::new(172),
        packets: Fixed::new(2),
    },
    Record {
        key: flow(
            Proto::Tcp,
            ([10, 0, 0, 3], 50_002),
            ([10, 0, 0, 2], 22),
            DeviceMicros::from_raw(400),
        ),
        bytes: Bytes::new(9_040),
        packets: Fixed::new(88),
    },
];

/// The capture detectors: configured name and bytes seen.
const DETECTORS: [(&str, Bytes<u64>); 2] = [("uplink", Bytes::new(57_425)), ("lab", Bytes::new(0))];

/// The dissector: the server state the generated code dispatches to.
pub struct Server {
    flows: [Record; FLOWS],
    /// Indices `0..len` hold a flow.
    len: usize,
    /// Events that couldn't be sent; a host that lost one asks for the keys again.
    unsent_events: u32,
}

impl Server {
    /// A dissector that has read the capture oldest flow first.
    pub fn new() -> Self {
        Server {
            flows: CAPTURE,
            len: FLOWS,
            unsent_events: 0,
        }
    }

    fn record(&self, index_chain: [ResourceIndex; 1]) -> Record {
        self.flows[index_chain[0].get().0 as usize]
    }

    // --8<-- [start:announce]
    /// Sends `event` on the `keys` stream of `flow[]`.
    async fn announce(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        event: KeyEvent<UNib32, FlowKey>,
    ) {
        let sent = api_impl::stream_data_ser().flow_keys_send(&event, cx).await;
        if sent.is_err() {
            self.unsent_events = self.unsent_events.saturating_add(1);
        }
    }
    // --8<-- [end:announce]

    fn valid_indices_root_flow(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..self.len as u32)
    }

    // --8<-- [start:handlers]
    async fn flow_index_of(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: FlowKey,
    ) -> RpcResult<Option<UNib32>> {
        let found = self.flows[..self.len].iter().position(|f| f.key == key);
        Ready(found.map(|index| UNib32(index as u32)))
    }

    async fn get_flow_key(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<FlowKey, CommonError<'_>> {
        Value(self.record(index_chain).key)
    }

    /// Forgets every flow, then reads the capture again, newest flow first.
    async fn replay(&mut self, cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        let old = core::mem::replace(&mut self.len, 0);
        for index in 0..old as u32 {
            let removed = KeyEvent::Removed {
                index: UNib32(index),
            };
            self.announce(cx, removed).await;
        }
        for (index, record) in CAPTURE.iter().rev().enumerate() {
            self.flows[index] = *record;
            self.len = index + 1;
            let added = KeyEvent::Added {
                index: UNib32(index as u32),
                key: record.key,
            };
            self.announce(cx, added).await;
        }
        Ready(())
    }
    // --8<-- [end:handlers]

    async fn get_flow_bytes(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<Bytes<u64>, CommonError<'_>> {
        Value(self.record(index_chain).bytes)
    }

    async fn get_flow_packets(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<Fixed<Packet, One, u32>, CommonError<'_>> {
        Value(self.record(index_chain).packets)
    }

    fn valid_indices_root_detector(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..DETECTORS.len() as u32)
    }

    async fn get_detector(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<Bytes<u64>, CommonError<'_>> {
        Value(DETECTORS[index_chain[0].get().0 as usize].1)
    }

    // --8<-- [start:borrowed]
    async fn detector_index_of(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        key: DetectorName<'_>,
    ) -> RpcResult<Option<UNib32>> {
        let found = DETECTORS.iter().position(|(name, _)| *name == key.0);
        Ready(found.map(|index| UNib32(index as u32)))
    }

    async fn get_detector_key(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ResourceIndex; 1],
    ) -> GetResult<DetectorName<'_>, CommonError<'_>> {
        Value(DetectorName(DETECTORS[index_chain[0].get().0 as usize].0))
    }
    // --8<-- [end:borrowed]
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

/// The server code `ww_codegen!` generates for `dissector_api::Dissector`.
pub mod api_impl {
    wire_weaver::ww_codegen!(
        dissector_api :: Dissector for super::Server,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "with_docs",
    );
}

impl WireWeaverAsyncApiBackend for Server {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        dissector_api::DISSECTOR_FULL_GID
    }
}

/// Serves a dissector to the WebSocket clients `incoming` yields, one at a time, until `stop` resolves. The device's
/// futures are not `Send`: run it on a current-thread runtime or in a `LocalSet`.
pub async fn simulated<I, S>(incoming: I, stop: impl Future<Output = ()>)
where
    I: Stream<Item = S> + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut server = Server::new();
    let config = ww_device::LinkConfig::new(
        dissector_api::DISSECTOR_FULL_GID,
        dissector_api::DISSECTOR_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let conn = WsConnection::new(IoSocket::new(incoming));
    let mut buffers = Box::new(WsBuffers::<MAX_MESSAGE_LEN>::new());
    let mut ww_server = ws_server(config, &conn, TokioClock::new(), &mut buffers);
    let mut stop = core::pin::pin!(stop);
    loop {
        let ready = match select(ww_server.wait(), &mut stop).await {
            Either::First(ready) => ready,
            Either::Second(()) => return,
        };
        ww_server.handle(ready, &mut server).await;
    }
}

/// The host side of a dissector: the calls `ww_codegen!` generates for `dissector_api::Dissector` live on it.
pub struct Dissector {
    cmd: Commander,
}

impl WwClient for Dissector {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        dissector_api :: Dissector for crate::Dissector,
        client = "std_client",
    );
}
