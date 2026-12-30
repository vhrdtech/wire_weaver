//! Client of the bench supply example device ([bench_supply_api]), and the device simulated on a PC: [simulated]
//! serves it over WebSocket for [BenchSupply] to connect to; `bench_supply_hub_device` (`src/bin/hub_device.rs`)
//! hosts the same server and the ww hub in one process, for the pytest bench (EX-19, `examples/bench_supply_py`).
//!
//! A program arms a channel, so that its output goes off when the program is gone (SRV-122). [simulated_holds] serves
//! the older way instead, holds (SRV-118): one device answers one of the two.
//!
//! Each channel loads its output with a fixed resistance (`LOAD_OHM`): `set_output(true)` refuses instead of
//! letting the load draw more than `current_limit`.
//!
//! ```text
//! terminal 1: cargo run -p bench_supply --example bench_supply_sim
//! terminal 2: cargo run -p bench_supply --example bench_supply_bench
//! ```
use std::future::Future;
use std::time::Duration;

use bench_supply_api::{Current, Limits, Measurement, OutputError, Voltage};
use embassy_futures::select::{Either, select};
use futures_util::Stream;
use futures_util::io::{AsyncRead, AsyncWrite};
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::lifecycle::{Gate, Levels, ResetCause, Start};
use wire_weaver::prelude::*;
pub use wire_weaver_client::ClientConfig;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_client::{Commander, DeviceApiInfo, WwClient};
use ww_device::arming::Arms;
use ww_device::lifecycle::Holds;
use ww_device::ws::{IoSocket, WsBuffers, WsConnection, ws_server};

/// URL path the simulated device serves the API at.
pub const WS_PATH: &str = "/ww";

/// Longest message either side sends.
const MAX_MESSAGE_LEN: usize = 1024;

/// How long a write to a host may take. A host that stops reading would otherwise delay the safe values of an armed
/// channel.
const SEND_LIMIT: Duration = Duration::from_secs(1);

/// Channels the simulated device has.
pub const CHANNELS: usize = 2;

/// Each channel's simulated load, in ohms: at `voltage_limit` it draws `voltage_limit / LOAD_OHM[channel]`.
const LOAD_OHM: [u32; CHANNELS] = [10, 2];

/// Why a channel refuses to change its limits while its output is on: the load would see the change at once.
const OUTPUT_IS_ON: Detail<'static> = Detail::text("the output is on, turn it off first");

/// `bench_supply_api::Current`'s upper bound, in mA: what a computed draw is clamped to before it becomes one.
const CURRENT_MAX_MA: u32 = 5_000;

/// The host side of a bench supply: the calls `ww_codegen!` generates for [bench_supply_api::BenchSupply] live on
/// it.
pub struct BenchSupply {
    cmd: Commander,
}

