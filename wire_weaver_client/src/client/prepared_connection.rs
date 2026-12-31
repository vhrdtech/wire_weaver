use std::collections::VecDeque;
use std::{any::Any, marker::PhantomData};

use crate::blocking::off_runtime;
#[cfg(feature = "hub")]
use crate::client::arming::tell::{ConnectedOnce, HubLink};
use crate::client::introspect::ApiOf;
use crate::client::mount_tags::MountFacts;
use crate::compat::{ApiCompat, ApiMatch};
use crate::config::InterfaceKind;
use crate::event_loop::command::EventLoopExitReason;
use crate::event_loop::commander::{DeviceFacts, WeakCommander, current_thread_runtime};
use crate::event_loop::transport::Selected;
use crate::learned;
use crate::{
    Backoff, Commander, ConnectionEvent, ConnectionState, GapReason, RetryNow, Route, WwClient,
    config::{ClientConfig, IntrospectBundle, ValidatedConfig},
    device_info::DeviceApiInfo,
    event_loop::command::{Command, EventLoopResidual},
};
use anyhow::{Error, Result};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
// tokio's clock: a test on the paused clock moves the keeper's backoff and give-up times
use crate::rt::Instant;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{Instrument, debug, debug_span, info, warn};

/// Names of the `tracing` spans a connect opens, at debug level, one per step: a subscriber that times them sees where
/// a connect's time goes (`ww_connect_cli`, `connect_bench`).
pub mod spans {
    /// The whole connect, [PreparedConnection::connect](super::PreparedConnection::connect) or `connect_blocking()`.
    pub const CONNECT: &str = "ww_connect";
    /// The config is checked and the client's own introspection data prepared.
    pub const VALIDATE: &str = "ww_connect_validate";
    /// The transport finds the device and starts the event loop; holds [SCAN] and [ROUTE].
    pub const SELECT: &str = "ww_connect_select";
    /// Within [SELECT]: the USB devices or debug probes are listed and the one the config means is found.
    pub const SCAN: &str = "ww_connect_scan";
    /// Within [SELECT]: the ww hub is asked whether the connection goes through it (USB, the `hub` feature).
    pub const ROUTE: &str = "ww_connect_route";
    /// From the connect command to the event loop until the link is up and the device's API version known; holds
    /// [OPEN] and [HANDSHAKE].
    pub const LINK: &str = "ww_connect_link";
    /// The event loop opens the medium (USB: open and claim the interface).
    pub const OPEN: &str = "ww_connect_open";
    /// From the medium opened until the link is up: link setup with the version check.
    pub const HANDSHAKE: &str = "ww_connect_handshake";
    /// The device's API is learned: introspection data unless the client has it, global paths, the API match.
    pub const LEARN: &str = "ww_connect_learn";
    /// Within [LEARN]: the device's introspection data from the cache or the device.
    pub const INTROSPECT: &str = "ww_connect_introspect";
}

pub struct PreparedConnection<T> {
    config: ClientConfig,
    _phantom: PhantomData<T>,
}

impl<T: WwClient> PreparedConnection<T> {
    pub fn new(config: ClientConfig) -> Self {
        Self {
            config,
            _phantom: PhantomData,
        }
    }

    /// What this connects to. [ClientConfig::matches] on the devices of `list_all_usb_devices` finds the ones it can
    /// choose from, without opening any.
    pub fn client_config(&self) -> &ClientConfig {
        &self.config
    }

    pub async fn connect(self) -> Result<T> {
        self.connect_with(vec![]).await
    }

    /// Connects going on with another program's live link (CLT-44, the ww hub adopting a direct holder's link): no
    /// link setup, the link is up as soon as the device is open. The config must name the same device.
    /// Answers to the other program's requests in flight go to `sink` from the first frame read on.
    pub async fn adopt(
        self,
        adopted: crate::event_loop::command::Adopted,
        sink: Box<dyn crate::event_loop::command::ForwardSink>,
    ) -> Result<T> {
        self.connect_with(vec![
            Command::ForwardSink { sink },
            Command::Adopt {
                adopted: Box::new(adopted),
            },
        ])
        .await
    }

    async fn connect_with(self, first: Vec<Command>) -> Result<T> {
        self.connect_steps(first)
            .instrument(debug_span!(spans::CONNECT))
            .await
    }

    async fn connect_steps(self, first: Vec<Command>) -> Result<T> {
        let (prepared, span) = (self.config.named_for_bus(), debug_span!(spans::VALIDATE));
        let config = off_runtime(move || span.in_scope(|| prepared.validate())).await?;
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(config.cmd_queue_size);
        for cmd in first {
            // queued: the event loop takes them before the Connect
            cmd_tx
                .try_send(cmd)
                .map_err(|_| crate::Error::EventLoopNotRunning)?;
        }
        let route = Arc::new(watch::channel(false).0);
        let mut channel = Channel::new(cmd_rx).with_route(route.clone());
        let attempt = connect_to(&config, &cmd_tx, &mut channel).await;
        let device_api_info = attempt.result?;
        let residual_rx = channel.running();
        let reconnect = Reconnect::new(
            config.clone(),
            residual_rx,
            route,
            attempt.address,
            attempt.key.clone(),
        );
        let supervise = config.hub_reconnect.is_some();
        #[cfg(feature = "clock_sync")]
        let clock = ClockStart::new(&config, attempt.key, reconnect.via_hub.clone());
        let mut commander = create_commander(config, cmd_tx, device_api_info)
            .instrument(debug_span!(spans::LEARN))
            .await?;
        if supervise {
            reconnect.supervise(&commander);
        }
        commander.set_reconnect(reconnect);
        #[cfg(feature = "clock_sync")]
        clock.start(&mut commander);
        Ok(T::try_from_cmd(commander)?)
    }

    pub fn connect_blocking(self) -> Result<T> {
        debug_span!(spans::CONNECT).in_scope(|| self.connect_blocking_steps())
    }

    fn connect_blocking_steps(self) -> Result<T> {
        crate::rt::can_block()?;
        let validated =
            debug_span!(spans::VALIDATE).in_scope(|| self.config.named_for_bus().validate())?;
        let config = validated.with_urls_resolved().unwrap_or(validated);
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(config.cmd_queue_size);
        let mut cmd_rx = Some(cmd_rx);
        let mut unmatched = vec![];

        for iface_kind in check_interfaces(&config)? {
            let select = debug_span!(spans::SELECT).entered();
            let selected = match iface_kind {
                #[cfg(feature = "usb")]
                InterfaceKind::Usb => crate::usb::try_connect_blocking(&config, &mut cmd_rx)?,
                #[cfg(not(feature = "usb"))]
                InterfaceKind::Usb => continue,
                InterfaceKind::InProcess => try_select_in_process(&config, &mut cmd_rx)?,
                InterfaceKind::Rtt => try_select_rtt(&config, &mut cmd_rx)?,
                InterfaceKind::WebSocket => try_select_ws(&config, &mut cmd_rx)?,
                InterfaceKind::Udp => try_select_udp(&config, &mut cmd_rx)?,
                InterfaceKind::Uart => try_select_uart(&config, &mut cmd_rx)?,
                InterfaceKind::Can => try_select_can_blocking(&config, &mut cmd_rx)?,
                InterfaceKind::Ipc => {
                    // the tunnel is opened before the event loop runs (CLT-40), on the runtime the event loop runs
                    // on, which a multi-thread one drives while this thread waits
                    crate::rt::block_on(
                        "a local socket (the ww hub, IPC)",
                        try_select_local_socket(&config, &mut cmd_rx, false),
                    )?
                }
                InterfaceKind::ByteStream => {
                    // the stream is opened before the event loop runs, on the runtime the event loop runs on
                    crate::rt::block_on(
                        "a byte stream (TCP, command, stream)",
                        try_select_byte_stream(&config, &mut cmd_rx),
                    )?
                }
            };
            drop(select);
            match selected {
                Selected::Device {
                    handle,
                    info,
                    via_hub,
                } => {
                    let key = device_key(&iface_kind, &info, &config);
                    note_hub(&config, &*handle, via_hub, None);
                    let device_api_info = debug_span!(spans::LINK)
                        .in_scope(|| {
                            try_connect_blocking(&cmd_tx, handle, &info.to_string(), &config)
                        })
                        .map_err(|e| connect_failed(info, e))?;
                    // for the levels it arms; a direct link has no hub to tell
                    #[cfg(feature = "hub")]
                    let hub_link = via_hub.then(|| {
                        HubLink::Once(Arc::new(ConnectedOnce {
                            config: config.clone(),
                            key: key.clone(),
                        }))
                    });
                    #[cfg(feature = "clock_sync")]
                    let clock = ClockStart::new(&config, key, watch::channel(via_hub).1);
                    #[cfg(not(any(feature = "clock_sync", feature = "hub")))]
                    let _ = (key, via_hub);
                    #[allow(
                        unused_mut,
                        reason = "mutated only with the `clock_sync` and `hub` features"
                    )]
                    let mut commander = debug_span!(spans::LEARN)
                        .in_scope(|| create_commander_blocking(config, cmd_tx, device_api_info))?;
                    #[cfg(feature = "hub")]
                    if let Some(link) = hub_link {
                        commander.set_hub_link(link);
                    }
                    #[cfg(feature = "clock_sync")]
                    clock.start(&mut commander);
                    return Ok(T::try_from_cmd(commander)?);
                }
                Selected::NotFound { unmatched: u } => unmatched.extend(u),
            }
        }

        Err(not_found(&config, unmatched))
    }

    /// Makes the client at once and connects in the background, again whenever the link goes (CLT-75): for a device
    /// that comes up later, or a link that drops and comes back (a phone on Wi-Fi, a device that reboots). Each
    /// attempt races the config's addresses ([ClientConfig::websocket_urls], CLT-80), the first to open wins;
    /// between attempts the client waits as [ClientConfig::keep_trying] says. Until it is connected, calls fail at
    /// once with [Error::Disconnected](crate::Error::Disconnected), and so do calls in flight when the link goes:
    /// none is sent again by itself. After each reconnect, counted and reliable streams, observed levels and sinks go
    /// on ([Commander::resume_streams]). [Commander::connection_events] and [Commander::connection_state] tell the
    /// app; `disconnect()` stops trying.
    ///
    /// Until the first connect the client assumes the device runs its own API (the first wire line of a client that
    /// speaks several); the first connect learns the device's API as `connect()` does. A device on another wire line,
    /// then or on a later reconnect, ends the trying with [ConnectionEvent::GaveUp](crate::ConnectionEvent::GaveUp):
    /// make a new client for it. Another revision of the API on the same line is learned again (CLT-81), and only
    /// what still holds on it resumes, see [Commander::reconnect]. Runs on the caller's tokio runtime. It loads the
    /// client's own API (a learned record, else snapshots) on the caller's thread: called from an async task, that
    /// thread's other tasks wait meanwhile (CLT-105).
    pub fn connect_keep_trying(self) -> Result<T> {
        if crate::rt::can_spawn().is_err() {
            return Err(anyhow::anyhow!(
                "connect_keep_trying() runs on a tokio runtime"
            ));
        }
        let config = self.config.named_for_bus().validate()?;
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(config.cmd_queue_size);
        let expected = expected_device(&config);
        let mut commander = create_commander_inner(config.clone(), cmd_tx, expected)?;
        commander.resolve_api_match()?;
        commander.expect_learned();
        let mut config = config;
        config.keeps_trying = true;
        let (reconnect, keeper) = Reconnect::keep_trying(config.clone(), cmd_rx);
        #[cfg(feature = "clock_sync")]
        if let Some(clock) =
            ClockStart::new(&config, None, reconnect.via_hub.clone()).prepare(&mut commander)
        {
            _ = reconnect.ctl.send(Ctl::Clock(Box::new(clock)));
        }
        reconnect.supervise(&commander);
        // not before: without a Commander to connect, its first attempt would be its last
        crate::rt::spawn(keeper);
        commander.set_reconnect(reconnect);
        Ok(T::try_from_cmd(commander)?)
    }
}

