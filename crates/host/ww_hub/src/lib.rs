//! The ww hub (SRV-13): one process per user that holds WireWeaver devices and serves every program of the user over
//! a local socket. Design: `design/ww-hub.md`; docs: `docs/transport/hub.md`.
//!
//! This crate is the hub as a library, so any program can host it: `ww hub serve`, or an app that calls
//! [main_if_hub] first in `main` so the client library can start the hub from the app's own executable (CLT-39,
//! `wire_weaver_client::hub`).
//!
//! Built so far (SRV-28): one hub per user (an OS lock on `hub.lock`, released on a crash), the socket in the runtime
//! dir, the `Preamble` of each connection picking the hub's API or a device, the API
//! itself (`ww_hub_api`: info, keep, shutdown, the registry of devices, holders and clients, events), exit after
//! [HubConfig::idle_exit] without connections. Device tunnels (SRV-29): a connection whose preamble names a device
//! gets a tunnel to it, the hub opens the device on demand (one event loop for all its tunnels) and closes it
//! [HubConfig::linger] after the last tunnel left. Clock sync (SRV-31): the hub steers every open device serving
//! `ww_timebase::Clock` with host sync onto this PC's UTC and keeps it open for [HubConfig::sync_linger].

mod adopt;
mod api;
mod arming;
mod bus;
mod can_nodes;
mod captures;
mod claims;
pub mod client;
mod device;
mod devices;
mod envelope;
mod forwards;
mod in_slot;
mod levels;
mod locked;
mod log;
mod sync;
mod tunnel;
mod window;

use crate::locked::Locked;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::io::AsyncReadExt as _;
use futures_util::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{debug, info, warn};
use wire_weaver::DisconnectReason;
use wire_weaver_client::local_socket::device::connection_medium;
use wire_weaver_client::snapshots::Resolver;
use wire_weaver_server::Fanout;
use ww_byte_stream::{Answer, Preamble, PreambleError, Status, Target};
use ww_local_socket::Peer;
use ww_local_socket::WriteHalf;
use ww_local_socket::files::{HUB_LOCK, HUB_SOCKET};

pub use captures::{CaptureHost, HostCapture, HostWatch, HubHost, SavePath, Saved};
pub use log::{LOG_ENV, log_to_file};

/// `ww_hub` version: a newer hub replaces an older one (SRV-30).
pub const HUB_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Set by a client that starts the hub (see [main_if_hub]).
pub const SERVE_ENV: &str = wire_weaver_client::hub::SERVE_ENV;
/// Idle exit in seconds, overrides [HubConfig::idle_exit]'s default.
pub const IDLE_EXIT_ENV: &str = "WW_HUB_IDLE_EXIT";
/// Who started the hub, e.g. `pw (pid 4711)`, shown by `ww hub status`. Starters set it; without it the hub uses the
/// name of its parent process where it can find it.
pub const STARTED_BY_ENV: &str = "WW_HUB_STARTED_BY";
/// Linger in seconds, overrides [HubConfig::linger]'s default.
pub const LINGER_ENV: &str = "WW_HUB_LINGER";
/// `off` switches clock steering off for every device ([HubConfig::sync]).
pub const SYNC_ENV: &str = "WW_HUB_SYNC";
/// Seconds a steered device stays open after its last client, or `forever` ([HubConfig::sync_linger]).
pub const SYNC_LINGER_ENV: &str = "WW_HUB_SYNC_LINGER";

/// Milliseconds an adopted link's program has to connect its tunnel ([HubConfig::adopt_attach]).
pub const ADOPT_ATTACH_ENV: &str = "WW_HUB_ADOPT_ATTACH_MS";

/// A client must send its preamble within this time, or it is dropped.
const PREAMBLE_TIMEOUT: Duration = Duration::from_secs(2);
/// How often the hub checks whether it is idle.
const IDLE_CHECK: Duration = Duration::from_millis(200);
/// Events and sync stats a client of the hub's API has not read yet; past it it loses the oldest.
const QUEUE_MAX: usize = 256;
/// How long `Claims::claim` waits for a device's introspection data (SRV-34).
const BUNDLE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct HubConfig {
    /// Where the socket and lock files are, [ww_local_socket::runtime_dir] normally.
    pub runtime_dir: PathBuf,
    /// Exit after this long without connections (and nothing holding it up, see `Hub::keep`).
    pub idle_exit: Duration,
    /// Close a device this long after its last tunnel left (30 s): the next short command finds it open.
    pub linger: Duration,
    /// The version this hub answers with and compares in a handover (SRV-30): [HUB_VERSION]; tests set others.
    pub version: String,
    /// Steer the clock of every open device serving `ww_timebase::Clock` with host sync (SRV-31), unless switched
    /// off for it (`ClockSync::set_enabled`).
    pub sync: bool,
    /// A steered device stays open this long after its last tunnel left (30 min; `None` forever), so it doesn't
    /// coast between short commands; at least [HubConfig::linger].
    pub sync_linger: Option<Duration>,
    /// How the hub polls and steers each device ([wire_weaver_client::clock_sync::Options]; its `steerer` and `rate_cache` are the
    /// hub's own).
    pub sync_options: wire_weaver_client::clock_sync::Options,
    /// Where the clock rates of devices are kept between connections (`wire_weaver_client::clock_sync::RateCache`), shared with
    /// programs that steer in direct mode; `None`: not kept.
    pub state_dir: Option<PathBuf>,
    /// After adopting a program's live link (CLT-44), how long its tunnel has to connect (5 s) before the hub takes
    /// the program as gone.
    pub adopt_attach: Duration,
    /// What the hub opens devices with and decodes their introspection data through
    /// ([wire_weaver_client::ClientConfig::resolver]): [Resolver::global] normally.
    pub resolver: &'static Resolver,
    /// What records the devices' links for `ww_hub_api::Captures` (SRV-64): eventfull's, given by the program hosting
    /// the hub ([HubHost]); `None`: the hub records nothing and says so (`HubStatus::captures`).
    pub captures: Option<Arc<dyn CaptureHost>>,
    /// How long an exiting hub waits for running saves before it ends every capture ([SAVES_EXIT_WAIT]).
    pub saves_exit_wait: Duration,
}

impl HubConfig {
    /// The user's runtime dir, idle exit 5 min or [IDLE_EXIT_ENV], linger 30 s or [LINGER_ENV], clock sync on unless
    /// [SYNC_ENV] is `off`, sync linger 30 min or [SYNC_LINGER_ENV], the user's state dir (`wire_weaver_client::clock_sync::state_dir`).
    pub fn from_env() -> io::Result<Self> {
        let seconds = |name: &str, default: u64| match std::env::var(name) {
            Ok(s) => s.parse().map(Duration::from_secs).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{name}={s}: expected seconds"),
                )
            }),
            Err(_) => Ok(Duration::from_secs(default)),
        };
        let sync = match std::env::var(SYNC_ENV).as_deref() {
            Ok("off") => false,
            Ok("on") | Err(_) => true,
            Ok(other) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{SYNC_ENV}={other}: expected on or off"),
                ));
            }
        };
        let sync_linger = match std::env::var(SYNC_LINGER_ENV).as_deref() {
            Ok("forever") => None,
            _ => Some(seconds(SYNC_LINGER_ENV, 30 * 60)?),
        };
        Ok(HubConfig {
            runtime_dir: ww_local_socket::runtime_dir()?,
            idle_exit: seconds(IDLE_EXIT_ENV, 300)?,
            linger: seconds(LINGER_ENV, 30)?,
            version: HUB_VERSION.to_string(),
            sync,
            sync_linger,
            sync_options: wire_weaver_client::clock_sync::Options::default(),
            state_dir: wire_weaver_client::clock_sync::state_dir().ok(),
            adopt_attach: match std::env::var(ADOPT_ATTACH_ENV) {
                Ok(ms) => ms.parse().map(Duration::from_millis).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{ADOPT_ATTACH_ENV}={ms}: expected milliseconds"),
                    )
                })?,
                Err(_) => adopt::ATTACH_TIMEOUT,
            },
            resolver: Resolver::global(),
            captures: None,
            saves_exit_wait: SAVES_EXIT_WAIT,
        })
    }
}