impl WwClient for BenchSupply {
    fn default_config() -> ClientConfig {
        ClientConfig::new()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

impl BenchSupply {
    /// What the device said about itself when it connected.
    pub fn info(&self) -> DeviceApiInfo {
        self.cmd.info()
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        bench_supply_api :: BenchSupply for crate::BenchSupply,
        client = "std_client",
    );
}

/// One channel's state: its limits, whether its output is on, and what it last measured.
#[derive(Debug, Clone, Copy)]
struct Channel {
    voltage_limit: Voltage,
    current_limit: Current,
    output_on: bool,
    measured: Measurement,
}

impl Default for Channel {
    fn default() -> Self {
        Channel {
            voltage_limit: Voltage::bounded(0),
            current_limit: Current::bounded(0),
            output_on: false,
            measured: Measurement {
                voltage: Voltage::bounded(0),
                current: Current::bounded(0),
            },
        }
    }
}

impl Channel {
    /// Current the load would draw at `voltage_limit`, were the output on.
    fn would_draw(&self, load_ohm: u32) -> Current {
        let ma = (u32::from(self.voltage_limit.get()) / load_ohm).min(CURRENT_MAX_MA);
        Current::bounded(ma as u16)
    }
}

// --8<-- [start:arms]
/// Who has armed which channel, with a place for each (`hold_elements`). A firmware keeps it in a `static`.
pub type ChannelArms = Arms<{ api_impl::PLACES }>;
// --8<-- [end:arms]

// --8<-- [start:holds]
/// Who holds which channel, for a device that serves holds instead.
pub type ChannelHolds = Holds<{ api_impl::PLACES }>;
// --8<-- [end:holds]

/// The bench supply: the server state the generated code dispatches to.
pub struct Server {
    serial: &'static str,
    arms: &'static ChannelArms,
    /// Set on a device that serves holds: then `arms` stays empty.
    holds: Option<&'static ChannelHolds>,
    channels: [Channel; CHANNELS],
    observe: api_impl::ObserveState,
}

impl Server {
    /// A bench supply with every channel's output off and both limits at 0, which programs arm. Its table is its own,
    /// so that one process can simulate several; it is never freed.
    pub fn new() -> Self {
        Self::with_arms(Box::leak(Box::new(ChannelArms::new(&api_impl::ARMING))))
    }

    /// [new](Self::new) with the table of the caller.
    pub fn with_arms(arms: &'static ChannelArms) -> Self {
        Server {
            serial: "BS-0042",
            arms,
            holds: None,
            channels: [Channel::default(); CHANNELS],
            observe: api_impl::ObserveState::new(Default::default()),
        }
    }

    /// [new](Self::new) for a device that serves holds, and refuses every arming.
    pub fn with_holds(holds: &'static ChannelHolds) -> Self {
        Server {
            holds: Some(holds),
            ..Self::new()
        }
    }
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    fn valid_indices_root_channel(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..CHANNELS as u32)
    }

    /// The channel at a `channel[]` index the generated code has checked against
    /// [Self::valid_indices_root_channel].
    fn channel(index_chain: [ww_client_server::ResourceIndex; 1]) -> usize {
        index_chain[0].get().0 as usize
    }

    /// Turns a channel's output off and tells the observers.
    fn switch_off(&mut self, index_chain: [ww_client_server::ResourceIndex; 1]) {
        let channel = &mut self.channels[Self::channel(index_chain)];
        channel.output_on = false;
        channel.measured = Measurement {
            voltage: Voltage::bounded(0),
            current: Current::bounded(0),
        };
        self.mark_changed_channel_output_on(index_chain);
        self.mark_changed_channel_measured(index_chain);
    }

    // --8<-- [start:voltage_limit]
    async fn set_channel_voltage_limit(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        value: Voltage,
    ) -> SetResult<CommonError<'_>> {
        let channel = &mut self.channels[Self::channel(index_chain)];
        if channel.output_on {
            return SetError(CommonError::WrongState {
                reason: OUTPUT_IS_ON,
            });
        }
        channel.voltage_limit = value;
        Set
    }
    // --8<-- [end:voltage_limit]

    async fn get_channel_voltage_limit(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<Voltage, CommonError<'_>> {
        Value(self.channels[Self::channel(index_chain)].voltage_limit)
    }