/// What a keep-trying connection's client expects before its first connect (CLT-75): a device running the client's
/// own API, nothing known for a dynamic client.
fn expected_device(config: &ValidatedConfig) -> DeviceApiInfo {
    let mut info = DeviceApiInfo::empty();
    if !config.client_version.is_dynamic() {
        info.user_api_version = config.client_version.version.clone();
        info.user_api_wire = config.client_version.wire;
        if let Some(bundle) = &config.introspect_client {
            info.user_api_hash = bundle.api_hash.clone();
        }
    }
    info
}

/// What a new connection's own clock steering needs (CLT-46), taken from its config before the Commander is made.
#[cfg(feature = "clock_sync")]
struct ClockStart {
    options: Option<crate::clock_sync::Options>,
    meta: Option<Box<ww_link::ClientMetaOwned>>,
    key: Option<String>,
    via_hub: watch::Receiver<bool>,
}

#[cfg(feature = "clock_sync")]
impl ClockStart {
    fn new(config: &ValidatedConfig, key: Option<String>, via_hub: watch::Receiver<bool>) -> Self {
        ClockStart {
            options: config.clock_sync.clone(),
            meta: config.client_meta.clone(),
            key,
            via_hub,
        }
    }

    /// Prepares the steering of a keep-trying connection (CLT-75), which [PendingClock::run] starts on its first
    /// connect: `None` when the config has it off.
    fn prepare(self, commander: &mut Commander) -> Option<PendingClock> {
        self.options.as_ref()?;
        let senders = commander.prepare_clock_sync()?;
        Some(PendingClock {
            start: self,
            senders,
        })
    }

    /// Starts the steering on `commander` when the config has it on.
    fn start(self, commander: &mut Commander) {
        let Some(options) = self.options else {
            return;
        };
        let bundle = commander.device_introspect().map(|b| b.api_bundle.clone());
        commander.start_clock_sync(crate::clock_sync::Start {
            options,
            bundle,
            key: self.key,
            meta: self.meta,
            via_hub: self.via_hub,
        });
    }
}

/// The clock steering of a keep-trying connection, waiting for its first connect (CLT-75).
#[cfg(feature = "clock_sync")]
struct PendingClock {
    start: ClockStart,
    senders: crate::clock_sync::auto::Senders,
}

#[cfg(feature = "clock_sync")]
impl PendingClock {
    /// Starts the steering, now that `commander` knows the device's API.
    fn run(self, commander: &Commander) {
        let Some(options) = self.start.options else {
            return;
        };
        let bundle = commander.device_introspect().map(|b| b.api_bundle.clone());
        commander.run_clock_sync(
            self.senders,
            crate::clock_sync::Start {
                options,
                bundle,
                key: self.start.key,
                meta: self.start.meta,
                via_hub: self.start.via_hub,
            },
        );
    }
}

/// What a connection attempt left behind, see [connect_to]; its command channel is in the [Channel] it was given.
pub(crate) struct Attempt {
    /// The device's API, or why the attempt failed.
    pub(crate) result: Result<DeviceApiInfo>,
    /// The device's key as the holders registry and the hub name it (`usb:..`, `rtt:..`, `ipc:..`, `usbsim:..`),
    /// `None` on other transports
    pub(crate) key: Option<String>,
    /// Where the device was reached, as [DeviceInfo::location](crate::DeviceInfo::location) names it: the address
    /// that won the race of several (CLT-80); empty when nothing was selected
    pub(crate) address: String,
    /// The address that won a race of several, as the config names it, connected or not: one that failed link
    /// setup is left out of the next race
    opened: Option<String>,
}

impl Attempt {
    fn failed(e: Error) -> Self {
        Attempt {
            result: Err(e),
            key: None,
            address: String::new(),
            opened: None,
        }
    }
}

/// The key of a device `kind` selected (see [Attempt::key]).
fn device_key(
    kind: &InterfaceKind,
    info: &crate::DeviceInfo,
    config: &ValidatedConfig,
) -> Option<String> {
    use crate::config::ConfigPiece;
    match kind {
        InterfaceKind::Usb => crate::hub::key_of(info),
        #[cfg(feature = "local_socket")]
        InterfaceKind::Ipc => crate::local_socket::hub_key(config),
        InterfaceKind::Rtt => {
            let chip = config.pieces.iter().rev().find_map(|p| match p {
                ConfigPiece::Rtt { target, .. } => Some(target.as_str()),
                _ => None,
            })?;
            Some(crate::holders::key_for(crate::holders::DeviceRef::Rtt {
                probe_serial: info.serials.first().map(String::as_str).unwrap_or(""),
                chip,
            }))
        }
        InterfaceKind::Can => config.pieces.iter().rev().find_map(|p| match p {
            ConfigPiece::Can { bus, node } => Some(format!("can:{bus}:{}", node.get())),
            _ => None,
        }),
        _ => None,
    }
}

/// The command channel of a Commander through a connection attempt ([connect_to]), kept by the caller: an attempt
/// dropped half way (cancelled, CLT-75) loses nothing, [Self::stop] takes the channel back from wherever it is. A
/// connected attempt leaves the running loop's residual here ([Self::running]); keeping it is what makes
/// [Commander::reconnect] possible.
pub(crate) struct Channel {
    /// The channel, while no event loop has it
    cmd_rx: Option<mpsc::Receiver<Command>>,
    /// For the event loop started on the channel, not queued yet: its [Command::GlobalPaths],
    /// [Command::DetailRenderers] and [Command::Connect]
    unsent: VecDeque<Command>,
    /// The residual of the event loop started on the channel, with the channel, once it exits
    residual: Option<oneshot::Receiver<EventLoopResidual>>,
    /// The connection's route, set by each attempt and given to its event loop ([Command::Route])
    route: Option<Arc<watch::Sender<bool>>>,
}

impl Channel {
    pub(crate) fn new(cmd_rx: mpsc::Receiver<Command>) -> Self {
        Channel {
            cmd_rx: Some(cmd_rx),
            unsent: VecDeque::new(),
            residual: None,
            route: None,
        }
    }

    /// Attempts on this channel tell `route` whether their link goes through the hub.
    fn with_route(mut self, route: Arc<watch::Sender<bool>>) -> Self {
        self.route = Some(route);
        self
    }

    /// The residual of the loop a connected attempt left running.
    ///
    /// # Panics
    /// When the attempt didn't connect.
    fn running(&mut self) -> oneshot::Receiver<EventLoopResidual> {
        assert!(
            self.unsent.is_empty(),
            "a connected attempt queued its Connect"
        );
        self.residual
            .take()
            .expect("a connected attempt's event loop runs")
    }

    /// Where the channel is after a failed attempt, for the [Keeper].
    fn into_keeping(self) -> Keeping {
        match (self.cmd_rx, self.residual) {
            (Some(cmd_rx), _) => Keeping::Stopped(cmd_rx),
            (None, Some(residual)) => Keeping::Running(residual),
            (None, None) => Keeping::Lost,
        }
    }

    /// Queues the started loop's commands, each once there is room: cancel-safe, a command not queued stays here.
    async fn send_unsent(&mut self, cmd_tx: &mpsc::Sender<Command>) -> Result<(), crate::Error> {
        while !self.unsent.is_empty() {
            let permit = cmd_tx
                .reserve()
                .await
                .map_err(|_| crate::Error::EventLoopNotRunning)?;
            if let Some(cmd) = self.unsent.pop_front() {
                permit.send(cmd);
            }
        }
        Ok(())
    }

    /// Waits for the started loop to exit and takes the channel back: false when it is gone (the loop exited without
    /// it). Cancel-safe.
    async fn back(&mut self) -> bool {
        if let Some(residual) = &mut self.residual {
            let exited = residual.await;
            self.residual = None;
            if let Ok(exited) = exited {
                self.cmd_rx = Some(exited.cmd_rx);
            }
        }
        self.cmd_rx.is_some()
    }

    /// Stops what an attempt dropped half way started and takes the channel back: the started loop gets its
    /// unsent commands, then [Command::StopAttempt], and exits with the channel. `None`: the channel is gone.
    pub(crate) async fn stop(
        mut self,
        cmd_tx: &mpsc::Sender<Command>,
    ) -> Option<mpsc::Receiver<Command>> {
        if self.residual.is_some() {
            let stopping = match self.send_unsent(cmd_tx).await {
                Ok(()) => cmd_tx.send(Command::StopAttempt).await.is_ok(),
                Err(_) => false,
            };
            if !stopping {
                debug!("the event loop is gone before it was stopped");
            }
            self.back().await;
        }
        self.cmd_rx
    }
}

/// Connects as [connect_one] does, which races the config's addresses (CLT-80): when the address that opened first
/// fails link setup, the command channel comes back and the others race again. The error of the last race names
/// every failure. Cancel-safe: `channel` has what a dropped attempt started.
pub(crate) async fn connect_to(
    config: &ValidatedConfig,
    cmd_tx: &mpsc::Sender<Command>,
    channel: &mut Channel,
) -> Attempt {
    // a URL source is asked again at each attempt: a server that moved is found at its new address (CLT-82)
    let mut config = match config.with_urls_resolved() {
        Some(resolved) => std::borrow::Cow::Owned(resolved),
        None => std::borrow::Cow::Borrowed(config),
    };
    let mut failed = Vec::new();
    loop {
        let mut attempt = connect_one(&config, cmd_tx, channel).await;
        let Err(e) = &attempt.result else {
            return attempt;
        };
        let rest = attempt
            .opened
            .as_deref()
            .and_then(|address| config.without_address(address));
        failed.push(format!("{e:#}"));
        // the loop gives the channel back before the rest race on it
        let Some(rest) = rest.filter(|_| failed.len() < RACES_MAX) else {
            if failed.len() > 1 {
                attempt.result = Err(anyhow::anyhow!("{}", failed.join("; ")));
            }
            return attempt;
        };
        if !channel.back().await {
            return attempt;
        }
        debug!(
            "{} failed link setup, racing the other addresses",
            attempt.address
        );
        config = std::borrow::Cow::Owned(rest);
    }
}

/// Races one [connect_to] runs at most: each leaves out an address, a config holds a few.
const RACES_MAX: usize = 64;