/// Why [serve] returned.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    /// Nobody used it for [HubConfig::idle_exit]
    Idle,
    /// Asked to (`Hub::shutdown`, [Shutdown::shutdown])
    Shutdown,
    /// Another hub runs for this user already
    AlreadyRunning,
    /// Handed over to a newer hub (SRV-30, `Hub::handover`)
    Handover,
}

/// Asks a running [serve] to exit, from the same process.
#[derive(Clone)]
pub struct Shutdown(watch::Sender<Option<Exit>>);

impl Shutdown {
    pub fn shutdown(&self) {
        self.0.send_replace(Some(Exit::Shutdown));
    }
}

/// If this process was started as the hub ([SERVE_ENV] set), serves until the hub exits and ends the process;
/// started with `--hub-version` (a client choosing the newest hub executable asks so), prints [HUB_VERSION] and
/// exits; returns otherwise, after telling `wire_weaver_client` that this executable can serve as the hub. Put it
/// first in `main` of an app that should be able to host the hub itself, so a user who has only that app installed
/// still gets one (CLT-39). It logs to `hub.log` ([log_to_file]). A hub served so records nothing: [main_if_hub_with]
/// gives it a [CaptureHost].
pub fn main_if_hub() {
    main_if_hub_with(HubHost::default())
}

/// [main_if_hub], the hub served with what `host` gives it: a program that records (`ww`, the Python wheel) passes
/// its [CaptureHost] maker.
pub fn main_if_hub_with(host: HubHost) {
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(wire_weaver_client::hub::VERSION_ARG))
    {
        println!("{HUB_VERSION}");
        std::process::exit(0);
    }
    if std::env::var_os(SERVE_ENV).is_none() {
        wire_weaver_client::hub::register_self_hosting(HUB_VERSION);
        return;
    }
    if let Err(e) = log_to_file() {
        eprintln!("ww hub: no log: {e}");
    }
    let code = match HubConfig::from_env().and_then(|config| {
        run_blocking_with(HubConfig {
            captures: host.captures.map(|make| make()),
            ..config
        })
    }) {
        Ok(Exit::Idle | Exit::Shutdown | Exit::AlreadyRunning | Exit::Handover) => 0,
        Err(e) => {
            eprintln!("ww hub: {e}");
            1
        }
    };
    std::process::exit(code);
}

/// Serves on a new tokio runtime until the hub exits. One thread: a message through a tunnel passes several tasks
/// (the client's tunnel, the device's event loop), and on one thread each hand-over is a task switch, not a wake of
/// another thread (tens of µs on an idle PC, measured with `tests/hub/examples/hub_loopback.rs`). Blocking work
/// (lock files, RTT) runs on threads of its own.
pub fn run_blocking() -> io::Result<Exit> {
    run_blocking_with(HubConfig::from_env()?)
}

/// [run_blocking] with this config. Not from a thread that runs a tokio runtime: from an async program, call it
/// with `tokio::task::spawn_blocking`.
pub fn run_blocking_with(config: HubConfig) -> io::Result<Exit> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let exit = runtime.block_on(serve(config));
    // dropping the runtime would wait for every blocking task: a save stuck on a hung file system (named in the log
    // by `end_captures`) would keep the process alive after the hub let go of hub.lock
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_WAIT);
    exit
}

/// How long an exited hub's runtime waits for its blocking tasks before the process goes on without them.
const RUNTIME_SHUTDOWN_WAIT: Duration = Duration::from_secs(1);

/// Runs the hub until it is idle for [HubConfig::idle_exit], is shut down, or finds another hub running. Started with
/// [HANDOVER_ENV] set, it takes over from the running hub first ([Bound::take_over]).
pub async fn serve(config: HubConfig) -> io::Result<Exit> {
    if std::env::var_os(HANDOVER_ENV).is_some() {
        return match Bound::take_over(config).await? {
            Ok(bound) => Ok(bound.run().await),
            Err(e) => Err(io::Error::other(e)),
        };
    }
    match Bound::bind(config)? {
        Some(bound) => Ok(bound.run().await),
        None => Ok(Exit::AlreadyRunning),
    }
}

/// Set by a client that starts this hub to replace an older one (SRV-30): see [Bound::take_over].
pub const HANDOVER_ENV: &str = wire_weaver_client::hub::HANDOVER_ENV;

/// Why [Bound::take_over] didn't take over.
#[derive(Debug)]
pub enum TakeOverError {
    /// No hub answers on the socket
    NotRunning,
    /// The running hub refused: it isn't older than this one
    NotNewer {
        running: String,
    },
    /// The running hub can't hand over (built before SRV-30), or the request failed
    Refused(String),
    /// It agreed, but didn't let go of `hub.lock` in time
    LockNotReleased,
    Io(io::Error),
}

impl std::fmt::Display for TakeOverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TakeOverError::NotRunning => write!(f, "no ww hub runs to take over from"),
            TakeOverError::NotNewer { running } => {
                write!(f, "the running ww hub {running} isn't older than this one")
            }
            TakeOverError::Refused(why) => write!(f, "the running ww hub didn't hand over: {why}"),
            TakeOverError::LockNotReleased => write!(
                f,
                "the running ww hub agreed to hand over, but kept hub.lock beyond {HANDOVER_LOCK_TIMEOUT:?}"
            ),
            TakeOverError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for TakeOverError {}

impl From<io::Error> for TakeOverError {
    fn from(e: io::Error) -> Self {
        TakeOverError::Io(e)
    }
}

/// How long a hub that agreed to hand over may take to let go of `hub.lock`.
const HANDOVER_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an exiting hub waits for its connections to send what they still have (replies, `Disconnect`).
const EXIT_DRAIN: Duration = Duration::from_millis(500);
/// How long an exiting hub waits for running saves of captures (SRV-64) before it ends them, by default
/// ([HubConfig::saves_exit_wait]): a save writes what was in RAM, and a file system that hangs must not keep the hub
/// up for ever.
pub const SAVES_EXIT_WAIT: Duration = Duration::from_secs(10);

/// A hub that holds `hub.lock` and listens, not serving yet: [run](Self::run) does. Split from [serve] so a host
/// (tests, an app hosting the hub) knows it is up and can stop it.
pub struct Bound {
    config: HubConfig,
    _lock: File,
    socket: PathBuf,
    listener: ww_local_socket::Listener,
    hub: Arc<Hub>,
}

impl Bound {
    /// Takes `hub.lock` and listens; `None` when another hub runs for this user.
    pub fn bind(config: HubConfig) -> io::Result<Option<Bound>> {
        let Some(lock) = take_hub_lock(&config)? else {
            return Ok(None);
        };
        let socket = config.runtime_dir.join(HUB_SOCKET);
        // we hold hub.lock: a socket file there is left over from a hub that is gone
        let listener = ww_local_socket::listen(&socket, true)?;
        Ok(Some(Bound::new(config, lock, socket, listener)))
    }