    async fn set_channel_current_limit(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        value: Current,
    ) -> SetResult<CommonError<'_>> {
        let channel = &mut self.channels[Self::channel(index_chain)];
        if channel.output_on {
            return SetError(CommonError::WrongState {
                reason: OUTPUT_IS_ON,
            });
        }
        channel.current_limit = value;
        Set
    }

    async fn get_channel_current_limit(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<Current, CommonError<'_>> {
        Value(self.channels[Self::channel(index_chain)].current_limit)
    }

    async fn get_channel_measured(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<Measurement, CommonError<'_>> {
        Value(self.channels[Self::channel(index_chain)].measured)
    }

    // --8<-- [start:set_output]
    async fn channel_set_output(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        on: bool,
    ) -> RpcResult<Result<(), wire_weaver::Error<'_, OutputError>>> {
        Ready(self.switch(index_chain, on).map_err(Into::into))
    }

    /// Turns a channel's output on or off, or says why it stays off.
    fn switch(
        &mut self,
        index_chain: [ww_client_server::ResourceIndex; 1],
        on: bool,
    ) -> Result<(), OutputError> {
        let i = Self::channel(index_chain);
        if !on {
            self.switch_off(index_chain);
            return Ok(());
        }
        let channel = self.channels[i];
        if channel.voltage_limit.get() == 0 {
            return Err(OutputError::NoVoltageSet);
        }
        let would_draw = channel.would_draw(LOAD_OHM[i]);
        if would_draw.get() > channel.current_limit.get() {
            return Err(OutputError::OverCurrent { would_draw });
        }
        self.channels[i].output_on = true;
        self.channels[i].measured = Measurement {
            voltage: channel.voltage_limit,
            current: would_draw,
        };
        self.mark_changed_channel_output_on(index_chain);
        self.mark_changed_channel_measured(index_chain);
        Ok(())
    }
    // --8<-- [end:set_output]

    // --8<-- [start:handlers]
    async fn channel_set_limits(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        limits: Limits,
    ) -> RpcResult<Result<(), CommonError<'_>>> {
        let channel = &mut self.channels[Self::channel(index_chain)];
        if channel.output_on {
            return Ready(Err(CommonError::WrongState {
                reason: OUTPUT_IS_ON,
            }));
        }
        channel.voltage_limit = limits.voltage;
        channel.current_limit = limits.current;
        Ready(Ok(()))
    }

    async fn channel_reset(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        clear_limits: bool,
    ) -> RpcResult<()> {
        self.switch_off(index_chain);
        if clear_limits {
            let channel = &mut self.channels[Self::channel(index_chain)];
            channel.voltage_limit = Voltage::bounded(0);
            channel.current_limit = Current::bounded(0);
        }
        Ready(())
    }
    // --8<-- [end:handlers]

    async fn get_channel_output_on(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<bool, CommonError<'_>> {
        Value(self.channels[Self::channel(index_chain)].output_on)
    }

    // --8<-- [start:set_output_on]
    /// The device itself writes `false` here when the program that armed or holds the channel is gone.
    async fn set_channel_output_on(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
        value: bool,
    ) -> SetResult<CommonError<'_>> {
        let reason = match self.switch(index_chain, value) {
            Ok(()) => return Set,
            Err(OutputError::NoVoltageSet) => "no voltage set",
            Err(_) => "the load would draw more than current_limit",
        };
        SetError(CommonError::Refused {
            reason: Detail::text(reason),
        })
    }
    // --8<-- [end:set_output_on]

    // --8<-- [start:gate]
    fn lifecycle_gate(&self) -> &Gate {
        match self.holds {
            Some(holds) => holds.gate(),
            None => self.arms.gate(),
        }
    }
    // --8<-- [end:gate]

    // --8<-- [start:state]
    /// The generated server reads the property `state` of each channel here.
    fn arming(&self) -> &ChannelArms {
        self.arms
    }
    // --8<-- [end:state]

    fn observe_state(&mut self) -> &mut api_impl::ObserveState {
        &mut self.observe
    }
}

// --8<-- [start:constants]
impl api_impl::BenchSupplyConsts for Server {
    /// A real instrument reads it from its chip when it starts.
    fn serial(&self) -> &str {
        self.serial
    }

    const CHANNEL_RATING: Limits = Limits {
        voltage: Voltage::bounded(30_000),
        current: Current::bounded(5_000),
    };
}
// --8<-- [end:constants]