/// Selects a device with the transports of `config` (in order), starts an event loop on `channel` for it and
/// connects. The channel is taken when a transport found a device; the loop's residual stays in `channel`.
async fn connect_one(
    config: &ValidatedConfig,
    cmd_tx: &mpsc::Sender<Command>,
    channel: &mut Channel,
) -> Attempt {
    let cmd_rx = &mut channel.cmd_rx;
    let mut unmatched = vec![];
    let kinds = match check_interfaces(config) {
        Ok(kinds) => kinds,
        Err(e) => return Attempt::failed(e),
    };
    for iface_kind in kinds {
        let selected = async {
            match iface_kind {
                #[cfg(feature = "usb")]
                InterfaceKind::Usb => crate::usb::try_connect(config, cmd_rx).await,
                #[cfg(not(feature = "usb"))]
                InterfaceKind::Usb => Ok(Selected::NotFound { unmatched: vec![] }),
                InterfaceKind::InProcess => try_select_in_process(config, cmd_rx),
                InterfaceKind::Rtt => try_select_rtt_routed(config, cmd_rx).await,
                InterfaceKind::WebSocket => try_select_ws(config, cmd_rx),
                InterfaceKind::Udp => try_select_udp(config, cmd_rx),
                InterfaceKind::Uart => try_select_uart(config, cmd_rx),
                InterfaceKind::Can => try_select_can(config, cmd_rx).await,
                InterfaceKind::Ipc => try_select_local_socket(config, cmd_rx, true).await,
                InterfaceKind::ByteStream => try_select_byte_stream(config, cmd_rx).await,
            }
        }
        .instrument(debug_span!(spans::SELECT))
        .await;
        match selected {
            Ok(Selected::Device {
                mut handle,
                mut info,
                via_hub,
            }) => {
                let race = handle
                    .downcast_mut::<crate::event_loop::transport::Candidates>()
                    .map(crate::event_loop::transport::Candidates::watch);
                // a link through the hub that goes is reconnected by the keeper, its streams wait for it (CLT-40), as
                // does every link of a keep-trying connection (CLT-75)
                let keep = config.keeps_trying || (via_hub && config.hub_reconnect.is_some());
                // before the event loop runs, which moves it on a live handover; a failed attempt leaves it as it was
                let route_before = channel.route.as_ref().map(|r| r.send_replace(via_hub));
                let key = device_key(&iface_kind, &info, config);
                note_hub(
                    config,
                    &*handle,
                    via_hub,
                    channel.route.as_ref().map(|r| r.subscribe()),
                );
                let result = try_connect(cmd_tx, handle, &info.to_string(), config, channel, keep)
                    .instrument(debug_span!(spans::LINK))
                    .await;
                // the race told its winner before link setup started
                let won = race.and_then(|(entries, mut opened)| {
                    opened
                        .try_recv()
                        .ok()
                        .and_then(|i| entries.into_iter().nth(i))
                });
                if let Some(won) = &won {
                    info.location.clone_from(&won.location);
                }
                let address = info.location.clone();
                if let (Err(_), Some(route), Some(before)) = (&result, &channel.route, route_before)
                {
                    route.send_replace(before);
                }
                return Attempt {
                    result: result.map_err(|e| connect_failed(info, e)),
                    key,
                    address,
                    opened: won.map(|w| w.address),
                };
            }
            Ok(Selected::NotFound { unmatched: u }) => unmatched.extend(u),
            Err(e) => return Attempt::failed(e),
        }
    }
    Attempt::failed(not_found(config, unmatched))
}

/// Notes the version of the ww hub that the link on `handle` goes through, if any, before the event loop takes it; a
/// live move changes `route`.
fn note_hub(
    config: &ValidatedConfig,
    handle: &(dyn Any + Send),
    via_hub: bool,
    route: Option<watch::Receiver<bool>>,
) {
    #[cfg(feature = "byte_stream")]
    let version = handle
        .downcast_ref::<crate::byte_stream::Tunnel>()
        .filter(|_| via_hub)
        .map(|tunnel| tunnel.hub_version.clone());
    #[cfg(not(feature = "byte_stream"))]
    let version = {
        _ = (handle, via_hub);
        None
    };
    config.through_hub.set(version, route);
}

/// What [Commander::reconnect] needs: the configuration the Commander was connected with, and the keeper of the
/// event loop's command channel ([Keeper]).
pub(crate) struct Reconnect {
    config: ValidatedConfig,
    ctl: mpsc::UnboundedSender<Ctl>,
    /// [Commander::connection_events]
    pub(crate) events: broadcast::Sender<ConnectionEvent>,
    /// [Commander::connection_state]
    pub(crate) state: watch::Receiver<ConnectionState>,
    /// The link (the last one, while none runs) goes through the ww hub; changes with a reconnect or a live move
    #[cfg_attr(
        not(feature = "clock_sync"),
        allow(dead_code, reason = "only used with the `clock_sync` feature")
    )]
    pub(crate) via_hub: watch::Receiver<bool>,
    /// The sender of [Self::via_hub], for the event loops of reconnects asked for by hand
    route: Arc<watch::Sender<bool>>,
    /// The device's key (see [Attempt::key]) as of the last connect
    key: watch::Receiver<Option<String>>,
    /// [Keeper::supervised]
    supervised: Arc<OnceLock<WeakCommander>>,
}

/// From [Reconnect] to its [Keeper].
enum Ctl {
    /// Hand the command channel over for a connection attempt, if no event loop runs on it
    Take(oneshot::Sender<Result<mpsc::Receiver<Command>, crate::Error>>),
    /// The attempt started an event loop on the channel, its residual comes through this receiver; `connected` names
    /// the address and the device's key when it connected
    Running {
        residual: oneshot::Receiver<EventLoopResidual>,
        connected: Option<(String, Option<String>)>,
    },
    /// The attempt failed before an event loop took the channel: here it is back
    Back(mpsc::Receiver<Command>),
    /// The attempt failed after it took the command channel: nothing to connect on any more
    Lost,
    /// The clock steering a keep-trying connection starts on its first connect
    #[cfg(feature = "clock_sync")]
    Clock(Box<PendingClock>),
    /// [Keeper::supervised] is set
    Supervised,
    /// [Commander::retry_now]: hurry, by where the connection is
    RetryNow(oneshot::Sender<RetryNow>),
}

/// What ends a [Keeper]'s attempt before it is done.
enum Interrupt {
    /// Every [Reconnect] is gone: nobody waits for the attempt
    Closed,
    /// [Ctl::RetryNow]: a new attempt starts at once
    Retry(oneshot::Sender<RetryNow>),
}

/// Where the command channel is, as the [Keeper] sees it.
enum Keeping {
    /// An event loop runs on it, its residual (with the channel) comes when it exits
    Running(oneshot::Receiver<EventLoopResidual>),
    /// No loop: commands are answered right away (CLT-36)
    Stopped(mpsc::Receiver<Command>),
    /// A reconnect has it
    Taken,
    Lost,
}

/// A link that went and is being reconnected (CLT-40), or a keep-trying connection's first connect (CLT-75).
struct Gap {
    since: Instant,
    attempts: u32,
    next_at: Instant,
    /// The wait after the next failed attempt
    backoff: Duration,
    /// Without a link until then: give up; `None`: never. Moved on while the device is lent.
    give_up_at: Option<Instant>,
    /// The link was moved (CLT-43, CLT-97): reached this way again, whatever the hub mode
    moving: Option<Route>,
}

impl Gap {
    fn new(backoff: Backoff, give_up: Option<Duration>) -> Self {
        let now = Instant::now();
        Gap {
            since: now,
            attempts: 0,
            // a hub that handed over needs a moment to have its socket in place, the others are tried at once
            next_at: now,
            backoff: backoff.first,
            give_up_at: give_up.map(|g| now + g),
            moving: None,
        }
    }
}

impl Reconnect {
    /// Starts the [Keeper] for the event loop whose residual comes through `residual`, connected at `address`.
    fn new(
        config: ValidatedConfig,
        residual: oneshot::Receiver<EventLoopResidual>,
        via_hub: Arc<watch::Sender<bool>>,
        address: String,
        key: Option<String>,
    ) -> Arc<Self> {
        let route = Route::via_hub(*via_hub.borrow());
        let (reconnect, keeper) = Self::with_keeper(
            config,
            Keeping::Running(residual),
            via_hub,
            (ConnectionState::Connected { address, route }, key),
            None,
        );
        crate::rt::spawn(keeper);
        reconnect
    }

    /// The [Keeper] of a keep-trying connection (CLT-75), which makes its first connect: to be spawned once the
    /// Commander it connects is known ([Self::supervise]).
    fn keep_trying(
        config: ValidatedConfig,
        cmd_rx: mpsc::Receiver<Command>,
    ) -> (Arc<Self>, impl Future<Output = ()> + use<>) {
        let gap = Gap::new(config.keep_trying.backoff, config.keep_trying.give_up);
        Self::with_keeper(
            config,
            Keeping::Stopped(cmd_rx),
            Arc::new(watch::channel(false).0),
            (ConnectionState::Connecting { attempt: 0 }, None),
            Some(gap),
        )
    }