    /// A newer hub replacing the running one (SRV-30): listens on a socket of its own in the runtime dir, asks the
    /// running hub to hand over to it (`Hub::handover`; only a strictly newer hub is accepted), which tells its
    /// clients, closes its devices and exits; then takes `hub.lock` and moves its socket into place (a rename on
    /// Unix, the pipe created anew on Windows). The clients reconnect to it by themselves (CLT-40). Whoever starts it
    /// holds `hub.start.lock` meanwhile, as for any start, so no client starts a third hub in the gap.
    pub async fn take_over(config: HubConfig) -> io::Result<Result<Bound, TakeOverError>> {
        let socket = config.runtime_dir.join(HUB_SOCKET);
        let temp = config
            .runtime_dir
            .join(format!("hub.{}.sock", std::process::id()));
        let listener = ww_local_socket::listen(&temp, true)?;
        // the running hub checks who asks by the preamble answer on our socket: answered while we wait
        let probes = async {
            loop {
                if let Ok((stream, _)) = listener.accept().await {
                    let (mut rx, mut tx) = stream.split();
                    // read first: closing with the preamble unread would reset the connection before the answer is read
                    if let Ok(Ok(_)) =
                        tokio::time::timeout(PREAMBLE_TIMEOUT, Preamble::read(&mut rx)).await
                    {
                        let _ = tx
                            .write_all(&Answer::new(Status::Ok, &config.version).encode())
                            .await;
                    }
                }
            }
        };
        let taken = tokio::select! {
            taken = take_over_from(&config, &socket, &temp) => taken,
            () = probes => unreachable!("answers probes until the running hub let go"),
        };
        let lock = match taken {
            Ok(lock) => lock,
            Err(e) => {
                drop(listener);
                #[cfg(unix)]
                let _ = std::fs::remove_file(&temp);
                return Ok(Err(e));
            }
        };
        #[cfg(unix)]
        let listener = {
            // the socket file moves, the bound socket stays: connections to the hub's name reach it from now on
            std::fs::rename(&temp, &socket)?;
            listener
        };
        #[cfg(windows)]
        let listener = {
            drop(listener);
            ww_local_socket::listen(&socket, true)?
        };
        info!(
            "ww hub {}: took over on {}",
            config.version,
            socket.display()
        );
        Ok(Ok(Bound::new(config, lock, socket, listener)))
    }

    fn new(
        config: HubConfig,
        lock: File,
        socket: PathBuf,
        listener: ww_local_socket::Listener,
    ) -> Bound {
        let hub = Hub::new(&config, socket.clone());
        Bound {
            config,
            _lock: lock,
            socket,
            listener,
            hub,
        }
    }

    pub fn shutdown_handle(&self) -> Shutdown {
        Shutdown(self.hub.shutdown.clone())
    }

    /// Serves until idle or shut down.
    pub async fn run(self) -> Exit {
        info!(
            "ww hub {} listening on {}",
            self.hub.version,
            self.socket.display()
        );
        // kept until the hub ended: a bus that opens meanwhile doesn't wait for this hub to answer
        let _serving = wire_weaver_client::hub::serving(&self.socket);
        let mut shutdown = self.hub.shutdown.subscribe();
        let watcher = tokio::spawn(devices::watch(self.hub.clone()));
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let (api, serve_api) = api::server(self.hub.clone(), async {
            stopped.await.unwrap_or(DisconnectReason::Shutdown)
        });
        let api_server = tokio::spawn(serve_api);
        let exit = loop {
            tokio::select! {
                // a client that connected before the idle check is served: accept goes first, and counts the
                // connection before the next check can run
                biased;
                exit = async { shutdown.wait_for(Option::is_some).await.ok().and_then(|e| *e) } => {
                    break exit.unwrap_or(Exit::Shutdown);
                }
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        let guard = ConnectionGuard::new(self.hub.clone());
                        let api = api.clone();
                        tokio::spawn(async move { guard.0.clone().connection(stream, peer, guard, api).await });
                    }
                    Err(e) => {
                        warn!("ww hub: accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
                _ = tokio::time::sleep(IDLE_CHECK) => {
                    self.hub.expire_claims();
                    if self.hub.idle_for() >= self.config.idle_exit {
                        break Exit::Idle;
                    }
                }
            }
        };
        // the API's clients are told at once, the hub's next instance may be up for them soon (a handover)
        let _ = stop.send(self.hub.api_closing_reason());
        drop(api);
        watcher.abort();
        // nothing more is accepted: clients find no hub (instead of one that never answers) until the next one is up
        drop(self.listener);
        // still holding hub.lock: nobody else can have bound the name since
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.socket);
        // running saves finish, then every capture ends: files closed as written, RAM dropped
        self.hub.end_captures(self.config.saves_exit_wait).await;
        // tunnels see their device go: CAN nodes, then their buses, then the rest, an adapter of a bus among them
        let is_node = |key: &str| bus::CanKey::parse(key).is_some();
        self.hub.close_devices(is_node).await;
        // CAN interfaces put their controllers back before the process ends; none opens any more
        let _settled = self.hub.buses.settled().await;
        // spirit-level: allow(lock-held-across) held until the hub ends, so no bus opens behind the close; closing an interface ends
        if let Err(e) = wire_weaver_client::can::close_all().await {
            warn!("ww hub: closing the CAN buses failed: {e}");
        }
        // not the nodes again: one that is opening waits for `_settled`
        self.hub.close_devices(|key| !is_node(key)).await;
        // replies (to `handover`, `shutdown`) and `Disconnect`s still go out; hub.lock goes with `self`
        if tokio::time::timeout(EXIT_DRAIN, api_server).await.is_err() {
            warn!("ww hub: the API's clients took longer than {EXIT_DRAIN:?} to leave");
        }
        let drained = Instant::now() + EXIT_DRAIN;
        while self.hub.state.locked().connections > 0 && Instant::now() < drained {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        info!("ww hub exits: {exit:?}");
        exit
    }
}

/// Serves the API of a hub to clients in this process, which connect to `path`
/// ([wire_weaver_client::ClientConfig::in_process_path]), until `stop` completes or a client asks for a shutdown: for
/// tests and simulators, on a paused clock too. It is a hub beside the user's: it takes no `hub.lock`, serves no
/// tunnels to devices and never exits idle. The CAN buses it opened close with it.
///
/// `config`'s idle exit and its captures' wait are not used.
pub async fn serve_in_process(path: &str, config: &HubConfig, stop: impl Future<Output = ()>) {
    let hub = Hub::new(config, PathBuf::new());
    let listener =
        wire_weaver_server::in_process::InProcessListener::new(path, api::MAX_MESSAGE_LEN);
    let mut asked = hub.shutdown.subscribe();
    let stopped = async {
        tokio::select! {
            () = stop => hub.request_shutdown(),
            // the sender is in `hub`
            _ = asked.wait_for(Option::is_some) => {}
        }
        hub.api_closing_reason()
    };
    api::serve(hub.clone(), listener, stopped).await;
}

/// `hub.lock`, locked exclusively and with our pid written into it, or `None` when another hub holds it.
fn take_hub_lock(config: &HubConfig) -> io::Result<Option<File>> {
    let path = config.runtime_dir.join(HUB_LOCK);
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    file.set_len(0)?;
    writeln!(
        file,
        "pid = {}\nversion = {}\nstarted = {}",
        std::process::id(),
        config.version,
        unix_ms()
    )?;
    file.flush()?;
    Ok(Some(file))
}

/// A claim a client asks for.
struct Asked {
    path: Vec<u32>,
    resource: claims::Resource,
    purpose: String,
    ttl_s: Option<u32>,
    lend: bool,
}

/// Who connection `id` acts for (SRV-34): its client instance as the principal it connected as.
pub(crate) fn owner_of(state: &State, id: u32) -> claims::Owner {
    let instance = state
        .clients
        .get(&id)
        .and_then(|c| c.meta.as_ref())
        .map(|m| m.instance_id)
        .filter(|i| *i != 0);
    claims::Owner {
        // every connection is the hub's own OS user: the socket checks it (SRV-33/SRV-37 add others)
        principal: claims::Principal::LocalUser,
        instance: match instance {
            Some(i) => claims::Instance::Meta(i),
            None => claims::Instance::Connection(id),
        },
    }
}

/// Connection `id` as `Registry::clients` lists it.
pub(crate) fn client_entry(state: &State, id: u32) -> ww_hub_api::ClientEntryOwned {
    let c = state.clients.get(&id);
    let meta = c.and_then(|c| c.meta.clone()).unwrap_or_default();
    ww_hub_api::ClientEntryOwned {
        id,
        pid: c.and_then(|c| c.peer_pid).unwrap_or(meta.pid),
        program: meta.program.to_string(),
        kind: meta.kind.map(|k| format!("{k:?}")).unwrap_or_default(),
        user: meta.user.to_string(),
        host: meta.host.to_string(),
        instance_id: meta.instance_id,
        since_ms: c.map_or(0, |c| c.since_ms),
    }
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) struct Hub {
    pub(crate) state: Mutex<State>,
    shutdown: watch::Sender<Option<Exit>>,
    /// `Registry::events` of every connection that opened the stream
    pub(crate) events: Fanout<ww_hub_api::EventOwned>,
    pub(crate) started_ms: u64,
    pub(crate) started_by: String,
    pub(crate) idle_exit: Duration,
    pub(crate) socket: PathBuf,
    /// [HubConfig::version]
    pub(crate) version: String,
    /// `Hub::handover` agreed: links close with `DisconnectReason::HubHandover`
    handing_over: std::sync::atomic::AtomicBool,
    /// One slot per device key ever asked for, see [device::Slot]
    devices: Mutex<BTreeMap<String, device::Slot>>,
    /// CAN buses programs share (CBUS-22)
    buses: bus::Buses,
    linger: Duration,
    /// Clock sync of the open devices (SRV-31)
    pub(crate) steering: Mutex<sync::Steering>,
    /// `ClockSync::stats` of every connection that opened the stream
    pub(crate) sync_stats: Fanout<ww_hub_api::SyncEntryOwned>,
    /// Who the hub's steer points say they are from
    pub(crate) steerer: ww_timebase::SteererOwned,
    /// See [HubConfig::state_dir]
    pub(crate) state_dir: Option<PathBuf>,
    /// See [HubConfig::sync_options]
    pub(crate) sync_options: wire_weaver_client::clock_sync::Options,
    /// See [HubConfig::resolver]
    pub(crate) resolver: &'static Resolver,
    /// See [HubConfig::adopt_attach]
    pub(crate) adopt_attach: Duration,
    /// Adopted links whose program's tunnel hasn't connected yet (CLT-44), by adoption id
    pub(crate) adoptions: Mutex<std::collections::HashMap<u64, adopt::Waiting>>,
    /// Captures (SRV-64), `None` without a [CaptureHost]
    pub(crate) captures: Option<captures::Registry>,
}

pub(crate) struct State {
    pub(crate) clients: BTreeMap<u32, Client>,
    next_client: u32,
    /// Open connections of any kind; the hub is idle only without any
    connections: usize,
    /// When the last connection closed (or the hub started)
    last_active: Instant,
    /// `Hub::keep`: stay up until then
    keep_until: Option<Instant>,
    /// Devices the hub holds, with their tunnels
    pub(crate) open: BTreeMap<String, u32>,
    /// Claims on resources of devices (SRV-34)
    pub(crate) claims: claims::Claims,
    /// What the CAN nodes the hub opened told, by key
    pub(crate) can_nodes: BTreeMap<String, can_nodes::CanNode>,
}

/// Client ids stay below this: a forwarded request's tag carries its client in 31 bits (`device::direct_tag`), and a
/// capture's client map names the client by it.
const CLIENT_ID_END: u32 = 1 << 31;

impl State {
    fn new(now: Instant) -> State {
        State {
            clients: BTreeMap::new(),
            next_client: 1,
            connections: 0,
            last_active: now,
            keep_until: None,
            open: BTreeMap::new(),
            claims: Default::default(),
            can_nodes: BTreeMap::new(),
        }
    }

