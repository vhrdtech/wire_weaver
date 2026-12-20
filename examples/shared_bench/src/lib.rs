//! Client of the shared bench example device ([shared_bench_api]), and the device simulated on a PC: [simulated]
//! serves it on a local socket, where the ww hub opens it as `ipc:<socket path>` and shares it with every program
//! that connects through the hub (book example A10).
//!
//! ```text
//! terminal 1: cargo run -p shared_bench --example shared_bench_sim
//! terminal 2: cargo run -p shared_bench --example shared_bench_viewer
//! terminal 3: cargo run -p shared_bench --example shared_bench_sweep
//! ```
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use embassy_futures::select::{Either, select};
use shared_bench_api::{Bitrate, BusError, FrameId, Frames, Supply};
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
pub use wire_weaver_client::ClientConfig;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_client::{Commander, WwClient};
use ww_device::Instant;

/// Longest message either side sends.
const MAX_MESSAGE_LEN: usize = 1024;

/// CAN buses the fixture has.
pub const BUSES: usize = 2;

/// How often the fixture sends the supply voltage.
const SUPPLY_PERIOD: Duration = Duration::from_millis(100);

/// Name of the simulated fixture's socket in the user's runtime dir (`ww_local_socket::runtime_dir`).
pub const SOCKET_NAME: &str = "shared-bench.sock";

/// Where [simulated] listens by default: [SOCKET_NAME] in the user's runtime dir.
pub fn default_socket() -> std::io::Result<PathBuf> {
    Ok(ww_local_socket::runtime_dir()?.join(SOCKET_NAME))
}

// --8<-- [start:key]
/// The key the hub knows a device served on the local socket `socket` by: `ipc:` and the socket's path.
pub fn device_key(socket: &Path) -> String {
    format!("ipc:{}", socket.display())
}
// --8<-- [end:key]

// --8<-- [start:bus_path]
/// The path of `bus[index]` in the fixture's API, as a claim names it: `bus` is item 1 of the root trait, then the
/// array index.
pub fn bus_path(index: u32) -> Vec<UNib32> {
    vec![UNib32(1), UNib32(index)]
}
// --8<-- [end:bus_path]

/// The host side of the fixture: the calls `ww_codegen!` generates for [shared_bench_api::Fixture] live on it.
pub struct SharedBench {
    cmd: Commander,
}

impl WwClient for SharedBench {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

impl SharedBench {
    /// The connection's commander: disconnecting, the device's info.
    pub fn cmd(&self) -> &Commander {
        &self.cmd
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        shared_bench_api :: Fixture for crate::SharedBench,
        client = "std_client",
    );
}

/// One bus's state.
#[derive(Debug, Clone, Copy)]
struct BusState {
    bitrate: Bitrate,
    sent: u32,
}

/// The fixture: the server state the generated code dispatches to.
pub struct Server {
    buses: [BusState; BUSES],
    /// Supply readings sent since the stream was opened, which the simulated ripple follows.
    readings: u32,
    /// A host has the supply stream open.
    supply_open: bool,
}

impl Server {
    /// A fixture with both buses at 500 kbit/s and nothing sent.
    pub fn new() -> Self {
        Server {
            buses: [BusState {
                bitrate: Bitrate::bounded(500),
                sent: 0,
            }; BUSES],
            readings: 0,
            supply_open: false,
        }
    }

    /// The next simulated supply reading: 3.300 V with a ripple of a few mV.
    fn next_supply(&mut self) -> Supply {
        const RIPPLE_MV: [u16; 4] = [0, 2, 1, 3];
        let mv = 3_300 + RIPPLE_MV[self.readings as usize % RIPPLE_MV.len()];
        self.readings += 1;
        Supply::new(mv)
    }

    async fn supply(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        self.supply_open = true;
        self.readings = 0;
        Ready(())
    }

    async fn close_supply(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.supply_open = false;
    }

    async fn sideband_supply(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        None
    }

    fn valid_indices_root_bus(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..BUSES as u32)
    }

    /// The bus at a `bus[]` index the generated code has checked against [Self::valid_indices_root_bus].
    fn bus(&mut self, index_chain: [ww_client_server::ResourceIndex; 1]) -> &mut BusState {
        &mut self.buses[index_chain[0].get().0 as usize]
    }

    async fn bus_send(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        id: FrameId,
    ) -> RpcResult<Result<Frames, wire_weaver::Error<'_, BusError>>> {
        if id.0 > 0x7FF {
            return Ready(Err(BusError::BadId.into()));
        }
        let bus = self.bus(index_chain);
        bus.sent += 1;
        Ready(Ok(Frames::new(bus.sent)))
    }

    async fn bus_sent(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> RpcResult<Frames> {
        Ready(Frames::new(self.bus(index_chain).sent))
    }

    async fn get_bus_bitrate(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<Bitrate, CommonError<'_>> {
        Value(self.bus(index_chain).bitrate)
    }

    async fn set_bus_bitrate(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        value: Bitrate,
    ) -> SetResult<CommonError<'_>> {
        self.bus(index_chain).bitrate = value;
        Set
    }
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        shared_bench_api :: Fixture for super::Server,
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
        shared_bench_api::FIXTURE_FULL_GID
    }
}

/// The link configuration a transport needs to serve [Server].
pub fn link_config() -> ww_device::LinkConfig<'static> {
    ww_device::LinkConfig::new(
        shared_bench_api::FIXTURE_FULL_GID,
        shared_bench_api::FIXTURE_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

// --8<-- [start:simulated]
/// Serves a fixture on the local socket `listener` until `stop` resolves: one client at a time, which is the hub
/// once it has opened the device. Sends the supply voltage every 100 ms while the stream is open. The futures
/// are not `Send`: run it on a current-thread runtime or in a `LocalSet`.
pub async fn simulated(listener: ww_local_socket::Listener, stop: impl Future<Output = ()>) {
    let (tx, rx) = wire_weaver_client::local_socket::device::device_medium(
        listener,
        "shared_bench sim",
        MAX_MESSAGE_LEN,
    );
    let mut scratch = vec![0u8; MAX_MESSAGE_LEN];
    let mut events = vec![0u8; MAX_MESSAGE_LEN];
    let mut server = ww_device::Server::new(
        link_config(),
        tx,
        rx,
        TokioClock::new(),
        &mut scratch,
        &mut events,
    );
    let mut fixture = Server::new();
    let mut stop = core::pin::pin!(stop);
    let mut next_supply: Instant = server.now() + SUPPLY_PERIOD;
    loop {
        let ready = match select(server.wait_until(Some(next_supply)), &mut stop).await {
            Either::First(ready) => ready,
            Either::Second(()) => return,
        };
        if ready.is_due() {
            next_supply = server.now() + SUPPLY_PERIOD;
            if server.is_up() && fixture.supply_open {
                let supply = fixture.next_supply();
                let mut sink = server.sink();
                _ = api_impl::stream_data_ser()
                    .supply_send(&supply, &mut sink)
                    .await;
            }
        } else {
            _ = server.handle(ready, &mut fixture).await;
        }
    }
}
// --8<-- [end:simulated]