    fn with_keeper(
        config: ValidatedConfig,
        keeping: Keeping,
        via_hub: Arc<watch::Sender<bool>>,
        (state, key): (ConnectionState, Option<String>),
        gap: Option<Gap>,
    ) -> (Arc<Self>, impl Future<Output = ()> + use<>) {
        let (ctl, ctl_rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(EVENTS_QUEUE_LEN);
        let via_hub_rx = via_hub.subscribe();
        let (state, state_rx) = watch::channel(state);
        let (key, key_rx) = watch::channel(key);
        let supervised = Arc::new(OnceLock::new());
        let keeper = Keeper {
            ctl: ctl_rx,
            config: config.clone(),
            events: events.clone(),
            state,
            supervised: supervised.clone(),
            route: Route::via_hub(*via_hub.borrow()),
            moved: via_hub.subscribe(),
            via_hub: via_hub.clone(),
            key,
            gap,
            gone_unsupervised: None,
            #[cfg(feature = "clock_sync")]
            clock: None,
        };
        let reconnect = Arc::new(Reconnect {
            config,
            ctl,
            events,
            state: state_rx,
            via_hub: via_hub_rx,
            route: via_hub,
            key: key_rx,
            supervised,
        });
        (reconnect, keeper.run(keeping))
    }

    /// The device's key as the hub names it, as of the last connect; `None` on transports without one.
    pub(crate) fn device_key(&self) -> Option<String> {
        self.key.borrow().clone()
    }

    /// From now on, a link that goes is connected again by the keeper, which resumes `commander`'s streams: a link
    /// through the hub (CLT-40, [ClientConfig::hub_reconnect]), any link of a keep-trying connection (CLT-75). Set in
    /// place, not only sent: a link that goes before the keeper's task ran once is reconnected too. Sent as well, for
    /// a keeper that saw the link go while the device was learned ([Keeper::gone_unsupervised]).
    fn supervise(&self, commander: &Commander) {
        commander.supervise_kept();
        _ = self.supervised.set(commander.downgrade());
        // after the Commander is set: a keeper that didn't find it hears of it here
        _ = self.ctl.send(Ctl::Supervised);
    }

    /// A link that goes is connected again by itself (the keeper has a Commander to resume, and a give-up time).
    pub(crate) fn reconnects(&self) -> bool {
        self.config.keeps_trying || self.config.hub_reconnect.is_some()
    }

    /// See [Commander::retry_now].
    pub(crate) async fn retry_now(&self) -> RetryNow {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.ctl.send(Ctl::RetryNow(reply_tx)).is_err() {
            return RetryNow::NotTrying;
        }
        reply_rx.await.unwrap_or(RetryNow::NotTrying)
    }

    /// The configuration the Commander was connected with, for [Commander::reconnect_as](crate::Commander::reconnect_as)
    /// to rebuild one of the device's new line (CLT-63).
    pub(crate) fn config(&self) -> &ValidatedConfig {
        &self.config
    }

    /// Connects again with the configuration of the first connection, on the command channel of the event loop that
    /// exited (after `disconnect()`, or a link that went down).
    pub(crate) async fn run(
        &self,
        cmd_tx: &mpsc::Sender<Command>,
    ) -> Result<DeviceApiInfo, crate::Error> {
        let lost =
            || crate::Error::User("the event loop is gone, connect with a new client".into());
        let (reply_tx, reply_rx) = oneshot::channel();
        self.ctl.send(Ctl::Take(reply_tx)).map_err(|_| lost())?;
        let cmd_rx = reply_rx.await.map_err(|_| lost())??;
        let mut channel = Channel::new(cmd_rx).with_route(self.route.clone());
        let Attempt {
            result,
            address,
            key,
            ..
        } = connect_to(&self.config, cmd_tx, &mut channel).await;
        let (next, answer) = match result {
            Ok(info) => (
                Ctl::Running {
                    residual: channel.running(),
                    connected: Some((address, key)),
                },
                Ok(info),
            ),
            Err(e) => {
                let next = match channel.into_keeping() {
                    Keeping::Stopped(cmd_rx) => Ctl::Back(cmd_rx),
                    Keeping::Running(residual) => Ctl::Running {
                        residual,
                        connected: None,
                    },
                    Keeping::Taken | Keeping::Lost => Ctl::Lost,
                };
                (next, Err(crate::Error::Other(format!("{e:#}"))))
            }
        };
        _ = self.ctl.send(next);
        answer
    }
}

/// Events a [Commander::connection_events] receiver may lag behind before it misses some.
const EVENTS_QUEUE_LEN: usize = 64;

/// Keeps the command channel of a Commander between event loops: while none runs, every command is answered at once
/// ([Command::fail_detached]: calls fail with [Error::Disconnected](crate::Error::Disconnected), CLT-36) instead of
/// waiting in the channel for a reconnect that may never come; a reconnect takes the channel and gives it back.
/// Supervising, it connects again by itself, with backoff, and resumes the Commander's streams: when a link through
/// the hub goes (CLT-40), a direct link this program handed to the hub (CLT-43), and every link of a keep-trying
/// connection, whose first connect it makes too (CLT-75). Tells the app through [Reconnect::events] and
/// [Reconnect::state]. Ends when the Commander and its clones are gone.
struct Keeper {
    ctl: mpsc::UnboundedReceiver<Ctl>,
    config: ValidatedConfig,
    events: broadcast::Sender<ConnectionEvent>,
    state: watch::Sender<ConnectionState>,
    /// Reconnect by itself when a link through the hub goes (CLT-40), or any link of a keep-trying connection
    /// (CLT-75), with this Commander's streams. Read when the loop exits: a message for it could still wait behind
    /// the exit in the keeper's `select!`.
    supervised: Arc<OnceLock<WeakCommander>>,
    /// The running (or last) event loop's link goes through the hub, see [Reconnect::via_hub]: set by each attempt,
    /// and by the event loop when a live handover moves the link
    via_hub: Arc<watch::Sender<bool>>,
    /// Sees the event loop move the link
    moved: watch::Receiver<bool>,
    /// The route last told in [ConnectionState::Connected]
    route: Route,
    /// [Reconnect::device_key]
    key: watch::Sender<Option<String>>,
    gap: Option<Gap>,
    /// Why the link went before [Self::supervised] was set, while the first connect still learned the device: the
    /// reconnect starts with [Ctl::Supervised]
    gone_unsupervised: Option<GapReason>,
    /// Started on a keep-trying connection's first connect
    #[cfg(feature = "clock_sync")]
    clock: Option<Box<PendingClock>>,
}

impl Keeper {
    async fn run(mut self, mut keeping: Keeping) {
        loop {
            keeping = match keeping {
                Keeping::Running(mut residual) => tokio::select! {
                    // first: a loop that exited before a reconnect asks for the channel has given it back by then
                    biased;
                    r = &mut residual => match r {
                        Ok(residual) => {
                            self.exited(&residual.result);
                            Keeping::Stopped(residual.cmd_rx)
                        }
                        // the loop is gone without its channel
                        Err(_) => Keeping::Lost,
                    },
                    Ok(()) = self.moved.changed() => {
                        self.route_now();
                        Keeping::Running(residual)
                    },
                    c = self.ctl.recv() => match c {
                        Some(Ctl::Take(reply)) => {
                            _ = reply.send(Err(crate::Error::User(
                                "still connected (or the event loop is gone), disconnect().keep_streams() first".into(),
                            )));
                            Keeping::Running(residual)
                        }
                        Some(Ctl::RetryNow(reply)) => {
                            self.retry_now(true, reply);
                            Keeping::Running(residual)
                        }
                        Some(c) => {
                            self.setting(c);
                            Keeping::Running(residual)
                        }
                        None => return,
                    },
                },
                Keeping::Stopped(mut cmd_rx) => {
                    let next_at = self.gap.as_ref().map(|g| g.next_at);
                    tokio::select! {
                        biased;
                        c = self.ctl.recv() => match c {
                            Some(Ctl::Take(reply)) if self.gap.is_some() => {
                                _ = reply.send(Err(crate::Error::User(
                                    "reconnecting by itself (through the ww hub, or a keep-trying connection)".into(),
                                )));
                                Keeping::Stopped(cmd_rx)
                            }
                            Some(Ctl::Take(reply)) => match reply.send(Ok(cmd_rx)) {
                                Ok(()) => Keeping::Taken,
                                Err(Ok(cmd_rx)) => Keeping::Stopped(cmd_rx),
                                Err(Err(_)) => unreachable!("sent Ok"),
                            },
                            Some(Ctl::RetryNow(reply)) => {
                                self.retry_now(false, reply);
                                Keeping::Stopped(cmd_rx)
                            }
                            Some(c) => {
                                self.setting(c);
                                Keeping::Stopped(cmd_rx)
                            }
                            None => return,
                        },
                        cmd = cmd_rx.recv() => match cmd {
                            Some(cmd) => {
                                self.detached(&cmd);
                                cmd.fail_detached();
                                Keeping::Stopped(cmd_rx)
                            }
                            // every Commander is gone
                            None => return,
                        },
                        _ = crate::rt::sleep_until(next_at.unwrap_or_else(Instant::now)), if next_at.is_some() => {
                            self.attempt(cmd_rx).await
                        }
                    }
                }
                Keeping::Taken => match self.ctl.recv().await {
                    Some(Ctl::Take(reply)) => {
                        _ = reply.send(Err(crate::Error::User(
                            "a reconnect is already under way".into(),
                        )));
                        Keeping::Taken
                    }
                    Some(Ctl::Running {
                        residual,
                        connected,
                    }) => {
                        if let Some((address, key)) = connected {
                            self.key.send_replace(key);
                            self.connected(address);
                        }
                        Keeping::Running(residual)
                    }
                    Some(Ctl::Back(cmd_rx)) => Keeping::Stopped(cmd_rx),
                    Some(Ctl::Lost) => Keeping::Lost,
                    // a reconnect asked for by hand is under way, this connection doesn't reconnect by itself
                    Some(Ctl::RetryNow(reply)) => {
                        _ = reply.send(RetryNow::NotTrying);
                        Keeping::Taken
                    }
                    Some(c) => {
                        self.setting(c);
                        Keeping::Taken
                    }
                    None => return,
                },
                Keeping::Lost => match self.ctl.recv().await {
                    Some(Ctl::Take(reply)) => {
                        _ = reply.send(Err(crate::Error::User(
                            "the event loop is gone, connect with a new client".into(),
                        )));
                        Keeping::Lost
                    }
                    Some(Ctl::RetryNow(reply)) => {
                        _ = reply.send(RetryNow::NotTrying);
                        Keeping::Lost
                    }
                    Some(_) => Keeping::Lost,
                    None => return,
                },
            };
        }
    }

    /// A [Ctl] that sets what the keeper works with, in any state.
    fn setting(&mut self, c: Ctl) {
        match c {
            #[cfg(feature = "clock_sync")]
            Ctl::Clock(clock) => self.clock = Some(clock),
            Ctl::Supervised => {
                if let Some(reason) = self.gone_unsupervised.take() {
                    self.link_went(reason);
                }
            }
            _ => {}
        }
    }

    /// How long a gap may last before the keeper gives up: `None` when this connection doesn't reconnect by itself,
    /// `Some(None)` for never.
    fn give_up_after(&self) -> Option<Option<Duration>> {
        if self.config.keeps_trying {
            Some(self.config.keep_trying.give_up)
        } else {
            self.config.hub_reconnect.map(Some)
        }
    }

    fn backoff(&self) -> Backoff {
        if self.config.keeps_trying {
            self.config.keep_trying.backoff
        } else {
            Backoff::HUB
        }
    }

    /// The event loop exited with `result`: a link that went (not a disconnect asked for) is a gap, reconnected by
    /// itself when supervised and through the hub, or on a keep-trying connection.
    fn exited(&mut self, result: &anyhow::Result<EventLoopExitReason>) {
        // no attempt that failed, after which what waits goes on waiting
        let was_up = matches!(*self.state.borrow(), ConnectionState::Connected { .. });
        let reason = match result {
            Ok(EventLoopExitReason::DisconnectFromDevice(reason)) => {
                GapReason::from_disconnect(*reason)
            }
            Ok(EventLoopExitReason::HandedToHub) => GapReason::HandedToHub,
            Err(e) => GapReason::from_error(e),
            Ok(asked) => {
                let is_asked = matches!(
                    asked,
                    EventLoopExitReason::DisconnectCommand
                        | EventLoopExitReason::DisconnectKeepStreamsCommand
                );
                let was_reconnecting = is_asked && self.gap.take().is_some();
                let keeps = matches!(asked, EventLoopExitReason::DisconnectKeepStreamsCommand);
                if !keeps && (was_up || was_reconnecting) {
                    self.end_waiting();
                }
                if self.gap.is_none() {
                    self.state.send_replace(ConnectionState::Disconnected);
                }
                return;
            }
        };
        if let Some(gap) = &mut self.gap {
            // an attempt's loop that failed, or a link that went again while its streams were resumed
            debug!("link went again ({reason}), reconnecting");
            if gap.next_at < Instant::now() {
                gap.next_at = Instant::now() + gap.backoff;
            }
            return;
        }
        self.link_went(reason);
    }