    /// Takes a claim for client `id`, its id. Every claim is taken here: one of a client that left while its request
    /// waited for the device would stay for good, since [Hub::client_left] dropped the client's claims before.
    fn grant(
        &mut self,
        id: u32,
        new: claims::NewClaim,
    ) -> Result<u32, Box<ww_hub_api::ClaimErrorOwned>> {
        if !self.clients.contains_key(&id) {
            // nobody is there to read which error it is
            return Err(ww_hub_api::ClaimErrorOwned::UnknownDevice.into());
        }
        (self.claims.claim(new, Instant::now(), unix_ms())).map(|c| c.id)
    }

    /// How long the hub has been idle at `now`: zero while connected, holding a device or kept, else since the last
    /// connection closed or `keep` ran out, whichever came later.
    fn idle_for(&self, now: Instant) -> Duration {
        if self.connections > 0 || !self.open.is_empty() || self.keep_until.is_some_and(|k| k > now)
        {
            return Duration::ZERO;
        }
        let since = match self.keep_until {
            Some(k) => k.max(self.last_active),
            None => self.last_active,
        };
        now - since
    }

    /// An id no connected client has, from 1 below [CLIENT_ID_END], wrapping.
    fn new_client_id(&mut self) -> u32 {
        let clients = &self.clients;
        free_id(&mut self.next_client, |id| clients.contains_key(&id))
    }
}

/// `next`, or the first after it that isn't `taken`, from 1 below [CLIENT_ID_END], wrapping; `next` moves past it.
fn free_id(next: &mut u32, taken: impl Fn(u32) -> bool) -> u32 {
    loop {
        let id = *next;
        *next = match id + 1 >= CLIENT_ID_END {
            true => 1,
            false => id + 1,
        };
        if !taken(id) {
            return id;
        }
    }
}

/// An exited hub's runtime doesn't wait for a blocking task that never returns (a save on a hung file system):
/// `shutdown_timeout` gives up on it, where dropping the runtime would wait for ever.
#[cfg(test)]
#[test]
fn shutdown_leaves_a_stuck_blocking_task() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (started_tx, started) = std::sync::mpsc::channel();
    let (_never, stuck) = std::sync::mpsc::channel::<()>();
    runtime.block_on(async {
        tokio::task::spawn_blocking(move || {
            started_tx.send(()).unwrap();
            let _ = stuck.recv();
        });
    });
    started.recv().unwrap();
    runtime.shutdown_timeout(Duration::ZERO);
}

#[cfg(test)]
#[test]
fn client_ids_stay_below_31_bits() {
    let mut next = CLIENT_ID_END - 2;
    assert_eq!(free_id(&mut next, |_| false), CLIENT_ID_END - 2);
    assert_eq!(free_id(&mut next, |_| false), CLIENT_ID_END - 1);
    // wraps, skipping ids still connected
    assert_eq!(free_id(&mut next, |id| id == 1), 2);
}

/// A program connected to the hub's API: the OS's pid for it, and what its link setup said (CLT-41) once up.
#[derive(Clone, Debug)]
pub(crate) struct Client {
    pub(crate) peer_pid: Option<u32>,
    pub(crate) meta: Option<ww_device::PeerMeta>,
    pub(crate) since_ms: u64,
}

/// [STARTED_BY_ENV], else the parent process's name (Linux), else empty.
fn started_by() -> String {
    if let Ok(by) = std::env::var(STARTED_BY_ENV) {
        return by;
    }
    #[cfg(target_os = "linux")]
    {
        let ppid = std::os::unix::process::parent_id();
        if let Ok(comm) = std::fs::read_to_string(format!("/proc/{ppid}/comm")) {
            return format!("{} (pid {ppid})", comm.trim());
        }
    }
    String::new()
}

impl Hub {
    /// The state of a hub with `config` that listens on `socket`.
    fn new(config: &HubConfig, socket: PathBuf) -> Arc<Hub> {
        let (shutdown, _) = watch::channel(None);
        Arc::new(Hub {
            state: Mutex::new(State::new(Instant::now())),
            devices: Mutex::new(BTreeMap::new()),
            buses: bus::Buses::default(),
            linger: config.linger,
            steering: Mutex::new(sync::Steering::new(config.sync, config.sync_linger)),
            sync_stats: Fanout::new(QUEUE_MAX),
            steerer: wire_weaver_client::clock_sync::steerer(Some(
                &wire_weaver_client::ClientMeta::new().program("ww hub"),
            )),
            state_dir: config.state_dir.clone(),
            sync_options: config.sync_options.clone(),
            shutdown,
            events: Fanout::new(QUEUE_MAX),
            started_ms: unix_ms(),
            started_by: started_by(),
            idle_exit: config.idle_exit,
            socket,
            version: config.version.clone(),
            handing_over: std::sync::atomic::AtomicBool::new(false),
            adopt_attach: config.adopt_attach,
            adoptions: Mutex::new(Default::default()),
            resolver: config.resolver,
            captures: config.captures.clone().map(captures::Registry::new),
        })
    }