// --8<-- [start:codegen]
pub mod api_impl {
    wire_weaver::ww_codegen!(
        bench_supply_api :: BenchSupply for super::Server,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
        const_model = "SERIAL=fn",
        multi_req = true,
        hold_elements = 2,
        introspect = "with_docs",
    );
}
// --8<-- [end:codegen]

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
        bench_supply_api::BENCH_SUPPLY_FULL_GID
    }

    // --8<-- [start:levels]
    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
    // --8<-- [end:levels]
}

/// The link configuration a transport needs to serve [Server].
pub fn link_config() -> ww_device::LinkConfig<'static> {
    ww_device::LinkConfig::new(
        bench_supply_api::BENCH_SUPPLY_FULL_GID,
        bench_supply_api::BENCH_SUPPLY_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

/// Device key `bench_supply_hub_device` registers [Server] under, and every client connects to through the ww hub
/// (`ClientConfig::hub_device`, Python's `connect(hub_device=...)`), for the pytest bench (`examples/bench_supply_py`).
pub const DEVICE_KEY: &str = "inproc:bench-supply";
/// [DEVICE_KEY] without its `inproc:` scheme, what `tests_common::start_device_async` takes.
pub const DEVICE_PATH: &str = "bench-supply";

/// The loop of a server, with a WebSocket server `$server` that has its table already.
macro_rules! serve {
    ($ws_server:ident, $server:ident, $stop:ident) => {{
        let start = Start {
            cause: ResetCause::PowerOn,
            was_held: false,
        };
        $ws_server.on_device_start(start, &mut $server).await;
        let mut stop = core::pin::pin!($stop);
        loop {
            let ready = match select($ws_server.wait(), &mut stop).await {
                Either::First(ready) => ready,
                Either::Second(()) => return,
            };
            $ws_server.handle(ready, &mut $server).await;
            let mut buf = [0u8; 64];
            let now_us = $ws_server.now().as_micros();
            _ = $server
                .poll_properties(&mut $ws_server.sink(), (), now_us, &mut buf)
                .await;
        }
    }};
}

/// Serves a bench supply to the WebSocket clients `incoming` yields, one at a time, until `stop` resolves. Programs
/// arm its channels. The device's futures are not `Send`: run it on a current-thread runtime or in a `LocalSet`.
pub async fn simulated<I, S>(incoming: I, stop: impl Future<Output = ()>)
where
    I: Stream<Item = S> + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    serve_arming(Server::new(), incoming, stop).await;
}

/// [simulated] with the table of the caller, as `bench_supply_hub_device` keeps it in a `static`.
pub async fn serve_arming<I, S>(mut server: Server, incoming: I, stop: impl Future<Output = ()>)
where
    I: Stream<Item = S> + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let conn = WsConnection::new(IoSocket::new(incoming));
    let mut buffers = Box::new(WsBuffers::<MAX_MESSAGE_LEN>::new());
    // --8<-- [start:serve]
    let mut ww_server = ws_server(link_config(), &conn, TokioClock::new(), &mut buffers)
        .with_arming(server.arms)
        .with_send_limit(SEND_LIMIT);
    // --8<-- [end:serve]
    serve!(ww_server, server, stop)
}

/// [simulated] for programs that take holds (SRV-118): the device refuses every arming.
pub async fn simulated_holds<I, S>(incoming: I, stop: impl Future<Output = ()>)
where
    I: Stream<Item = S> + Unpin,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let holds: &'static ChannelHolds = Box::leak(Box::new(ChannelHolds::new()));
    let mut server = Server::with_holds(holds);
    let conn = WsConnection::new(IoSocket::new(incoming));
    let mut buffers = Box::new(WsBuffers::<MAX_MESSAGE_LEN>::new());
    // --8<-- [start:serve_holds]
    let mut ww_server = ws_server(link_config(), &conn, TokioClock::new(), &mut buffers)
        .with_lifecycle(holds);
    // --8<-- [end:serve_holds]
    serve!(ww_server, server, stop)
}