    /// The link that was up went: the gap starts when this connection reconnects by itself, else it is over.
    fn link_went(&mut self, reason: GapReason) {
        let was_up = matches!(*self.state.borrow(), ConnectionState::Connected { .. });
        let via_hub = *self.via_hub.borrow();
        // a direct link handed to the hub (CLT-43) goes on through it
        let reconnecting =
            (via_hub || reason == GapReason::HandedToHub || self.config.keeps_trying)
                && self.give_up_after().is_some()
                && !matches!(
                    reason,
                    GapReason::Disconnect(wire_weaver::DisconnectReason::IncompatibleVersion)
                );
        if reconnecting && self.supervised.get().is_none() {
            debug!("link went: {reason}, while the device is learned");
            self.gone_unsupervised = Some(reason);
            return;
        }
        info!(
            "link {}went: {reason}{}",
            if via_hub { "through the ww hub " } else { "" },
            if reconnecting { ", reconnecting" } else { "" }
        );
        if reconnecting && let Some(give_up) = self.give_up_after() {
            let mut gap = Gap::new(self.backoff(), give_up);
            gap.moving = moving_to(&reason);
            self.gap = Some(gap);
        } else if was_up {
            self.end_waiting();
        }
        self.state.send_replace(match self.gap {
            Some(_) => ConnectionState::Connecting { attempt: 0 },
            None => ConnectionState::Disconnected,
        });
        _ = self.events.send(ConnectionEvent::Disconnected {
            reason,
            reconnecting: self.gap.is_some(),
        });
    }

    /// No reconnect comes for what waits for one: a stream or sink whose reopen was under way as the link went.
    fn end_waiting(&self) {
        if let Some(commander) = self.supervised.get().and_then(|c| c.upgrade()) {
            commander.end_kept_streams();
        }
    }

    /// A command while no loop runs: a disconnect asked for ends a reconnect by itself.
    fn detached(&mut self, cmd: &Command) {
        let end_streams = match cmd {
            Command::DisconnectAndExit { .. } => true,
            Command::DisconnectKeepStreams { .. } => false,
            _ => return,
        };
        self.gone_unsupervised = None;
        if self.gap.take().is_some() {
            debug!("disconnect asked for while reconnecting: stopped");
            self.state.send_replace(ConnectionState::Disconnected);
            if end_streams {
                self.end_waiting();
            }
        }
    }

    /// One reconnect attempt, or a keep-trying connection's first connect.
    async fn attempt(&mut self, cmd_rx: mpsc::Receiver<Command>) -> Keeping {
        let Some(commander) = self.supervised.get().and_then(|c| c.upgrade()) else {
            // every Commander is gone, its streams with them
            self.gap = None;
            return Keeping::Stopped(cmd_rx);
        };
        let Some(gap) = &mut self.gap else {
            return Keeping::Stopped(cmd_rx);
        };
        gap.attempts += 1;
        let attempt = gap.attempts;
        let mut config = self.config.clone();
        // the device was in the hub: it is reached through a hub again, one is started if none runs; a device handed
        // to the hub is held there, a direct open would find it taken. One moved out of the hub is opened directly.
        config.hub_mode = {
            use crate::hub::HubMode;
            match (config.hub_mode, gap.moving) {
                (_, Some(Route::Direct)) => HubMode::Direct,
                (HubMode::Auto | HubMode::Direct, Some(Route::Hub)) => HubMode::Prefer,
                (HubMode::Auto, _) if !config.keeps_trying => HubMode::Prefer,
                (mode, _) => mode,
            }
        };
        self.state
            .send_replace(ConnectionState::Connecting { attempt });
        if config.keeps_trying {
            _ = self.events.send(ConnectionEvent::Connecting { attempt });
        }
        let mut channel = Channel::new(cmd_rx).with_route(self.via_hub.clone());
        let cmd_tx = commander.cmd_tx().clone();
        let interrupted = tokio::select! {
            // first: an attempt that is done counts
            biased;
            attempt = connect_to(&config, &cmd_tx, &mut channel) => Ok(attempt),
            interrupt = self.during_attempt() => Err(interrupt),
        };
        let Attempt {
            result,
            address,
            key,
            ..
        } = match interrupted {
            Ok(attempt) => attempt,
            Err(Interrupt::Closed) => {
                debug!("every handle is gone: the attempt under way stops");
                return match channel.stop(&cmd_tx).await {
                    Some(cmd_rx) => Keeping::Stopped(cmd_rx),
                    None => Keeping::Lost,
                };
            }
            Err(Interrupt::Retry(reply)) => {
                debug!("retry now: attempt {attempt} stopped, the next starts at once");
                let Some(cmd_rx) = channel.stop(&cmd_tx).await else {
                    _ = reply.send(RetryNow::NotTrying);
                    self.give_up(&commander, "the event loop is gone".into());
                    return Keeping::Lost;
                };
                self.hurry();
                _ = reply.send(RetryNow::Restarted);
                return Keeping::Stopped(cmd_rx);
            }
        };
        let e = match result {
            Ok(info) => {
                self.key.send_replace(key);
                return self
                    .link_up(&commander, info, address, channel.running())
                    .await;
            }
            Err(e) => e,
        };
        self.failed(&commander, e, channel.into_keeping())
    }

    /// Answers [Ctl] while an attempt is under way, until one interrupts it.
    async fn during_attempt(&mut self) -> Interrupt {
        loop {
            match self.ctl.recv().await {
                Some(Ctl::Take(reply)) => {
                    _ = reply.send(Err(crate::Error::User(
                        "reconnecting by itself (through the ww hub, or a keep-trying connection)"
                            .into(),
                    )));
                }
                Some(Ctl::RetryNow(reply)) => return Interrupt::Retry(reply),
                Some(c) => self.setting(c),
                None => return Interrupt::Closed,
            }
        }
    }

    /// The next attempt starts now, and waits the backoff's first time after it.
    fn hurry(&mut self) {
        let first = self.backoff().first;
        if let Some(gap) = &mut self.gap {
            gap.next_at = Instant::now();
            gap.backoff = first;
        }
    }

    /// Answers [Ctl::RetryNow] while no attempt is under way: `running` when an event loop runs on the channel.
    fn retry_now(&mut self, running: bool, reply: oneshot::Sender<RetryNow>) {
        let answer = if running {
            // a connection that reconnects by itself: a keep-trying one, one through the hub
            let supervised = self.config.keeps_trying || *self.via_hub.borrow();
            match self.supervised.get().and_then(|c| c.upgrade()) {
                Some(commander) if supervised => {
                    // a full queue: commands are going out already, and they find a dead medium as a ping would
                    _ = commander.cmd_tx().try_send(Command::Ping);
                    RetryNow::Pinged
                }
                _ => RetryNow::NotTrying,
            }
        } else if self.gap.is_some() {
            self.hurry();
            RetryNow::Attempting
        } else {
            RetryNow::NotTrying
        };
        debug!("retry now: {answer:?}");
        _ = reply.send(answer);
    }

    /// An attempt connected: the device is learned and the streams go on, unless the link, whose event loop has the
    /// channel until `residual`, goes again before that is done. Then the gap goes on, and so do the streams' waits.
    async fn link_up(
        &mut self,
        commander: &Commander,
        info: DeviceApiInfo,
        address: String,
        mut residual: oneshot::Receiver<EventLoopResidual>,
    ) -> Keeping {
        let up = async {
            if commander.has_learned() {
                self.reconnected(commander, info, address).await
            } else {
                self.first_connect(commander, info, address).await
            }
        };
        let came_up = tokio::select! {
            // first: once the loop is gone, nothing answers what is sent on the channel
            biased;
            gone = &mut residual => Err(gone),
            up = up => Ok(up),
        };
        let gone = match came_up {
            Ok(Ok(())) => return Keeping::Running(residual),
            Ok(Err(e)) => {
                debug!("the link went as it came up: {e}");
                self.exit_of(commander, residual, e).await
            }
            Err(gone) => gone,
        };
        let Ok(gone) = gone else {
            self.give_up(commander, "the event loop is gone".into());
            return Keeping::Lost;
        };
        let next = Keeping::Stopped(gone.cmd_rx);
        let reason = match gone.result {
            Ok(EventLoopExitReason::DisconnectFromDevice(reason)) => {
                GapReason::from_disconnect(reason)
            }
            Ok(EventLoopExitReason::HandedToHub) => GapReason::HandedToHub,
            Err(e) => GapReason::from_error(&e),
            asked @ Ok(_) => {
                self.exited(&asked);
                return next;
            }
        };
        let Some(gap) = &mut self.gap else {
            return next;
        };
        if matches!(
            reason,
            GapReason::Disconnect(wire_weaver::DisconnectReason::IncompatibleVersion)
        ) {
            self.give_up(commander, reason.to_string());
            return next;
        }
        gap.moving = moving_to(&reason).or(gap.moving);
        self.failed(
            commander,
            anyhow::anyhow!("the link went again: {reason}"),
            next,
        )
    }

    /// What the event loop left whose link went, by the error `e`: one that still runs is told to exit.
    async fn exit_of(
        &mut self,
        commander: &Commander,
        mut residual: oneshot::Receiver<EventLoopResidual>,
        e: crate::Error,
    ) -> Result<EventLoopResidual, oneshot::error::RecvError> {
        let leave = commander.disconnect();
        let exited = tokio::select! {
            biased;
            gone = &mut residual => Some(gone),
            _ = leave.keep_streams() => None,
        };
        let mut gone = match exited {
            Some(gone) => gone?,
            None => residual.await?,
        };
        if matches!(
            gone.result,
            Ok(EventLoopExitReason::DisconnectKeepStreamsCommand)
        ) {
            gone.result = Err(e.into());
        }
        // the loop may have gone before it took that command: nobody asked this connection to stop
        while let Ok(cmd) = gone.cmd_rx.try_recv() {
            if !matches!(cmd, Command::DisconnectKeepStreams { .. }) {
                self.detached(&cmd);
            }
            cmd.fail_detached();
        }
        Ok(gone)
    }

    /// An attempt connected again after a gap: the Commander's streams go on, on the same API or on another revision
    /// of it, which the Commander learns first (CLT-81). An error when the link went before that was learned.
    async fn reconnected(
        &mut self,
        commander: &Commander,
        info: DeviceApiInfo,
        address: String,
    ) -> Result<(), crate::Error> {
        commander.note_docs_updated(&info);
        if let Err(e) = learn_again(commander, info).await {
            if e.is_link_gone() {
                return Err(e);
            }
            // CLT-63: names both wire lines when the device changed line (a DFU); this loop has no `T` to pick a
            // client with, unlike Commander::reconnect_as, so it gives up here
            self.give_up(commander, e.to_string());
            _ = commander.disconnect().asynch().await;
            return Ok(());
        }
        commander.clear_const_cache();
        let resumed = match commander.resume_streams().await {
            Ok(n) => n,
            Err(e) if e.is_link_gone() => return Err(e),
            Err(e) => {
                warn!("resuming streams after a reconnect: {e}");
                0
            }
        };
        let Some(gap) = self.gap.take() else {
            return Ok(());
        };
        let (attempts, gap) = (gap.attempts, gap.since.elapsed());
        info!("reconnected to {address} after {gap:?}, {attempts} attempts, {resumed} resumed");
        let route = Route::via_hub(*self.via_hub.borrow());
        self.state
            .send_replace(ConnectionState::Connected { address, route });
        _ = self.events.send(ConnectionEvent::Reconnected {
            gap,
            attempts,
            resumed,
        });
        self.route_now();
        Ok(())
    }