    /// What `Hub::info` answers.
    pub(crate) fn info(&self) -> ww_hub_api::HubInfoOwned {
        ww_hub_api::HubInfoOwned {
            hub_version: self.version.clone(),
            // ww_hub is versioned with the framework crates (workspace version)
            ww_version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            exe: std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            started_ms: self.started_ms,
            socket: self.socket.display().to_string(),
        }
    }

    /// Seconds until the hub exits if nothing connects (`None`: it won't while connected or kept), and seconds left of
    /// `keep` (`None`: not kept).
    pub(crate) fn timers(&self) -> (u32, Option<u32>, Option<u32>, u32) {
        let state = self.state.locked();
        let now = Instant::now();
        let keep_left = state
            .keep_until
            .filter(|k| *k > now)
            .map(|k| secs_ceil(k - now));
        let exits_in = if state.connections > 0 || keep_left.is_some() {
            None
        } else {
            Some(secs_ceil(
                self.idle_exit.saturating_sub(now - state.last_active),
            ))
        };
        (
            self.idle_exit.as_secs().min(u32::MAX as u64) as u32,
            exits_in,
            keep_left,
            state.connections as u32,
        )
    }

    fn idle_for(&self) -> Duration {
        self.state.locked().idle_for(Instant::now())
    }

    /// Serves one accepted connection; `_guard` counted it at accept. A client of the hub's own API goes to its
    /// server through `api`.
    async fn connection(
        self: Arc<Self>,
        stream: ww_local_socket::Stream,
        peer: Peer,
        _guard: ConnectionGuard,
        mut api: api::Opened,
    ) {
        let (mut rx, mut tx) = stream.split();
        let preamble = match tokio::time::timeout(PREAMBLE_TIMEOUT, Preamble::read(&mut rx)).await {
            Err(_) => {
                debug!("ww hub: {peer:?} sent no preamble");
                return;
            }
            Ok(Err(PreambleError::UnsupportedVersion(v))) => {
                debug!("ww hub: preamble version {v} from {peer:?}");
                let _ = answer(&mut tx, &self.version, Status::PreambleVersion).await;
                return;
            }
            Ok(Err(PreambleError::UnknownTarget(t))) => {
                debug!("ww hub: preamble target {t} from {peer:?}");
                let _ = answer(&mut tx, &self.version, Status::UnknownTarget).await;
                return;
            }
            Ok(Err(e)) => {
                debug!("ww hub: bad preamble from {peer:?}: {e}");
                return;
            }
            Ok(Ok(p)) => p,
        };
        if let Err(not_served) = window::check(&preamble) {
            info!("ww hub: refusing {peer:?}: {not_served} not served");
            let _ = answer(&mut tx, &self.version, Status::Versions).await;
            return;
        }
        match preamble.target {
            // the hub serves its own API and its devices, no named services
            Target::Service(name) => {
                debug!("ww hub: service {name:?} asked by {peer:?}");
                let _ = answer(&mut tx, &self.version, Status::UnknownService).await;
            }
            Target::Hub => {
                if answer(&mut tx, &self.version, Status::Ok).await.is_err() {
                    return;
                }
                let (tx, rx, mut ended) = connection_medium(rx, tx, api::MAX_MESSAGE_LEN);
                let peer = wire_weaver_server::local_socket::peer_of(peer);
                if api.serve(tx, rx, peer).await.is_err() {
                    // the hub exits: its API takes no new clients
                    return;
                }
                // `_guard` counts the connection until the API's server is done with it
                ended.wait().await;
            }
            Target::Device(key) if preamble.adopt.is_some() => {
                let adoption = preamble.adopt.unwrap_or_default();
                let Some(w) = adopt::attach(&self, adoption, &key) else {
                    debug!(
                        "ww hub: {peer:?} came for adoption {adoption:#x} of {key}, which isn't waiting"
                    );
                    let _ = answer(&mut tx, &self.version, Status::UnknownDevice).await;
                    return;
                };
                let left = ClientLeft(&self, w.tunnel);
                if answer(&mut tx, &self.version, Status::Ok).await.is_ok() {
                    let id = w.tunnel;
                    info!("ww hub: client {id} ({peer:?}) goes on with its adopted link to {key}");
                    tunnel::serve(self.clone(), id, w.device, w.queue, rx, tx, peer).await;
                    info!("ww hub: client {id} left {key}");
                } else {
                    let _ = w.device.tx.send(device::ToDevice::Leave { id: w.tunnel });
                }
                drop(left);
            }
            Target::Device(key) => {
                let key = bus::device_key(&self, key);
                let id = self.client_joined(peer.pid);
                let _left = ClientLeft(&self, id);
                let queue = tunnel::TunnelQueue::new();
                match device::join(&self, &key, id, &queue).await {
                    Ok(handle) => {
                        if answer(&mut tx, &self.version, Status::Ok).await.is_ok() {
                            info!("ww hub: client {id} ({peer:?}) uses {key}");
                            tunnel::serve(self.clone(), id, handle, queue, rx, tx, peer).await;
                            info!("ww hub: client {id} left {key}");
                        } else {
                            let _ = handle.tx.send(device::ToDevice::Leave { id });
                        }
                    }
                    Err(status) => {
                        debug!("ww hub: {peer:?} asked for device {key:?}: {status}");
                        let _ = answer(&mut tx, &self.version, status).await;
                    }
                }
            }
        }
    }

    /// A new client, of the process `peer_pid` as the OS tells it.
    pub(crate) fn client_joined(&self, peer_pid: Option<u32>) -> u32 {
        let mut state = self.state.locked();
        let id = state.new_client_id();
        state.clients.insert(
            id,
            Client {
                peer_pid,
                meta: None,
                since_ms: unix_ms(),
            },
        );
        id
    }

    /// A new client id for another connection of the program behind client `like` (an adopted link's tunnel, CLT-44).
    pub(crate) fn client_like(&self, like: u32) -> u32 {
        let mut state = self.state.locked();
        let id = state.new_client_id();
        let peer_pid = state.clients.get(&like).and_then(|c| c.peer_pid);
        state.clients.insert(
            id,
            Client {
                peer_pid,
                meta: None,
                since_ms: unix_ms(),
            },
        );
        id
    }

    pub(crate) fn client_left(self: &Arc<Self>, id: u32) {
        // also from a connection's task unwinding ([ClientLeft]): a poisoned lock must not abort the process
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owner = owner_of(&state, id);
        state.clients.remove(&id);
        // the instance's last connection: its claims and its part in captures go (SRV-34, SRV-64)
        let last = !state.clients.keys().any(|c| owner_of(&state, *c) == owner);
        let gone = match last {
            true => state.claims.drop_owner(&owner),
            false => vec![],
        };
        drop(state);
        self.claims_released(&gone);
        if last {
            self.capture_owner_left(&owner);
        }
        self.events.send(ww_hub_api::EventOwned::ClientLeft { id });
    }

    /// Tells the registry's listeners that claims went; a lent device is returned, and opened again if the hub held
    /// it before.
    pub(crate) fn claims_released(self: &Arc<Self>, gone: &[claims::Claim]) {
        if !gone.is_empty() {
            self.claims_changed();
        }
        for c in gone {
            debug!("ww hub: claim {} on {} released", c.id, c.key);
            self.events.send(ww_hub_api::EventOwned::Released {
                key: c.key.clone(),
                id: c.id,
            });
            if let Some(lend) = c.lend {
                info!("ww hub: {} returned", c.key);
                self.events
                    .send(ww_hub_api::EventOwned::Returned { key: c.key.clone() });
                if lend.reopen {
                    let (hub, key) = (self.clone(), c.key.clone());
                    tokio::spawn(async move {
                        let msg = match lend.keep {
                            true => device::ToDevice::Keep,
                            false => device::ToDevice::Open,
                        };
                        if let Err(e) = hub.send_to_device(&key, msg).await {
                            debug!("ww hub: opening {key} again after its lend: {e}");
                        }
                    });
                }
            }
        }
    }