    /// Connected at `address` without a gap (a reconnect asked for by hand).
    fn connected(&mut self, address: String) {
        let route = Route::via_hub(*self.via_hub.borrow());
        self.state
            .send_replace(ConnectionState::Connected { address, route });
        self.route_now();
    }

    /// Tells the route the link takes now when it differs from the one told before: in the state while connected,
    /// and as [ConnectionEvent::RouteChanged].
    fn route_now(&mut self) {
        let route = Route::via_hub(*self.moved.borrow_and_update());
        if route == self.route {
            return;
        }
        self.route = route;
        self.state.send_if_modified(|state| match state {
            ConnectionState::Connected { route: r, .. } => {
                *r = route;
                true
            }
            _ => false,
        });
        info!(
            "the link goes {} now",
            match route {
                Route::Direct => "directly to the device",
                Route::Hub => "through the ww hub",
            }
        );
        _ = self.events.send(ConnectionEvent::RouteChanged { route });
    }

    /// A keep-trying connection's first connect (CLT-75): the Commander learns the device's API, as `connect()`
    /// would, and every clone sees it.
    async fn first_connect(
        &mut self,
        commander: &Commander,
        info: DeviceApiInfo,
        address: String,
    ) -> Result<(), crate::Error> {
        let attempts = self.gap.as_ref().map_or(0, |g| g.attempts);
        if let Err(e) = learn_first(commander, info).await {
            if e.is_link_gone() {
                return Err(e);
            }
            self.give_up(commander, e.to_string());
            _ = commander.disconnect().asynch().await;
            return Ok(());
        }
        self.gap = None;
        #[cfg(feature = "clock_sync")]
        if let Some(clock) = self.clock.take() {
            clock.run(commander);
        }
        info!("connected to {address} after {attempts} attempts");
        let route = Route::via_hub(*self.via_hub.borrow());
        self.state.send_replace(ConnectionState::Connected {
            address: address.clone(),
            route,
        });
        self.route = route;
        self.moved.mark_unchanged();
        _ = self
            .events
            .send(ConnectionEvent::Connected { address, attempts });
        Ok(())
    }

    /// An attempt that failed with `e`: the next one after the backoff, or no more.
    fn failed(&mut self, commander: &Commander, e: Error, next: Keeping) -> Keeping {
        let backoff = self.backoff();
        let give_up = self.give_up_after().flatten();
        let Some(gap) = &mut self.gap else {
            return next;
        };
        let refused = e.downcast_ref::<crate::Error>();
        let now = Instant::now();
        let lent = refused.is_some_and(crate::Error::is_lent);
        let fatal = matches!(
            refused,
            Some(crate::Error::HubRefused { status: 3 | 4, .. })
        );
        if lent {
            // the device comes back: lent time doesn't count
            gap.give_up_at = give_up.map(|g| now + g);
        }
        if fatal || gap.give_up_at.is_some_and(|at| now >= at) || matches!(next, Keeping::Lost) {
            self.give_up(commander, format!("{e:#}"));
            return next;
        }
        let retry_in = gap.backoff;
        gap.next_at = now + retry_in;
        gap.backoff = backoff.after(gap.backoff);
        debug!(
            "connect attempt {} failed: {e:#}, next in {retry_in:?}",
            gap.attempts
        );
        _ = self.events.send(ConnectionEvent::AttemptFailed {
            attempt: gap.attempts,
            error: format!("{e:#}"),
            retry_in,
        });
        next
    }

    /// No more attempts: the waiting streams end.
    fn give_up(&mut self, commander: &Commander, error: String) {
        warn!("not reconnecting any more: {error}");
        self.gap = None;
        commander.end_kept_streams();
        self.state.send_replace(ConnectionState::Disconnected);
        _ = self.events.send(ConnectionEvent::GaveUp { error });
    }
}

/// How a link that went for this reason is reached again, when that changes.
fn moving_to(reason: &GapReason) -> Option<Route> {
    match reason {
        GapReason::HandedToHub => Some(Route::Hub),
        GapReason::MovedFromHub => Some(Route::Direct),
        _ => None,
    }
}

/// What a keep-trying connection's first connect (CLT-75) learns: the device's API, refused on another wire line
/// than the one the client was made for.
async fn learn_first(commander: &Commander, info: DeviceApiInfo) -> Result<(), crate::Error> {
    if other_line(&commander.facts().connected_device, &info) {
        return Err(commander.reconnected_elsewhere_error(info));
    }
    let facts = learn_facts(commander, info, LinkGone::Fails).await?;
    commander.publish_learned(facts).await
}

/// Both name their wire line, and the lines differ.
fn other_line(before: &DeviceApiInfo, now: &DeviceApiInfo) -> bool {
    matches!(
        (before.user_api_wire, now.user_api_wire),
        (Some(before), Some(now)) if !before.same_line(&now)
    )
}

/// What a reconnect learns of the device `info` describes, checked as a first connect's (CLT-81): nothing on the same
/// API, unless the download of its introspection data failed before (the link went), which is asked for again; on
/// another revision of it, its API again (introspection data unless the client has it, the global trait paths, the API
/// match), for every clone of `commander`, and kept streams, sinks and observers whose resource doesn't hold on it end.
/// Refuses another wire line ([crate::Error::ReconnectedOnAnotherLine], CLT-63) and a device whose
/// introspection data names another wire version than its hello ([crate::Error::HelloWireMismatch]).
pub(crate) async fn learn_again(
    commander: &Commander,
    info: DeviceApiInfo,
) -> Result<(), crate::Error> {
    let before = commander.facts();
    if info.user_api_hash.no_docs == before.connected_device.user_api_hash.no_docs {
        let unknown = before.device_introspect.is_none()
            && !before.no_introspection
            && !commander.traits_only;
        if unknown {
            let facts = learn_facts(commander, info, LinkGone::Fails).await?;
            commander.publish_learned(facts).await?;
        }
        return Ok(());
    }
    if other_line(&before.connected_device, &info) {
        return Err(commander.reconnected_elsewhere_error(info));
    }
    info!(
        "{}: the device's API changed (API hash {} -> {}), learning it again",
        info.user_api_version.crate_id,
        before.connected_device.user_api_hash.no_docs,
        info.user_api_hash.no_docs,
    );
    let facts = learn_facts(commander, info, LinkGone::Fails).await?;
    // read snapshots now, not in the event loop: the held requests are checked with it
    let (gate, old, new) = (
        commander.global_paths.gate().clone(),
        before.clone(),
        facts.clone(),
    );
    off_runtime(move || gate.compare(&old, &new)).await;
    commander.clear_const_cache();
    commander.keys.clear();
    commander.publish_learned(facts).await?;
    commander.end_shifted(&before);
    Ok(())
}

/// What a mount view (CLT-84) learns of the API `info` describes, mounted at its slot: the first time, that API; on
/// another hash, that API again as [learn_again] learns a device's (CLT-81 per mount), and the view's kept streams,
/// sinks and observers whose resource doesn't hold on it end. Nothing on the API it learned already. A view of a
/// generated client refuses another wire line than the one it learned ([crate::Error::ReconnectedOnAnotherLine]); a
/// dynamic one learns any. The facts for [publish_mounted], `None` when they are known already.
pub(crate) async fn learn_mounted(
    view: &Commander,
    info: DeviceApiInfo,
) -> Result<Option<DeviceFacts>, crate::Error> {
    let before = view.facts();
    if before.learned {
        if info.user_api_hash.no_docs == before.connected_device.user_api_hash.no_docs {
            return Ok(None);
        }
        if view.client_introspect().is_some() && other_line(&before.connected_device, &info) {
            return Err(view.reconnected_elsewhere_error(info));
        }
        info!(
            "{}: the mounted API changed (API hash {} -> {}), learning it again",
            info.user_api_version.crate_id,
            before.connected_device.user_api_hash.no_docs,
            info.user_api_hash.no_docs,
        );
    }
    learn_facts(view, info, LinkGone::Fails).await.map(Some)
}

/// Makes `facts`, which [learn_mounted] learned, those of `view`, with the tags and the load the slot's presence
/// tells.
pub(crate) fn publish_mounted(view: &Commander, mut facts: DeviceFacts, mount: MountFacts) {
    let before = view.facts();
    facts.mount = mount;
    view.forget_instance();
    view.publish(facts);
    // again: an answer of the API before may have come until then (SRV-129)
    view.forget_instance();
    if before.learned {
        view.end_shifted(&before);
    }
}

async fn try_select_rtt_routed(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "rtt")]
    return crate::rtt::try_connect_routed(config, cmd_rx).await;
    #[cfg(not(feature = "rtt"))]
    try_select_rtt(config, cmd_rx)
}

fn try_select_rtt(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "rtt")]
    return crate::rtt::try_connect(config, cmd_rx, false);
    #[cfg(not(feature = "rtt"))]
    {
        _ = (config, cmd_rx);
        Err(anyhow::anyhow!(
            "RTT selected in the client config, but wire_weaver_client is built without the `rtt` feature"
        ))
    }
}

async fn try_select_local_socket(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
    supervised: bool,
) -> Result<Selected> {
    #[cfg(feature = "local_socket")]
    return crate::local_socket::try_connect(config, cmd_rx, supervised).await;
    #[cfg(not(feature = "local_socket"))]
    {
        _ = (config, cmd_rx, supervised);
        Err(anyhow::anyhow!(
            "a local socket (IPC) selected in the client config, but wire_weaver_client is built without the `local_socket` feature"
        ))
    }
}

async fn try_select_byte_stream(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "byte_stream")]
    return crate::byte_stream::try_connect(config, cmd_rx).await;
    #[cfg(not(feature = "byte_stream"))]
    {
        _ = (config, cmd_rx);
        Err(anyhow::anyhow!(
            "TCP, a command or a stream selected in the client config, but wire_weaver_client is built without the `byte_stream` feature"
        ))
    }
}

fn try_select_ws(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "ws")]
    return crate::ws::try_connect(config, cmd_rx);
    #[cfg(not(feature = "ws"))]
    {
        _ = (config, cmd_rx);
        Err(anyhow::anyhow!(
            "WebSocket selected in the client config, but wire_weaver_client is built without the `ws` feature"
        ))
    }
}

fn try_select_udp(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "udp")]
    return crate::udp::try_connect(config, cmd_rx);
    #[cfg(not(feature = "udp"))]
    {
        _ = (config, cmd_rx);
        Err(anyhow::anyhow!(
            "UDP selected in the client config, but wire_weaver_client is built without the `udp` feature"
        ))
    }
}