    /// A claim came or went: the clock steering looks whether a device is held whole now (SRV-32).
    fn claims_changed(&self) {
        // also from `client_left` while unwinding ([ClientLeft]): a poisoned lock must not abort the process
        self.steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .poke();
    }

    /// Drops the claims whose ttl ran out (checked as the hub goes, so a lent device is returned on time).
    fn expire_claims(self: &Arc<Self>) {
        let expired = self.state.locked().claims.expire(Instant::now());
        self.claims_released(&expired);
    }

    /// `Claims::lend` of client `id` (SRV-32): a root claim, then the device is closed (its tunnels told why) and
    /// stays closed until the claim goes. Returns once the device is closed.
    pub(crate) async fn lend(
        self: &Arc<Self>,
        id: u32,
        key: String,
        purpose: String,
        ttl_s: Option<u32>,
    ) -> Result<u32, Box<ww_hub_api::ClaimErrorOwned>> {
        if !device::has_transport(&key) {
            return Err(ww_hub_api::ClaimErrorOwned::UnknownDevice.into());
        }
        let asked = Asked {
            path: vec![],
            resource: claims::Resource::root(),
            purpose,
            ttl_s,
            lend: true,
        };
        // the root: any armed level is under it
        let claim_id = self.claim_past_levels(id, &key, asked).await?;
        self.claims_changed();
        // tunnels that come now are answered `Lent`: the claim is in
        let slot = self.device_slot(&key);
        let handle = slot.lock().await.take();
        let lend = match handle {
            Some(handle) => {
                let (done, closed) = tokio::sync::oneshot::channel();
                match handle.tx.send(device::ToDevice::Lend {
                    done,
                    why: tunnel::Closing::Lent,
                }) {
                    Ok(()) => closed.await.unwrap_or_default(),
                    // its task ends by itself (the device is gone)
                    Err(_) => claims::Lend::default(),
                }
            }
            None => claims::Lend::default(),
        };
        let still = {
            let mut state = self.state.locked();
            state.claims.set_lend(claim_id, lend);
            state.claims.lent(&key).is_some_and(|c| c.id == claim_id)
        };
        info!("ww hub: client {id} borrows {key} (claim {claim_id})");
        self.events.send(ww_hub_api::EventOwned::Claimed {
            key: key.clone(),
            id: claim_id,
        });
        self.events.send(ww_hub_api::EventOwned::Lent {
            key: key.clone(),
            id: claim_id,
        });
        if !still {
            // released while the device closed (the borrower left): it is returned already, open it again now
            if lend.reopen {
                let msg = match lend.keep {
                    true => device::ToDevice::Keep,
                    false => device::ToDevice::Open,
                };
                let _ = self.send_to_device(&key, msg).await;
            }
        }
        Ok(claim_id)
    }

    /// `Claims::give` of client `id` (CLT-97): a lend to the client's own program, refused while another program has
    /// a tunnel to the device. The device is closed before the tunnels, and not opened again when the claim goes.
    pub(crate) async fn give(
        self: &Arc<Self>,
        id: u32,
        key: String,
    ) -> Result<u32, Box<ww_hub_api::GiveErrorOwned>> {
        let slot = self.device_slot(&key);
        // held until the device's task has the lend: no tunnel joins meanwhile
        let mut guard = slot.lock().await;
        // spirit-level: allow(lock-held-across) the slot's async lock keeps tunnels from joining while the task answers; it answers from memory
        let tunnels = tunnels_of(guard.as_ref()).await?;
        let claim_id = self.claim_to_move(id, &key, &tunnels)?;
        let handle = guard.take();
        drop(guard);
        if let Some(handle) = handle {
            let (done, closed) = tokio::sync::oneshot::channel();
            if handle
                .tx
                .send(device::ToDevice::Lend {
                    done,
                    why: tunnel::Closing::Moved,
                })
                .is_ok()
            {
                // the task ends either way: closed, or gone with the device
                _ = closed.await;
            }
        }
        self.moved(id, key, claim_id);
        Ok(claim_id)
    }

    /// `Claims::give_live` of client `id` (CLT-98): [Hub::give] with the device's live link, once the device's task
    /// forwarded the `written` messages of the client's only tunnel to it. Refused with `NotLive` when the link can't
    /// go over live, the device kept open.
    pub(crate) async fn give_live(
        self: &Arc<Self>,
        id: u32,
        key: String,
        written: u64,
    ) -> Result<ww_hub_api::GivenBackOwned, Box<ww_hub_api::GiveErrorOwned>> {
        use ww_hub_api::GiveErrorOwned;
        let slot = self.device_slot(&key);
        // held until the device's task answered: no tunnel joins meanwhile
        let mut guard = slot.lock().await;
        // spirit-level: allow(lock-held-across) the slot's async lock keeps tunnels from joining while the task gives the link; it answers within its own timeouts
        let tunnels = tunnels_of(guard.as_ref()).await?;
        let claim_id = self.claim_to_move(id, &key, &tunnels)?;
        let not_live = |why: String| {
            if let Err(e) = self.release(id, claim_id) {
                warn!("ww hub: releasing claim {claim_id} of a move that stayed: {e:?}");
            }
            Box::new(GiveErrorOwned::NotLive { why })
        };
        let [tunnel] = tunnels[..] else {
            return Err(not_live(format!(
                "the program has {} tunnels to the device, not one",
                tunnels.len()
            )));
        };
        let Some(handle) = guard.as_ref() else {
            return Err(not_live("the device closed".into()));
        };
        let (done, given) = tokio::sync::oneshot::channel();
        _ = handle.tx.send(device::ToDevice::GiveBack {
            tunnel,
            written,
            done,
        });
        let given = match given.await {
            Ok(Ok(given)) => given,
            Ok(Err(why)) => return Err(not_live(why)),
            Err(_) => return Err(not_live("the device closed".into())),
        };
        // the task ended: the device is the program's
        drop(guard.take());
        drop(guard);
        self.moved(id, key, claim_id);
        Ok(ww_hub_api::GivenBackOwned {
            claim: claim_id,
            handover: given.handover,
            in_flight: given.in_flight,
        })
    }

    /// The claim of client `id` that moves device `key` into its program, refused while another program has one of
    /// `tunnels` to it (CLT-97).
    fn claim_to_move(
        self: &Arc<Self>,
        id: u32,
        key: &str,
        tunnels: &[u32],
    ) -> Result<u32, Box<ww_hub_api::GiveErrorOwned>> {
        use ww_hub_api::GiveErrorOwned;
        let (claimed, expired) = {
            let mut state = self.state.locked();
            let owner = owner_of(&state, id);
            let others: Vec<_> = tunnels
                .iter()
                .filter(|t| owner_of(&state, **t) != owner)
                .map(|t| client_entry(&state, *t))
                .collect();
            if !others.is_empty() {
                return Err(GiveErrorOwned::InUse { clients: others }.into());
            }
            let expired = state.claims.expire(Instant::now());
            let new = claims::NewClaim {
                key: key.to_owned(),
                path: vec![],
                resource: claims::Resource::root(),
                purpose: "moving it into its own process".to_owned(),
                owner,
                holder: client_entry(&state, id),
                ttl_s: None,
                lend: true,
            };
            let claimed = state.grant(id, new);
            (claimed, expired)
        };
        self.claims_released(&expired);
        let claim_id = claimed.map_err(|e| match *e {
            ww_hub_api::ClaimErrorOwned::InUse { claim }
            | ww_hub_api::ClaimErrorOwned::Overlap { claim } => GiveErrorOwned::Claimed { claim },
            _ => GiveErrorOwned::NotOpen,
        })?;
        self.claims_changed();
        Ok(claim_id)
    }