fn try_select_uart(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "uart")]
    return crate::uart::try_connect(config, cmd_rx);
    #[cfg(not(feature = "uart"))]
    {
        _ = (config, cmd_rx);
        Err(anyhow::anyhow!(
            "a serial line selected in the client config, but wire_weaver_client is built without the `uart` feature"
        ))
    }
}

async fn try_select_can(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "can")]
    return crate::can::try_connect(config, cmd_rx).await;
    #[cfg(not(feature = "can"))]
    {
        _ = (config, cmd_rx);
        Err(no_can())
    }
}

fn try_select_can_blocking(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "can")]
    return crate::can::try_connect_blocking(config, cmd_rx);
    #[cfg(not(feature = "can"))]
    {
        _ = (config, cmd_rx);
        Err(no_can())
    }
}

#[cfg(not(feature = "can"))]
fn no_can() -> anyhow::Error {
    anyhow::anyhow!(
        "a CAN node selected in the client config, but wire_weaver_client is built without the `can` feature"
    )
}

fn try_select_in_process(
    config: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected> {
    #[cfg(feature = "in_process")]
    return crate::in_process::try_connect(config, cmd_rx);
    #[cfg(not(feature = "in_process"))]
    {
        _ = (config, cmd_rx);
        Err(anyhow::anyhow!(
            "In-process device selected in the client config, but wire_weaver_client is built without the `in_process` feature"
        ))
    }
}

/// Connects the event loop just started on `channel`: its residual goes into `channel` before anything is awaited.
async fn try_connect(
    cmd_tx: &mpsc::Sender<Command>,
    handle: Box<dyn Any + Send>,
    device: &str,
    config: &ValidatedConfig,
    channel: &mut Channel,
    keep_streams_on_loss: bool,
) -> Result<DeviceApiInfo> {
    let (connected_tx, connected_rx) = oneshot::channel();
    let (residual_tx, residual_rx) = oneshot::channel();
    channel.residual = Some(residual_rx);
    channel
        .unsent
        .push_back(Command::GlobalPaths(config.global_paths.clone()));
    channel
        .unsent
        .push_back(Command::DetailRenderers(config.detail_renderers.clone()));
    channel
        .unsent
        .push_back(Command::Holds(config.holds.clone()));
    if let Some(route) = &channel.route {
        channel.unsent.push_back(Command::Route(route.clone()));
    }
    channel.unsent.push_back(Command::Device(device.into()));
    channel.unsent.push_back(Command::Connect {
        handle,
        client_version: config.client_version.clone(),
        max_seq: config.max_seq,
        max_message_len: config.max_message_len as u32,
        link_setup_timeout_ms: config.link_setup_timeout_ms,
        tap: config.tap.clone(),
        client_meta: config.client_meta.clone(),
        keep_streams_on_loss,
        peer_timeout: config.peer_timeout,
        connected_tx: Some(connected_tx),
        failed_tx: Some(residual_tx),
    });
    channel.send_unsent(cmd_tx).await?;
    let info = connected_rx.await?;
    let device_api_info = info.result?;
    Ok(device_api_info)
}

fn try_connect_blocking(
    cmd_tx: &mpsc::Sender<Command>,
    handle: Box<dyn Any + Send>,
    device: &str,
    config: &ValidatedConfig,
) -> Result<DeviceApiInfo> {
    let (connected_tx, connected_rx) = oneshot::channel();
    cmd_tx
        .blocking_send(Command::GlobalPaths(config.global_paths.clone()))
        .map_err(|_| crate::Error::EventLoopNotRunning)?;
    cmd_tx
        .blocking_send(Command::DetailRenderers(config.detail_renderers.clone()))
        .map_err(|_| crate::Error::EventLoopNotRunning)?;
    cmd_tx
        .blocking_send(Command::Holds(config.holds.clone()))
        .map_err(|_| crate::Error::EventLoopNotRunning)?;
    cmd_tx
        .blocking_send(Command::Device(device.into()))
        .map_err(|_| crate::Error::EventLoopNotRunning)?;
    cmd_tx
        .blocking_send(Command::Connect {
            handle,
            client_version: config.client_version.clone(),
            max_seq: config.max_seq,
            max_message_len: config.max_message_len as u32,
            link_setup_timeout_ms: config.link_setup_timeout_ms,
            tap: config.tap.clone(),
            client_meta: config.client_meta.clone(),
            keep_streams_on_loss: false,
            peer_timeout: config.peer_timeout,
            connected_tx: Some(connected_tx),
            failed_tx: None,
        })
        .map_err(|_| crate::Error::EventLoopNotRunning)?;
    let info = connected_rx.blocking_recv()?;
    let device_api_info = info.result?;
    Ok(device_api_info)
}

fn create_commander_inner(
    config: ValidatedConfig,
    cmd_tx: mpsc::Sender<Command>,
    device_api_info: DeviceApiInfo,
) -> Result<Commander, crate::Error> {
    let mut commander = Commander::new(cmd_tx);
    commander.set_local_timeout(config.default_timeout);
    commander.set_default_priority(config.default_priority);
    commander.traits_only = config.traits_only;
    commander.global_paths = config.global_paths.clone();
    commander.detail_renderers = config.detail_renderers.clone();
    commander.set_holds(config.holds.clone());
    commander.set_through_hub(config.through_hub.clone());
    commander.resolver = config.resolver;
    commander.set_stream_queue_bytes(config.stream_queue_bytes);
    commander.set_stream_compression(config.stream_compression);
    // a host speaking several lines (EVO-28) has the introspection data of the device's line
    let other_line = device_api_info.user_api_wire.and_then(|device_wire| {
        config
            .other_introspect
            .into_iter()
            .find(|(wire, _)| wire.same_line(&device_wire))
    });
    let introspect_client = match other_line {
        Some((_, bundle)) => Some(bundle),
        None => config.introspect_client,
    };
    if let Some(introspect_client) = introspect_client {
        commander.set_client_introspect(introspect_client.wait()?);
    }
    // the connected device's API is exactly the client's: no need to download it or look for a cached one
    let facts = commander.facts_of(device_api_info);
    commander.publish(facts);
    Ok(commander)
}

/// NOTE: keep in sync with [create_commander_blocking]
pub(crate) async fn create_commander(
    config: ValidatedConfig,
    cmd_tx: mpsc::Sender<Command>,
    device_api_info: DeviceApiInfo,
) -> Result<Commander, crate::Error> {
    let info = device_api_info.clone();
    // asked here: on the blocking pool it would name the pool's thread, and every drop would wait (CLT-115)
    let loop_thread = current_thread_runtime();
    let mut commander = off_runtime(move || create_commander_inner(config, cmd_tx, info)).await?;
    commander.set_loop_thread(loop_thread);
    let facts = learn_facts(&commander, device_api_info, LinkGone::LeavesUnknown).await?;
    commander.publish(facts);
    Ok(commander)
}

/// NOTE: keep in sync with [create_commander]
fn create_commander_blocking(
    config: ValidatedConfig,
    cmd_tx: mpsc::Sender<Command>,
    device_api_info: DeviceApiInfo,
) -> Result<Commander, crate::Error> {
    let commander = create_commander_inner(config, cmd_tx, device_api_info.clone())?;
    let learning = learn_known(&commander, device_api_info);
    let sent = learning.ask.then(|| {
        debug_span!(spans::INTROSPECT).in_scope(|| {
            introspect(&commander, &learning.facts.connected_device).get_as_sent_blocking()
        })
    });
    let facts = learn_sent(&commander, learning, sent)?;
    commander.publish(facts);
    Ok(commander)
}

/// What `commander` learns of the device `info` describes, as a connect does, without publishing it: its
/// introspection data unless the client has it, how the client's resources match the device's. A reconnect onto another
/// revision of the device's API learns it the same way (CLT-81). What reads files
/// runs on the blocking pool, so the runtime's other tasks go on meanwhile.
async fn learn_facts(
    commander: &Commander,
    info: DeviceApiInfo,
    gone: LinkGone,
) -> Result<DeviceFacts, crate::Error> {
    let local = commander.clone();
    let learning = off_runtime(move || learn_known(&local, info)).await;
    let sent = match learning.ask {
        true => Some(
            introspect(commander, &learning.facts.connected_device)
                .get_as_sent()
                .instrument(debug_span!(spans::INTROSPECT))
                .await,
        ),
        false => None,
    };
    if let Some(Err(e)) = &sent
        && matches!(gone, LinkGone::Fails)
        && crate::Error::is_link_gone_in(e)
    {
        // learned again once the link is back: taken as learned, the API would stay without its data
        return Err(crate::Error::Disconnected);
    }
    let local = commander.clone();
    off_runtime(move || learn_sent(&local, learning, sent)).await
}

/// What [learn_facts] does when the link goes while the device is asked.
enum LinkGone {
    /// Learns nothing: the next link does
    Fails,
    /// The device's introspection data stays unknown, as from a device without any
    LeavesUnknown,
}

/// What a connect knows of a device before asking it for its introspection data, see [learn_known].
struct Learning {
    facts: DeviceFacts,
    /// The comparison a learned record kept
    checked: Option<ApiCompat>,
    /// The device is to be asked: neither the client nor a learned record has its introspection data
    ask: bool,
}

/// What `commander` knows of the device `info` describes without asking it: the client's own API, a record learned
/// before. Reads files.
fn learn_known(commander: &Commander, info: DeviceApiInfo) -> Learning {
    let mut facts = commander.facts_of(info);
    let (mut checked, mut ask) = (None, false);
    if facts.device_introspect.is_none() && !commander.traits_only {
        match learned_before(commander, &facts) {
            Some(hit) => {
                facts.device_introspect = Some(hit.bundle);
                checked = hit.compat;
            }
            None => ask = true,
        }
    }
    Learning {
        facts,
        checked,
        ask,
    }
}

/// [finish_learning] with what the device `sent` when it was asked. Reads and writes files.
fn learn_sent(
    commander: &Commander,
    learning: Learning,
    sent: Option<Result<Option<(ww_self::ApiBundleOwned, usize)>>>,
) -> Result<DeviceFacts, crate::Error> {
    let Learning {
        mut facts, checked, ..
    } = learning;
    facts.no_introspection = sent.is_some_and(|sent| take_sent(commander, &mut facts, sent));
    seek_docs_of(commander, &facts);
    finish_learning(commander, facts, checked)
}

/// Looks for the docs the device's data may lack, without holding the connect ([crate::client::introspect]).
fn seek_docs_of(commander: &Commander, facts: &DeviceFacts) {
    let device = &facts.connected_device;
    let own = commander
        .client_introspect()
        .is_some_and(|c| c.api_hash.no_docs == device.user_api_hash.no_docs);
    if facts.device_introspect.is_some() && !own {
        crate::client::introspect::seek_docs(
            commander.resolver,
            &device.user_api_version,
            &device.user_api_hash,
        );
    }
}

/// What a connect learned before of the device's API with this client, kept in the cache ([crate::learned]).
fn learned_before(commander: &Commander, facts: &DeviceFacts) -> Option<learned::Hit> {
    learned::load(
        commander.resolver,
        &facts.connected_device.user_api_hash,
        device_of(commander),
    )
}

/// A device's learned record, for `commander`'s client.
fn device_of(commander: &Commander) -> learned::Whose<'_> {
    learned::Whose::Device {
        client: commander.client_introspect().map(|c| &c.api_hash),
    }
}