    /// Device `key` moved into the program of client `id` under claim `claim_id`: returned, the device stays closed,
    /// the program holds it directly by then.
    fn moved(self: &Arc<Self>, id: u32, key: String, claim_id: u32) {
        self.state
            .locked()
            .claims
            .set_lend(claim_id, claims::Lend::default());
        info!("ww hub: client {id} moves {key} into its own process (claim {claim_id})");
        self.events.send(ww_hub_api::EventOwned::Claimed {
            key: key.clone(),
            id: claim_id,
        });
        self.events
            .send(ww_hub_api::EventOwned::Lent { key, id: claim_id });
    }

    /// The claim device `key` is lent out with, as `in use by ..` text.
    pub(crate) fn lent_to(&self, key: &str) -> Option<String> {
        self.state.locked().claims.lent(key).map(|c| c.by())
    }

    /// Whether the hub leaves the clock of device `key` alone: a program holds the whole device (a root claim, a lend),
    /// e.g. for a firmware update (SRV-32).
    /// The hub's steering (SRV-31) asks it whenever claims change ([Hub::claims_changed]).
    pub(crate) fn steering_paused(&self, key: &str) -> bool {
        self.state.locked().claims.root_held(key)
    }

    /// Takes a claim for client `id`, unless another program has armed a level at, above or under its path (SRV-122):
    /// a claim would keep that program's calls out while it is answerable for the level.
    async fn claim_past_levels(
        self: &Arc<Self>,
        id: u32,
        key: &str,
        asked: Asked,
    ) -> Result<u32, Box<ww_hub_api::ClaimErrorOwned>> {
        let claim = |levels: &[levels::Standing]| {
            let mut state = self.state.locked();
            let expired = state.claims.expire(Instant::now());
            let owner = owner_of(&state, id);
            let held = levels
                .iter()
                .filter(|held| owner_of(&state, held.tunnel) != owner)
                .find(|held| claims::meets(held, &asked.path));
            if let Some(held) = held {
                let holder = client_entry(&state, held.tunnel);
                let claim = claims::armed_entry(held, key, holder);
                return (
                    Err(ww_hub_api::ClaimErrorOwned::InUse { claim }.into()),
                    expired,
                );
            }
            let new = claims::NewClaim {
                key: key.to_owned(),
                path: asked.path,
                resource: asked.resource,
                purpose: asked.purpose,
                owner,
                holder: client_entry(&state, id),
                ttl_s: asked.ttl_s,
                lend: asked.lend,
            };
            let claimed = state.grant(id, new);
            (claimed, expired)
        };
        let slot = self.devices.locked().get(key).cloned();
        let device = match slot {
            Some(slot) => slot.lock().await.as_ref().map(|h| h.device.clone()),
            None => None,
        };
        let (claimed, expired) = match device {
            Some(device) => device.with_levels(claim),
            // not open: nobody has a level armed through the hub
            None => claim(&[]),
        };
        self.claims_released(&expired);
        claimed
    }

    /// `Claims::claim` of client `id` (SRV-34): what the resource is comes from the device's API, so the device is
    /// opened if the hub doesn't hold it yet.
    pub(crate) async fn claim(
        self: &Arc<Self>,
        id: u32,
        key: String,
        path: Vec<u32>,
        purpose: String,
        ttl_s: Option<u32>,
    ) -> Result<u32, Box<ww_hub_api::ClaimErrorOwned>> {
        // a lent device isn't opened for its API: the lend is in the way of everyone else, its own holder may claim
        // its root again
        let lent = {
            let state = self.state.locked();
            let owner = owner_of(&state, id);
            match state.claims.lent(&key) {
                Some(c) if c.owner != owner => {
                    return Err(ww_hub_api::ClaimErrorOwned::InUse { claim: c.entry() }.into());
                }
                Some(_) => true,
                None => false,
            }
        };
        let bundle = match lent {
            true => None,
            false => {
                let (reply, bundle) = tokio::sync::oneshot::channel();
                if self
                    .send_to_device(&key, device::ToDevice::Bundle { reply })
                    .await
                    .is_err()
                {
                    return Err(ww_hub_api::ClaimErrorOwned::UnknownDevice.into());
                }
                tokio::time::timeout(BUNDLE_TIMEOUT, bundle)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
            }
        };
        let resource = claims::resolve(bundle.as_deref(), &path)?;
        let asked = Asked {
            path,
            resource,
            purpose,
            ttl_s,
            lend: false,
        };
        let claimed = self.claim_past_levels(id, &key, asked).await;
        if let Ok(claim_id) = claimed {
            self.claims_changed();
            debug!("ww hub: client {id} claimed {claim_id} on {key}");
            self.events
                .send(ww_hub_api::EventOwned::Claimed { key, id: claim_id });
        }
        claimed
    }

    /// `Claims::release` of client `id`.
    pub(crate) fn release(
        self: &Arc<Self>,
        id: u32,
        claim: u32,
    ) -> Result<(), ww_hub_api::ReleaseError> {
        let mut state = self.state.locked();
        let owner = owner_of(&state, id);
        let gone = state.claims.release(&owner, claim)?;
        drop(state);
        self.claims_released(&[gone]);
        Ok(())
    }

    /// `Claims::claims`: the ones held on `key`.
    pub(crate) fn claims_on(self: &Arc<Self>, key: &str) -> Vec<ww_hub_api::ClaimEntryOwned> {
        let mut state = self.state.locked();
        let expired = state.claims.expire(Instant::now());
        let entries = state
            .claims
            .on_device(key)
            .map(claims::Claim::entry)
            .collect();
        drop(state);
        self.claims_released(&expired);
        entries
    }

    /// The client's link came up: what it said about itself (CLT-41).
    pub(crate) fn client_up(&self, id: u32, meta: Option<ww_device::PeerMeta>) {
        let program = meta
            .as_ref()
            .map(|m| m.program.to_string())
            .unwrap_or_default();
        if let Some(c) = self.state.locked().clients.get_mut(&id) {
            c.meta = meta;
        }
        self.events
            .send(ww_hub_api::EventOwned::ClientJoined { id, program });
    }

    /// The slot of the device behind `key`, made on first use.
    pub(crate) fn device_slot(&self, key: &str) -> device::Slot {
        self.devices
            .locked()
            .entry(key.to_string())
            .or_default()
            .clone()
    }

    /// How long the device `key` stays open after its last tunnel left: [HubConfig::linger], or
    /// [HubConfig::sync_linger] while the hub steers its clock; `None` forever. A CAN node always goes after the
    /// linger: it would keep the interface of its whole bus.
    pub(crate) fn linger_for(&self, key: &str) -> Option<Duration> {
        if bus::CanKey::parse(key).is_some() {
            return Some(self.linger);
        }
        let steering = self.steering.locked();
        match steering.steering(key) {
            true => steering.linger.map(|l| l.max(self.linger)),
            false => Some(self.linger),
        }
    }

    /// Tells the open devices whose key `picks` picks to close; one that closes already ignores it.
    async fn close_devices(&self, picks: impl Fn(&str) -> bool) {
        let devices = self.devices.locked().clone();
        for (_, slot) in devices.iter().filter(|(key, _)| picks(key)) {
            if let Some(handle) = slot.lock().await.as_ref() {
                let _ = handle.tx.send(device::ToDevice::Close);
            }
        }
    }

    /// The lingers changed: every open device's task looks at its own again.
    pub(crate) async fn recheck_lingers(&self) {
        let slots: Vec<_> = self.devices.locked().values().cloned().collect();
        for slot in slots {
            if let Some(handle) = slot.lock().await.as_ref() {
                let _ = handle.tx.send(device::ToDevice::Recheck);
            }
        }
    }

    pub(crate) fn device_opened(&self, key: &str) {
        self.state.locked().open.insert(key.to_string(), 0);
        self.events.send(ww_hub_api::EventOwned::Opened {
            key: key.to_string(),
        });
    }

    pub(crate) fn device_closed(&self, key: &str) {
        sync::stop(self, key);
        let mut state = self.state.locked();
        state.open.remove(key);
        state.last_active = Instant::now();
        drop(state);
        self.events.send(ww_hub_api::EventOwned::Closed {
            key: key.to_string(),
        });
    }

    pub(crate) fn tunnels_changed(&self, key: &str, tunnels: usize) {
        if let Some(n) = self.state.locked().open.get_mut(key) {
            *n = tunnels as u32;
        }
    }

    /// `Registry::take`: open the device now and keep it open without clients.
    pub(crate) async fn take(self: &Arc<Self>, key: &str) -> Result<(), Status> {
        self.send_to_device(key, device::ToDevice::Keep).await
    }

    /// Sends `msg` to the device's task, opening the device first if the hub doesn't hold it.
    async fn send_to_device(
        self: &Arc<Self>,
        key: &str,
        msg: device::ToDevice,
    ) -> Result<(), Status> {
        let slot = self.device_slot(key);
        let mut guard = slot.lock().await;
        let msg = match guard.as_ref() {
            Some(handle) => match handle.tx.send(msg) {
                Ok(()) => return Ok(()),
                // the task is ending: a new one gets it
                Err(e) => e.0,
            },
            None => msg,
        };
        if self.lent_to(key).is_some() {
            return Err(Status::Lent);
        }
        // spirit-level: allow(lock-held-across) the slot's async lock is held until the device's task is in it, so one task opens a device; the send is an unbounded channel's and never waits
        let handle = device::open(self, key, slot.clone()).await?;
        let _ = handle.tx.send(msg);
        *guard = Some(handle);
        Ok(())
    }

    pub(crate) fn keep(&self, seconds: u32) {
        let mut state = self.state.locked();
        state.keep_until =
            (seconds > 0).then(|| Instant::now() + Duration::from_secs(seconds as u64));
    }

    pub(crate) fn request_shutdown(&self) {
        self.shutdown.send_replace(Some(Exit::Shutdown));
    }

    /// Whether the hub is on its way out, by a handover or a shutdown: its programs go on through the next one.
    pub(crate) fn is_exiting(&self) -> bool {
        self.handing_over.load(std::sync::atomic::Ordering::Relaxed)
            || self.shutdown.borrow().is_some()
    }

    /// Why links close when the hub exits: a handover tells clients to reconnect to the next hub.
    pub(crate) fn closing_reason(&self) -> ww_device::ww_link::DisconnectReason {
        if self.handing_over.load(std::sync::atomic::Ordering::Relaxed) {
            ww_device::ww_link::DisconnectReason::HubHandover
        } else {
            ww_device::ww_link::DisconnectReason::RequestByUser
        }
    }

    /// Why clients of the hub's API are disconnected when the hub exits: a handover tells them to reconnect to the
    /// next hub.
    fn api_closing_reason(&self) -> DisconnectReason {
        if self.handing_over.load(std::sync::atomic::Ordering::Relaxed) {
            DisconnectReason::HubHandover
        } else {
            DisconnectReason::Shutdown
        }
    }

    /// `Hub::handover(socket)` (SRV-30): hands over to the hub listening on `socket` if it is strictly newer, then
    /// exits ([Exit::Handover]): no more connections, `Event::Handover` to the registry's listeners, every link closed
    /// with `DisconnectReason::HubHandover`, devices closed, `hub.lock` released.
    pub(crate) async fn handover(&self, socket: &str) -> Result<(), ww_hub_api::HandoverError> {
        use ww_hub_api::HandoverError;
        let path = std::path::Path::new(socket);
        let theirs = match tokio::time::timeout(PREAMBLE_TIMEOUT, hub_version_at(path)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                info!("ww hub: handover to {socket}: {e}");
                return Err(HandoverError::Unreachable);
            }
            Err(_) => return Err(HandoverError::Unreachable),
        };
        if !strictly_newer(&theirs, &self.version) {
            info!(
                "ww hub {}: not handing over to {theirs}, not newer",
                self.version
            );
            return Err(HandoverError::NotNewer);
        }
        info!(
            "ww hub {}: handing over to {theirs} on {socket}",
            self.version
        );
        self.handing_over
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.events.send(ww_hub_api::EventOwned::Handover);
        self.shutdown.send_replace(Some(Exit::Handover));
        Ok(())
    }
}

/// What the hub on `path` says its version is, from its preamble answer.
async fn hub_version_at(path: &std::path::Path) -> io::Result<String> {
    let (stream, _) = ww_local_socket::connect(path).await?;
    let (mut rx, mut tx) = stream.split();
    tx.write_all(&Preamble::new(Target::Hub).encode()).await?;
    Answer::read(&mut rx)
        .await
        .map(|a| a.hub_version)
        .map_err(io::Error::other)
}

/// `a` is a later version than `b` (SemVer precedence); one that doesn't parse is newer than nothing.
pub fn strictly_newer(a: &str, b: &str) -> bool {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => a > b,
        _ => false,
    }
}

/// Asks the hub on `socket` to hand over to us on `temp`, then waits for its `hub.lock`.
async fn take_over_from(
    config: &HubConfig,
    socket: &std::path::Path,
    temp: &std::path::Path,
) -> Result<File, TakeOverError> {
    use wire_weaver_client::hub::HubClient;
    let hub = HubClient::config(|c| {
        c.hub_api_at(socket.display().to_string())
            .hub_reconnect(None)
    })
    .connect()
    .await
    .map_err(|_| TakeOverError::NotRunning)?;
    let running = hub
        .info()
        .call()
        .await
        .map(|i| i.hub_version)
        .unwrap_or_default();
    match hub.handover(temp.display().to_string()).call().await {
        Ok(()) => {}
        Err(wire_weaver_client::CallError::Device(ww_hub_api::HandoverError::NotNewer)) => {
            return Err(TakeOverError::NotNewer { running });
        }
        Err(e) => return Err(TakeOverError::Refused(format!("{e:?}"))),
    }
    // our connection goes, so the running hub isn't kept waiting for it
    drop(hub);
    let deadline = Instant::now() + HANDOVER_LOCK_TIMEOUT;
    loop {
        if let Some(lock) = take_hub_lock(config)? {
            return Ok(lock);
        }
        if Instant::now() >= deadline {
            return Err(TakeOverError::LockNotReleased);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn secs_ceil(d: Duration) -> u32 {
    (d.as_millis().div_ceil(1000)).min(u32::MAX as u128) as u32
}

async fn answer(tx: &mut WriteHalf, version: &str, status: Status) -> io::Result<()> {
    tx.write_all(&Answer::new(status, version).encode()).await
}

/// Ends client `.1`'s presence when its connection's task ends, however it ends (a panic too): its entry, claims and
/// parts in captures never outlive it.
struct ClientLeft<'a>(&'a Arc<Hub>, u32);

impl Drop for ClientLeft<'_> {
    fn drop(&mut self) {
        self.0.client_left(self.1);
    }
}

/// Counts a connection while it lives, so the hub isn't idle meanwhile.
struct ConnectionGuard(Arc<Hub>);

impl ConnectionGuard {
    fn new(hub: Arc<Hub>) -> Self {
        hub.state.locked().connections += 1;
        ConnectionGuard(hub)
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        // also while unwinding: a poisoned lock must not abort the process
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.connections -= 1;
        state.last_active = Instant::now();
    }
}

/// The ids of the tunnels to the open device `handle`, or `NotOpen`.
async fn tunnels_of(
    handle: Option<&device::DeviceHandle>,
) -> Result<Vec<u32>, Box<ww_hub_api::GiveErrorOwned>> {
    use ww_hub_api::GiveErrorOwned;
    let Some(handle) = handle else {
        return Err(GiveErrorOwned::NotOpen.into());
    };
    let (reply, tunnels) = tokio::sync::oneshot::channel();
    if handle.tx.send(device::ToDevice::Tunnels { reply }).is_err() {
        return Err(GiveErrorOwned::NotOpen.into());
    }
    let Ok(tunnels) = tunnels.await else {
        return Err(GiveErrorOwned::NotOpen.into());
    };
    Ok(tunnels)
}

#[cfg(test)]
mod tests;