/// The introspection data of the device `info` describes, through `commander`'s link.
fn introspect(commander: &Commander, info: &DeviceApiInfo) -> crate::Introspect {
    crate::Introspect::new(
        commander.transport(),
        info.user_api_version.clone(),
        info.user_api_hash.clone(),
        commander.resolver,
    )
}

/// Takes the device's introspection data into `facts`; true when the device has none: known for good, unlike a
/// failed download (SRV-53).
fn take_sent(
    commander: &Commander,
    facts: &mut DeviceFacts,
    sent: Result<Option<(ww_self::ApiBundleOwned, usize)>>,
) -> bool {
    match sent {
        Ok(Some((sent_api_bundle, sent_size))) => {
            match IntrospectBundle::from_sent_to_keep(
                sent_api_bundle,
                facts.connected_device.user_api_hash.clone(),
                sent_size,
                commander.resolver,
                ApiOf::Device {
                    client: commander.client_introspect(),
                },
            ) {
                Ok(bundle) => facts.device_introspect = Some(bundle),
                Err(e) => warn!("Device introspection data is not usable: {e:#}"),
            }
            false
        }
        Ok(None) => {
            debug!("device has introspection disabled and its API is not in the cache");
            true
        }
        Err(e) if crate::Error::is_link_gone_in(&e) => {
            debug!("no device introspection data, the link went: {e:#}");
            false
        }
        Err(e) => {
            warn!("Failed to get device introspection data: {e:#}");
            false
        }
    }
}

/// The API match of `facts`, now that its introspection data is known; `checked`: the comparison a learned record kept.
/// A fresh put-back is kept as a learned record. Changes nothing of `commander`: facts that are refused or dropped
/// leave it as it was, [Commander::publish] takes them.
fn finish_learning(
    commander: &Commander,
    mut facts: DeviceFacts,
    checked: Option<ApiCompat>,
) -> Result<DeviceFacts, crate::Error> {
    facts.resolve_api_match_with(commander.client_introspect(), checked, commander.resolver)?;
    if let Some(device) = &mut facts.device_introspect {
        let compat = match &facts.api_match {
            ApiMatch::Checked(compat) => Some(&**compat),
            _ => None,
        };
        learned::store(commander.resolver, device, device_of(commander), compat);
    }
    facts.learned = true;
    Ok(facts)
}

fn check_interfaces(config: &ValidatedConfig) -> Result<Vec<InterfaceKind>> {
    let interfaces = config.interfaces();
    if interfaces.is_empty() {
        return Err(crate::Error::NoTransportSelected.into());
    }
    Ok(interfaces)
}

fn not_found(config: &ValidatedConfig, unmatched: Vec<crate::DeviceInfo>) -> Error {
    crate::Error::DeviceNotFound {
        filters: config.describe_filters(),
        unmatched,
        over_rtt: config.is_rtt(),
    }
    .into()
}

/// Event loop is already started for this device, so there is no point in trying other ones. A device that speaks
/// another version is told as it is: a program shows which side to update.
fn connect_failed(device: Box<crate::DeviceInfo>, e: Error) -> Error {
    if e.downcast_ref::<crate::Error>()
        .is_some_and(crate::Error::is_incompatible)
    {
        return e;
    }
    crate::Error::ConnectFailed {
        device,
        reason: format!("{e:#}"),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClientConfig;
    use crate::event_loop::DeviceHandle;
    use crate::event_loop::transport::{MessageRx, MessageTx, Opened, Transport};

    struct NeverTx;
    struct NeverRx;
    crate::event_loop::medium::other_medium!(tx: NeverTx; rx: NeverRx;);

    impl MessageTx for NeverTx {
        async fn write_message(
            &mut self,
            _: u8,
            _: wire_weaver::Priority,
            _: &[u8],
        ) -> Result<(), String> {
            Ok(())
        }
        async fn flush(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    impl MessageRx for NeverRx {
        async fn read_message(&mut self) -> Result<(u8, &[u8]), String> {
            std::future::pending().await
        }
    }

    /// A medium that never opens: an address that doesn't answer.
    struct NeverOpens;

    impl Transport for NeverOpens {
        type Tx = NeverTx;
        type Rx = NeverRx;

        fn link_setup_timeout(&self) -> Duration {
            Duration::from_secs(1)
        }

        async fn connect(
            &mut self,
            _: DeviceHandle,
            _: crate::tap::ClientTap,
            _: usize,
        ) -> Result<Opened<NeverTx, NeverRx>, String> {
            std::future::pending().await
        }
    }

    fn config() -> ValidatedConfig {
        ClientConfig::new().validate().expect("the default config")
    }

    /// An attempt dropped while its medium opens: stopping it takes the channel back at once, without waiting for
    /// the opening to time out.
    #[tokio::test(start_paused = true)]
    async fn attempt_dropped_while_the_medium_opens_gives_the_channel_back() {
        let (cmd_tx, cmd_rx) = mpsc::channel(8);
        let mut channel = Channel::new(cmd_rx);
        let cmd_rx = channel.cmd_rx.take().expect("the channel");
        tokio::spawn(crate::event_loop::core::worker(cmd_rx, NeverOpens));
        let config = config();
        let attempt = try_connect(&cmd_tx, Box::new(()), "test", &config, &mut channel, false);
        let started = Instant::now();
        assert!(
            tokio::time::timeout(Duration::from_millis(10), attempt)
                .await
                .is_err(),
            "the medium never opens"
        );
        let back = channel.stop(&cmd_tx).await;
        assert!(back.is_some(), "the channel is back");
        assert_eq!(
            started.elapsed(),
            Duration::from_millis(10),
            "no wait for the opening"
        );
    }

    /// An attempt dropped before its Connect was queued (the channel was full): the Connect still reaches the loop,
    /// which then stops and gives the channel back.
    #[tokio::test(start_paused = true)]
    async fn attempt_dropped_before_its_connect_was_queued_gives_the_channel_back() {
        let (cmd_tx, cmd_rx) = mpsc::channel(1);
        let mut channel = Channel::new(cmd_rx);
        let cmd_rx = channel.cmd_rx.take().expect("the channel");
        cmd_tx
            .try_send(Command::ForwardFlush)
            .expect("room for one");
        let config = config();
        let attempt = try_connect(&cmd_tx, Box::new(()), "test", &config, &mut channel, false);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), attempt)
                .await
                .is_err(),
            "no room for the Connect while no loop runs"
        );
        assert!(
            !channel.unsent.is_empty(),
            "the Connect waits in the channel"
        );
        tokio::spawn(crate::event_loop::core::worker(cmd_rx, NeverOpens));
        assert!(channel.stop(&cmd_tx).await.is_some(), "the channel is back");
    }

    /// The first attempt starts however soon another thread runs the keeper: connections made outside the runtime's
    /// own threads, whose workers take what is spawned there at once.
    #[test]
    fn a_keep_trying_connection_always_starts_to_connect() {
        struct Client(Commander);
        impl crate::WwClient for Client {
            fn default_config() -> ClientConfig {
                ClientConfig::default()
            }
            fn try_from_cmd(cmd: Commander) -> Result<Self, crate::Error> {
                Ok(Client(cmd))
            }
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .expect("a runtime");
        let connect = || {
            let _guard = runtime.enter();
            for _ in 0..500 {
                let nobody = ClientConfig::new().in_process_path("keeper_starts/nobody".to_owned());
                let Client(commander) = PreparedConnection::<Client>::new(nobody)
                    .connect_keep_trying()
                    .expect("the handle is made at once");
                let mut state = commander.connection_state().expect("a keeper");
                let tries = state
                    .wait_for(|state| !matches!(state, ConnectionState::Connecting { attempt: 0 }));
                let tries = async {
                    tokio::time::timeout(Duration::from_secs(10), tries)
                        .await
                        .is_ok()
                };
                assert!(runtime.handle().block_on(tries), "no attempt");
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(connect);
            }
        });
    }

    /// A link through the hub that goes right after the connect, before the keeper's task ran once: the Commander
    /// supervised before that is reconnected all the same, whichever the keeper sees first.
    #[tokio::test]
    async fn link_gone_before_the_keeper_ran_is_reconnected() {
        let (cmd_tx, cmd_rx) = mpsc::channel(8);
        let (residual_tx, residual) = oneshot::channel();
        let config = ClientConfig::new()
            .hub_reconnect(Some(Duration::from_secs(1)))
            .validate()
            .expect("the config");
        let via_hub = Arc::new(watch::channel(true).0);
        let reconnect = Reconnect::new(config, residual, via_hub, "hub".into(), None);
        let mut events = reconnect.events.subscribe();
        let commander = Commander::new(cmd_tx);
        // the keeper's task waits for this one to yield: both are there when it first runs
        reconnect.supervise(&commander);
        let exit =
            EventLoopExitReason::DisconnectFromDevice(wire_weaver::DisconnectReason::RequestByUser);
        let gone = EventLoopResidual {
            cmd_rx,
            connected_tx: None,
            result: Ok(exit),
        };
        assert!(residual_tx.send(gone).is_ok(), "the keeper waits for it");
        match events.recv().await.expect("an event") {
            ConnectionEvent::Disconnected { reconnecting, .. } => assert!(reconnecting),
            other => panic!("expected Disconnected, got {other:?}"),
        }
    }

    /// A link through the hub that goes while the first connect learns the device: the keeper sees it with no
    /// Commander to resume yet, and reconnects once there is one.
    #[tokio::test]
    async fn link_gone_while_the_device_is_learned_is_reconnected() {
        let (cmd_tx, cmd_rx) = mpsc::channel(8);
        let (residual_tx, residual) = oneshot::channel();
        let config = ClientConfig::new()
            .hub_reconnect(Some(Duration::from_secs(1)))
            .validate()
            .expect("the config");
        let via_hub = Arc::new(watch::channel(true).0);
        let reconnect = Reconnect::new(config, residual, via_hub, "hub".into(), None);
        let mut events = reconnect.events.subscribe();
        let commander = Commander::new(cmd_tx);
        let exit =
            EventLoopExitReason::DisconnectFromDevice(wire_weaver::DisconnectReason::RequestByUser);
        let gone = EventLoopResidual {
            cmd_rx,
            connected_tx: None,
            result: Ok(exit),
        };
        assert!(residual_tx.send(gone).is_ok(), "the keeper waits for it");
        // the keeper runs it, so it took the channel back from the loop that exited
        let (ran_tx, ran) = oneshot::channel();
        let run = Command::Run(Box::new(move || _ = ran_tx.send(())));
        assert!(commander.cmd_tx().send(run).await.is_ok(), "a keeper");
        ran.await.expect("the keeper answers");
        reconnect.supervise(&commander);
        match events.recv().await.expect("an event") {
            ConnectionEvent::Disconnected { reconnecting, .. } => assert!(reconnecting),
            other => panic!("expected Disconnected, got {other:?}"),
        }
    }
}
