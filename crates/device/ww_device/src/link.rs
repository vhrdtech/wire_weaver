//! Sans-IO device side of [ww_link]: link setup, version check, frame accumulation window, pings and
//! peer timeout. No IO, no timers, no allocations — the caller feeds received messages and time, and
//! drains messages to send.
//!
//! ```text
//!  medium ──► framer ──(kind, payload)──► handle_message ──► Received::Data ──► backend
//!                                         handle_timeout
//!  medium ◄── framer ◄──(kind, payload)── poll_transmit  ◄── (control replies, pings, flushes)
//!                                         poll_event     ──► LinkEvent::Up / Down
//! ```
//!
//! Data written by the application (backend replies, stream updates) goes straight into the framer,
//! bypassing the core; only [DeviceLink::check_send] and [DeviceLink::on_data_written] are needed for it.
//!
//! [LinkTable] is the same for a medium several hosts share (a bus, UDP): a session per sender, each with its own
//! [ConnectionId], so that replies go only to the host that asked (TR-28). [DeviceLink] is its table of one.

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::time::Duration;

use ww_link::{
    ApiHashPair, CompactVersion, DeviceInfo, DisconnectReason, FullVersion, Generations, Hello,
    ImageFacts, Kind, PEER_TIMEOUT_MS, PING_INTERVAL_MS, Role, WireVersion, payload,
};

use wire_weaver::{ConnectionId, NodeId, Peer};

use crate::fmt::{debug, error, info, trace, warn};
use crate::time::Instant;

/// This build's generations, sent in the device's [Hello].
const GENERATIONS: Generations = Generations::this_build(ww_client_server::GENERATION);

/// Deadlines this close to `now` are considered due, to avoid spinning on tiny sleeps.
const TIMER_TOLERANCE_US: u64 = 10;

/// Everything that is reported to the host in [DeviceInfo] and link timings.
#[derive(Clone)]
pub struct LinkConfig<'a> {
    /// User API crate name and version, reported to the host for display: nothing decides on it.
    pub user_api_version: FullVersion<'a>,
    /// Wire version of the user API root (EVO-25), the API crate's `*_WIRE_VERSION`: a host on the same line
    /// connects, a host on another line is refused, and the host checks `#[since]` against its revision. `None`
    /// only where the version isn't known, like a hub fronting a device built before it existed: a host with a
    /// generated client is refused, a dynamic one connects.
    pub user_api_wire: Option<WireVersion>,
    /// Hash of the user API, from generated `api_hash()`.
    pub api_hash: ApiHashPair<'a>,
    /// What this firmware image chose at build time, from generated `image_facts()`.
    pub image_facts: ImageFacts,
    /// Usually `ww_client_server::COMPACT_VERSION`.
    pub api_model_version: CompactVersion,
    /// The server reads `ww_client_server`'s request contexts and `RequestKind::Cancel` (SRV-47), told to the host
    /// in [DeviceInfo::request_context]: a host server that acts on them, never a firmware (its `ww_client_server`
    /// without `std` reads neither). `false` from [LinkConfig::new].
    pub request_context: bool,
    /// Frames of requests a host may have in flight (TR-37), told to it in [DeviceInfo::rx_frames]: on CAN, what the
    /// controller's receive FIFO holds, less one for a ping and divided by the hosts that talk to the device at once.
    /// 0 from [LinkConfig::new]: hosts don't limit themselves, for a medium with flow control.
    pub rx_frames: u8,
    /// Data messages are accumulated into one frame for this long before the frame is sent.
    /// Host is told to use the same value. Zero: what was written goes out at the next chance to send, no timer runs.
    pub accumulation_time: Duration,
    /// Ping is sent if nothing else was sent for this long.
    pub ping_interval: Duration,
    /// Host is considered gone if nothing was received from it for this long.
    pub peer_timeout: Duration,
}

impl<'a> LinkConfig<'a> {
    /// Config with default timings: 1ms accumulation window, ping and peer timeout from [ww_link].
    pub fn new(
        user_api_version: FullVersion<'a>,
        user_api_wire: WireVersion,
        api_hash: ApiHashPair<'a>,
        image_facts: ImageFacts,
        api_model_version: CompactVersion,
    ) -> Self {
        LinkConfig {
            user_api_version,
            user_api_wire: Some(user_api_wire),
            api_hash,
            image_facts,
            api_model_version,
            request_context: false,
            rx_frames: 0,
            accumulation_time: Duration::from_millis(1),
            ping_interval: Duration::from_millis(PING_INTERVAL_MS),
            peer_timeout: Duration::from_millis(PEER_TIMEOUT_MS),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Phase {
    /// Medium is not usable (e.g., USB cable disconnected or not configured by the host).
    Down,
    /// Medium is usable, waiting for a host to go through link setup.
    Idle,
    /// Link setup done, data flows.
    Up,
}

/// Link state changes, see [DeviceLink::poll_event].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum LinkEvent {
    /// A compatible host went through link setup.
    Up,
    /// Link is no longer up.
    Down(DownReason),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DownReason {
    /// Host sent Disconnect.
    Disconnect(DisconnectReason),
    /// Nothing received from the host for [LinkConfig::peer_timeout], not even a part of a message.
    PeerTimeout,
    /// Host started link setup again without disconnecting first (e.g., host application crashed and restarted).
    NewSession,
    /// Medium went down or a write failed.
    Transport,
    /// [DeviceLink::disconnect] was called.
    Local(DisconnectReason),
    /// Every session of a [LinkTable] was up and another host's hello took over this one, heard from longest ago.
    Evicted,
}

/// What the application should act on, see [DeviceLink::handle_message].
#[derive(Debug)]
pub enum Received<'m> {
    /// `ww_client_server` request bytes for the backend.
    Data(&'m [u8]),
    /// Send `data` back `repeat` times, see [loopback_reply](crate::loopback_reply).
    Loopback {
        repeat: u32,
        seq: u32,
        data: &'m [u8],
    },
}

/// See [DeviceLink::poll_transmit].
#[derive(Debug, PartialEq, Eq)]
pub enum Transmit<'s> {
    /// A host started link setup: start a new session in the transmit framer (`Tx::new_session` in
    /// `ww_framer`, [MessageTx::new_session](crate::MessageTx::new_session)), dropping whatever is left of the
    /// previous one (a frame being filled, a half-sent message), so that the reply starts in a fresh frame.
    NewSession,
    /// Write this message into the framer.
    Message { kind: u8, bytes: &'s [u8] },
    /// Send the device's hello in the medium's frozen frame, alone and outside the framer
    /// ([MessageTx::write_hello](crate::MessageTx::write_hello)).
    Hello(Hello),
    /// Send the current frame now, even if not full. No-op when nothing is pending.
    Flush,
}

/// Why a message cannot be sent right now, see [DeviceLink::check_send].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SendError {
    /// Link is not up, nobody would receive it.
    NotConnected,
    /// Longer than the host accepts.
    TooBig,
    /// Write failed, link is going down.
    Transport,
}

/// Control messages waiting for [DeviceLink::poll_transmit]. A handful of flags instead of a queue,
/// as the device only ever sends a few kinds of them.
struct Pending {
    new_session: bool,
    nop: bool,
    hello: bool,
    device_info: bool,
    link_ready: bool,
    disconnect: Option<DisconnectReason>,
    ping: bool,
    flush: bool,
}

impl Pending {
    const fn new() -> Self {
        Pending {
            new_session: false,
            nop: false,
            hello: false,
            device_info: false,
            link_ready: false,
            disconnect: None,
            ping: false,
            flush: false,
        }
    }

    fn is_empty(&self) -> bool {
        !(self.new_session
            || self.nop
            || self.hello
            || self.device_info
            || self.link_ready
            || self.disconnect.is_some()
            || self.ping
            || self.flush)
    }
}

/// Who the connected host says it is, from [ww_link::LinkSetup::client_meta]: free text cut to
/// [PeerMeta::STR_LEN] bytes each, so it fits a few dozen bytes of RAM. For logging, nothing should decide on it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PeerMeta {
    pub program: wire_weaver::shrink_wrap::ArrayString<{ PeerMeta::STR_LEN }>,
    pub user: wire_weaver::shrink_wrap::ArrayString<{ PeerMeta::STR_LEN }>,
    pub host: wire_weaver::shrink_wrap::ArrayString<{ PeerMeta::STR_LEN }>,
    pub kind: Option<ww_link::ClientKind>,
    pub pid: u32,
    pub instance_id: u64,
    /// The program's own version, free text, empty if it sent none (CLT-55: kept for skew checks).
    pub app_version: wire_weaver::shrink_wrap::ArrayString<{ PeerMeta::STR_LEN }>,
}

impl PeerMeta {
    /// Longest program, user and host kept; longer ones are cut at a character boundary.
    pub const STR_LEN: usize = 24;

    #[cfg(not(all(feature = "brief-link", not(feature = "std"))))]
    fn set_from_wire(&mut self, meta: &ww_link::ClientMeta<'_>) {
        self.program = cut(meta.program);
        self.user = cut(meta.user);
        self.host = cut(meta.host);
        self.kind = Some(meta.kind);
        self.pid = meta.pid;
        self.instance_id = meta.instance_id;
        self.app_version = cut(meta.app_version);
    }
}

/// The host's user API version from [ww_link::LinkSetup::host_user_version] (CLT-55), kept per session so that
/// version skew between a device and its hosts can be seen: the crate (cut to [PeerVersion::CRATE_ID_LEN] bytes,
/// empty for a dynamic host that works through introspection) and its SemVer numbers, without a pre-release tag, and
/// the wire version its client was generated from ([ww_link::LinkSetup::host_user_wire], EVO-25).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PeerVersion {
    pub crate_id: wire_weaver::shrink_wrap::ArrayString<{ PeerVersion::CRATE_ID_LEN }>,
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    /// `None` from a dynamic host.
    pub wire: Option<WireVersion>,
    /// Wire version of the host's `ww_client_server` ([ww_link::LinkSetup::host_model_wire], SRV-47): which error
    /// kinds it reads. `None` from a host built before it existed.
    pub model_wire: Option<WireVersion>,
}

impl PeerVersion {
    /// Longest crate id kept; a longer one is cut at a character boundary.
    pub const CRATE_ID_LEN: usize = 32;

    #[cfg(not(all(feature = "brief-link", not(feature = "std"))))]
    fn from_wire(
        version: &ww_link::FullVersion<'_>,
        wire: Option<WireVersion>,
        model_wire: Option<WireVersion>,
    ) -> Self {
        PeerVersion {
            crate_id: cut(version.crate_id),
            major: version.version.major.0,
            minor: version.version.minor.0,
            patch: version.version.patch.0,
            wire,
            model_wire,
        }
    }
}

#[cfg(not(all(feature = "brief-link", not(feature = "std"))))]
fn cut<const N: usize>(s: &str) -> wire_weaver::shrink_wrap::ArrayString<N> {
    let mut end = s.len().min(N);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    // fits by construction; `get`, not `s[..end]`: the slice's panic path would pull core's unicode tables (4.5 KB)
    // into the firmware
    s.get(..end)
        .and_then(|s| s.try_into().ok())
        .unwrap_or_default()
}

#[cfg(all(feature = "brief-link", not(feature = "std")))]
use payload::{SetupBrief as Setup, setup_brief as read_setup};
#[cfg(not(all(feature = "brief-link", not(feature = "std"))))]
use {payload::link_setup as read_setup, ww_link::LinkSetup as Setup};

/// One host's session in a [LinkTable]: link setup, its timers and what is waiting to be sent to it.
struct Session<K> {
    /// The sender this session belongs to, `None` while the slot is free.
    key: Option<K>,
    /// Given at every hello, see [LinkTable::connection].
    connection: ConnectionId,
    phase: Phase,
    remote_max_message_len: u32,
    /// Setup token of the host's current session ([ww_link::Message::Hello]), 0 before one.
    token: u64,
    /// The current session's hello had every generation of this device: only then is its [ww_link::LinkSetup]
    /// taken.
    generations_match: bool,
    peer_meta: Option<PeerMeta>,
    peer_version: Option<PeerVersion>,
    pending: Pending,
    /// The connection the event is about: a session taken over by another host reports its old one going down.
    event: Option<(ConnectionId, LinkEvent)>,

    /// Last message from this sender, also while idle: the idle slot heard from longest ago is taken first.
    last_rx_at: Option<Instant>,
    /// Set when data was written but not yet flushed, waiting for more messages to fill the frame.
    unflushed_since: Option<Instant>,
    next_ping_at: Option<Instant>,
    /// A program is in charge of a level on this session, see [LinkTable::set_holds].
    #[cfg(feature = "arming")]
    holds: bool,
}

impl<K> Session<K> {
    const fn new() -> Self {
        Session {
            key: None,
            connection: ConnectionId::LOCAL,
            phase: Phase::Down,
            remote_max_message_len: 0,
            token: 0,
            generations_match: false,
            peer_meta: None,
            peer_version: None,
            pending: Pending::new(),
            event: None,
            last_rx_at: None,
            unflushed_since: None,
            next_ping_at: None,
            #[cfg(feature = "arming")]
            holds: false,
        }
    }

    fn is_up(&self) -> bool {
        self.phase == Phase::Up
    }

    /// Up, and a program is in charge of a level on it (SRV-122): no other host takes its slot.
    #[inline(always)]
    fn is_kept(&self) -> bool {
        #[cfg(feature = "arming")]
        let holds = self.holds;
        #[cfg(not(feature = "arming"))]
        let holds = false;
        holds && self.is_up()
    }

    // out of line: what it decodes would be in the frame that every handler runs on
    #[inline(never)]
    fn handle<'m>(
        &mut self,
        config: &LinkConfig<'_>,
        next_connection: &mut u32,
        now: Instant,
        kind: u8,
        payload: &'m [u8],
    ) -> Option<Received<'m>> {
        let Some(kind) = Kind::from_repr(kind) else {
            warn!("ignoring a link message of the unknown kind {}", kind);
            return None;
        };
        // each kind is decoded where it is handled: moving a message of any kind around costs flash
        match kind {
            Kind::Data0 => {
                if self.phase != Phase::Up {
                    warn!("data before link is up, ignoring");
                    return None;
                }
                if payload.is_empty() {
                    return None;
                }
                return Some(Received::Data(payload));
            }
            Kind::Data1 => warn!("ignoring data on unused channel 1"),
            Kind::Nop | Kind::Ping => {}
            Kind::Hello => {
                let Ok(hello) = payload::hello(payload) else {
                    // a host from before the hello (its setup token alone) still understands this refusal
                    warn!("host without a hello, refusing: incompatible link version");
                    self.go_idle(DownReason::NewSession);
                    self.pending.disconnect = Some(DisconnectReason::IncompatibleVersion);
                    return None;
                };
                if self.phase == Phase::Up {
                    warn!("link setup while link is up, previous host session did not disconnect");
                    self.go_idle(DownReason::NewSession);
                }
                debug!("Hello");
                self.token = hello.token;
                // replies still on their way to the previous session are dropped, not sent to this one
                *next_connection = next_connection.wrapping_add(1).max(1);
                self.connection = ConnectionId(*next_connection);
                // the reply starts in a fresh frame, nothing of the previous session goes before it
                self.pending.new_session = true;
                // Nop is flushed alone first: if USB data toggle bits are messed up after
                // re-connection, the first packet might get lost and this ensures it's not the hello.
                self.pending.nop = true;
                // the device's hello always goes back: a host of other generations learns from it which layer
                // differs, and gets nothing it can't read after it
                self.pending.hello = true;
                let mismatch = GENERATIONS.mismatch(&hello.generations);
                self.generations_match = mismatch.is_none();
                match mismatch {
                    None => self.pending.device_info = true,
                    Some(m) => warn!(
                        "host speaks {} gen {}, this device gen {}: link setup stops at the hello",
                        m.layer.name(),
                        m.theirs,
                        m.ours
                    ),
                }
            }
            Kind::LinkSetup => {
                let Ok(setup) = read_setup(payload) else {
                    warn!("ignoring a malformed LinkSetup");
                    return None;
                };
                self.link_setup(config, now, &setup);
            }
            Kind::Disconnect => {
                let Ok((_, reason)) = payload::disconnect(payload) else {
                    warn!("ignoring a malformed Disconnect");
                    return None;
                };
                if self.phase == Phase::Up {
                    info!("host disconnected: {:?}", reason);
                    self.go_idle(DownReason::Disconnect(reason));
                } else {
                    // leftover from a previous session
                    debug!("ignoring Disconnect while not connected");
                }
            }
            #[cfg(all(feature = "brief-link", not(feature = "std")))]
            Kind::Loopback => debug!("ignoring a loopback test"),
            #[cfg(not(all(feature = "brief-link", not(feature = "std"))))]
            Kind::Loopback => {
                let Ok((repeat, seq, data)) = payload::loopback(kind, payload) else {
                    warn!("ignoring a malformed Loopback");
                    return None;
                };
                if self.phase == Phase::Up {
                    return Some(Received::Loopback { repeat, seq, data });
                }
            }
            Kind::GetStats => {
                // TODO(SRV-11): link statistics
            }
            Kind::Data2
            | Kind::DeviceInfo
            | Kind::LinkReady
            | Kind::Stats
            | Kind::DevicePing
            | Kind::DeviceLoopback => {
                debug!("ignoring a message to a host");
            }
        }
        None
    }

    fn link_setup(&mut self, config: &LinkConfig<'_>, now: Instant, setup: &Setup<'_>) {
        if setup.token != self.token || setup.token == 0 || !self.generations_match {
            if setup.token == 0 || setup.token == self.token {
                // a host without a hello, or one whose generations differ and that goes on anyway
                warn!("host without a matching hello, refusing: incompatible link version");
                self.go_idle(DownReason::NewSession);
                self.pending.disconnect = Some(DisconnectReason::IncompatibleVersion);
            } else {
                // from a previous host session, the current one sent its own hello since
                debug!("ignoring LinkSetup with a stale token");
            }
            return;
        }
        // a host without generated client code works with the API dynamically, via introspection; any other
        // host must be of this API and on this device's wire line (EVO-25), whatever its crate version
        let dynamic_host = setup.host_user_version.crate_id.is_empty();
        let ours = config.user_api_wire;
        let same_api = is_crate(
            setup.host_user_version.crate_id,
            config.user_api_version.crate_id,
        );
        let compatible = dynamic_host
            || (same_api
                && setup
                    .host_user_wire
                    .zip(ours)
                    .is_some_and(|(theirs, ours)| theirs.same_line(&ours)));
        if compatible {
            info!(
                "host connected: {:?} {:?}",
                setup.host_user_version, setup.host_user_wire
            );
            self.remote_max_message_len = setup.host_max_message_len;
            self.set_peer(setup);
            self.pending.link_ready = true;
            if self.phase != Phase::Up {
                self.phase = Phase::Up;
                self.event = Some((self.connection, LinkEvent::Up));
                self.next_ping_at = Some(now + config.ping_interval);
            }
        } else {
            match setup.host_user_wire {
                Some(theirs) => warn!(
                    "host of {:?} on {:?} tried to connect, this device is on {:?}",
                    setup.host_user_version, theirs, ours
                ),
                None => warn!(
                    "host without a wire version tried to connect, this device is on {:?}: {:?}",
                    ours, setup.host_user_version
                ),
            }
            self.go_idle(DownReason::NewSession);
            self.pending.disconnect = Some(DisconnectReason::IncompatibleVersion);
        }
    }

    fn handle_timeout(&mut self, config: &LinkConfig<'_>, now: Instant) {
        if self.phase != Phase::Up {
            return;
        }
        if is_due(self.last_rx_at.map(|t| t + config.peer_timeout), now) {
            warn!("nothing received from host for too long, link down");
            self.go_idle(DownReason::PeerTimeout);
            return;
        }
        if is_due(
            self.unflushed_since.map(|t| t + config.accumulation_time),
            now,
        ) {
            self.pending.flush = true;
            self.unflushed_since = None;
        } else if is_due(self.next_ping_at, now) {
            self.pending.ping = true;
            self.next_ping_at = None; // restarted on flush
        }
    }

    fn poll_timeout(&self, config: &LinkConfig<'_>) -> Option<Instant> {
        if self.phase != Phase::Up {
            return None;
        }
        let peer_timeout = self.last_rx_at.map(|t| t + config.peer_timeout);
        let flush = self.unflushed_since.map(|t| t + config.accumulation_time);
        earliest(earliest(peer_timeout, flush), self.next_ping_at)
    }

    #[cfg(all(feature = "brief-link", not(feature = "std")))]
    fn set_peer(&mut self, _setup: &Setup<'_>) {}

    #[cfg(not(all(feature = "brief-link", not(feature = "std"))))]
    fn set_peer(&mut self, setup: &Setup<'_>) {
        // filled in place: a `PeerMeta` built and moved in is a 136-byte copy
        match &setup.client_meta {
            Some(meta) => self.peer_meta.get_or_insert_default().set_from_wire(meta),
            None => self.peer_meta = None,
        }
        self.peer_version = Some(PeerVersion::from_wire(
            &setup.host_user_version,
            setup.host_user_wire,
            setup.host_model_wire,
        ));
    }

    // out of line, as `handle` is
    #[inline(never)]
    fn poll_transmit<'s>(
        &mut self,
        config: &LinkConfig<'s>,
        max_message_len: u32,
        now: Instant,
        scratch: &'s mut [u8],
    ) -> Option<Transmit<'s>> {
        if self.pending.new_session {
            self.pending.new_session = false;
            return Some(Transmit::NewSession);
        }
        // each kind is written where it is known: a message of any kind takes the code of all of them into the firmware
        let (kind, bytes) = if self.pending.nop {
            self.pending.nop = false;
            (Kind::Nop, Ok(&[][..]))
        } else if self.pending.flush {
            self.on_flushed(config, now);
            return Some(Transmit::Flush);
        } else if self.pending.hello {
            self.pending.hello = false;
            // sent on its own, nothing to flush after it
            return Some(Transmit::Hello(Hello {
                role: Role::Device,
                generations: GENERATIONS,
                token: self.token,
            }));
        } else if self.pending.device_info {
            self.pending.device_info = false;
            let info = DeviceInfo {
                dev_link_version: ww_link::LINK_VERSION,
                api_model_version: config.api_model_version,
                user_api_version: config.user_api_version,
                hash: config.api_hash,
                dev_max_message_len: max_message_len,
                packet_accumulation_time_us: match config.accumulation_time {
                    // not `as_micros`: its 128-bit product takes flash
                    time if time.as_secs() == 0 => {
                        time.subsec_micros().try_into().unwrap_or(u16::MAX)
                    }
                    _ => u16::MAX,
                },
                token: self.token,
                image_facts: config.image_facts,
                user_api_wire: config.user_api_wire,
                request_context: config.request_context,
                rx_frames: config.rx_frames,
            };
            let bytes = payload::write_device_info(&info, scratch);
            (Kind::DeviceInfo, bytes)
        } else if self.pending.link_ready {
            self.pending.link_ready = false;
            let bytes = payload::write_link_ready(self.token, scratch);
            (Kind::LinkReady, bytes)
        } else if let Some(reason) = self.pending.disconnect.take() {
            let bytes = payload::write_disconnect(Role::Device, reason, scratch);
            (Kind::Disconnect, bytes)
        } else if self.pending.ping {
            self.pending.ping = false;
            (Kind::DevicePing, Ok(&[][..]))
        } else {
            return None;
        };
        // control messages are flushed right away
        self.pending.flush = true;
        match bytes {
            Ok(bytes) => Some(Transmit::Message {
                kind: kind as u8,
                bytes,
            }),
            Err(_) => {
                // dropped, the next call goes on with the rest
                error!("scratch buffer is too small for {:?}", kind);
                Some(Transmit::Flush)
            }
        }
    }

    fn on_flushed(&mut self, config: &LinkConfig<'_>, now: Instant) {
        if !self.pending.flush && self.unflushed_since.is_none() {
            // nothing went to this host: its next ping stays due when it was
            return;
        }
        self.pending.flush = false;
        self.unflushed_since = None;
        if self.phase == Phase::Up {
            self.next_ping_at = Some(now + config.ping_interval);
        }
    }

    /// Gives the session to a new sender.
    fn assign(&mut self, key: K) {
        self.key = Some(key);
        self.pending = Pending::new();
        self.peer_meta = None;
        self.peer_version = None;
        self.token = 0;
        self.generations_match = false;
        self.last_rx_at = None;
    }

    fn go_idle(&mut self, reason: DownReason) {
        if self.phase == Phase::Up {
            self.event = Some((self.connection, LinkEvent::Down(reason)));
        }
        self.phase = Phase::Idle;
        self.remote_max_message_len = 0;
        self.unflushed_since = None;
        self.next_ping_at = None;
    }
}

/// The sender key of a medium several hosts share ([LinkTable]), as the `CallContext` of a request names its peer.
pub trait SessionKey: Copy + PartialEq {
    /// Who sent a request, as the transport saw it.
    fn peer(&self) -> Peer;
}

/// A medium with one host: nothing tells it apart.
impl SessionKey for () {
    fn peer(&self) -> Peer {
        Peer::Unknown
    }
}

/// A bus node id (CAN, RS-485).
impl SessionKey for u8 {
    fn peer(&self) -> Peer {
        Peer::Node(NodeId(*self as u16))
    }
}

/// A bus node id (CAN, RS-485).
impl SessionKey for u16 {
    fn peer(&self) -> Peer {
        Peer::Node(NodeId(*self))
    }
}

/// An IP address and port (UDP).
impl SessionKey for core::net::SocketAddr {
    fn peer(&self) -> Peer {
        Peer::Addr(*self)
    }
}

/// A link state change of one session, see [LinkTable::poll_event].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SessionEvent {
    /// The session's slot in the table.
    pub slot: usize,
    /// The connection the event is about, see [LinkTable::connection]: for [DownReason::NewSession] and
    /// [DownReason::Evicted] the one that went down, not the one now in the slot.
    pub connection: ConnectionId,
    pub event: LinkEvent,
}

/// Sans-IO device side of [ww_link] for a medium several hosts share (a bus, UDP, TR-28): up to `N` sessions at
/// once, each with its own link setup, pings, peer timeout and accumulation window. A session belongs to the sender
/// `K` the medium tells apart (a CAN or RS-485 node id, a UDP address, `()` on a medium with one sender) and is
/// told apart above the link by its [ConnectionId], new at every hello, so that a reply of a call goes only to the
/// session that asked, and is dropped when that session is gone.
///
/// Slots are taken as follows:
/// - a message from a sender that has a session goes to it;
/// - a message from a new sender takes a free slot;
/// - else a host's hello takes the idle session heard from longest ago that has nothing left to send, and when
///   every session is up, the up one heard from longest ago, which goes down with [DownReason::Evicted]. A session
///   on which a program armed a level (SRV-122) stays, and the new host isn't served. Anything else from a new
///   sender is dropped.
///
/// A table of no sessions (`N = 0`) is for a device that only serves Chorus: hosts can't connect to it, and the code
/// for sessions is left out.
///
/// [DeviceLink] is the table of one session on a medium with one sender (USB, RTT, a WebSocket).
pub struct LinkTable<'a, K, const N: usize> {
    config: LinkConfig<'a>,
    /// Maximum message length this device can receive, reported to the host.
    max_message_len: u32,
    transport_up: bool,
    /// The last [ConnectionId] given, see [LinkTable::connection].
    next_connection: u32,
    /// See [LinkTable::set_send_limit].
    #[cfg(feature = "send-limit")]
    send_limit: Option<core::time::Duration>,
    sessions: [Session<K>; N],
}

impl<'a, K: Copy + PartialEq, const N: usize> LinkTable<'a, K, N> {
    /// `max_message_len` is the longest message this device can receive (reported to the host),
    /// usually determined by the receive buffer size.
    pub const fn new(config: LinkConfig<'a>, max_message_len: usize) -> Self {
        LinkTable {
            config,
            max_message_len: if max_message_len > u32::MAX as usize {
                u32::MAX
            } else {
                max_message_len as u32
            },
            transport_up: false,
            next_connection: 0,
            #[cfg(feature = "send-limit")]
            send_limit: None,
            sessions: [const { Session::new() }; N],
        }
    }

    /// [new](Self::new) in place: builds the table in `slot` (a `static`'s `MaybeUninit`, a `StaticCell`'s
    /// `uninit()`), each session written where it stays, never on the stack on the way (TR-28).
    pub fn init<'s>(
        slot: &'s mut MaybeUninit<Self>,
        config: LinkConfig<'a>,
        max_message_len: usize,
    ) -> &'s mut Self {
        // every field is written below: a new one fails to compile here until it is
        let _ = |s: Self| {
            let LinkTable {
                config: _,
                max_message_len: _,
                transport_up: _,
                next_connection: _,
                #[cfg(feature = "send-limit")]
                    send_limit: _,
                sessions: _,
            } = s;
        };
        let at = slot.as_mut_ptr();
        // SAFETY: every field written in place, each through its own pointer; an array of `N` items is `N` items one
        // after the other
        unsafe {
            addr_of_mut!((*at).config).write(config);
            addr_of_mut!((*at).max_message_len)
                .write(max_message_len.min(u32::MAX as usize) as u32);
            addr_of_mut!((*at).transport_up).write(false);
            addr_of_mut!((*at).next_connection).write(0);
            #[cfg(feature = "send-limit")]
            addr_of_mut!((*at).send_limit).write(None);
            let sessions = addr_of_mut!((*at).sessions).cast::<Session<K>>();
            for i in 0..N {
                sessions.add(i).write(Session::new());
            }
            slot.assume_init_mut()
        }
    }

    /// A table of `N2` sessions with this one's config and message limit, its sessions left behind.
    pub(crate) fn with_sessions<const N2: usize>(self) -> LinkTable<'a, K, N2> {
        LinkTable {
            #[cfg(feature = "send-limit")]
            send_limit: self.send_limit,
            ..LinkTable::new(self.config, self.max_message_len as usize)
        }
    }

    /// The index of the session in `slot`: 0 when the table holds one, so that a one-session firmware has no bounds
    /// check or slot arithmetic.
    #[inline(always)]
    const fn idx(slot: usize) -> usize {
        if N == 1 { 0 } else { slot }
    }

    pub fn config(&self) -> &LinkConfig<'a> {
        &self.config
    }

    /// Maximum message length this device accepts, reported to the hosts.
    pub fn max_message_len(&self) -> usize {
        self.max_message_len as usize
    }

    /// Whether the medium is usable, see [Self::on_transport_up].
    pub fn is_transport_up(&self) -> bool {
        self.transport_up
    }

    /// Phase of the session in `slot`: [Phase::Down] while the medium is, [Phase::Idle] for a free slot.
    pub fn phase(&self, slot: usize) -> Phase {
        self.sessions[Self::idx(slot)].phase
    }

    pub fn is_up(&self, slot: usize) -> bool {
        self.sessions[Self::idx(slot)].is_up()
    }

    /// Whether any session is up.
    pub fn any_up(&self) -> bool {
        self.sessions.iter().any(Session::is_up)
    }

    /// The sender of the session in `slot`, `None` for a free slot.
    pub fn key(&self, slot: usize) -> Option<K> {
        self.sessions[Self::idx(slot)].key
    }

    /// The connection of the session in `slot`: new at every hello (from 1, [ConnectionId::LOCAL] is never given),
    /// so that what was meant for a previous session of the slot is told apart. Requests of the session carry it
    /// in their `CallContext`, their replies are sent only to it.
    pub fn connection(&self, slot: usize) -> ConnectionId {
        self.sessions[Self::idx(slot)].connection
    }

    /// Whether `connection` was a session of this link and is down. `false` for a number it never gave, such as a bus
    /// node's or [ConnectionId::LOCAL].
    pub fn is_gone(&self, connection: ConnectionId) -> bool {
        let is_given = connection != ConnectionId::LOCAL && connection.0 <= self.next_connection;
        is_given && self.slot_of(connection).is_none()
    }

    /// The slot of the session that is up on `connection`, `None` once it went down.
    pub fn slot_of(&self, connection: ConnectionId) -> Option<usize> {
        if N == 1 {
            let s = &self.sessions[0];
            return (s.is_up() && s.connection == connection).then_some(0);
        }
        self.sessions
            .iter()
            .position(|s| s.is_up() && s.connection == connection)
    }

    /// Who the host of the session in `slot` (or, after it went down, of its last one) said it is, `None` if it
    /// sent nothing (a host built before [ww_link::ClientMeta]). Set before [LinkEvent::Up] is reported.
    pub fn peer_meta(&self, slot: usize) -> Option<&PeerMeta> {
        self.sessions[Self::idx(slot)].peer_meta.as_ref()
    }

    /// The user API version the host of the session in `slot` (or, after it went down, of its last one) connected
    /// with (CLT-55), `None` before the first link setup. Set before [LinkEvent::Up] is reported.
    pub fn peer_version(&self, slot: usize) -> Option<&PeerVersion> {
        self.sessions[Self::idx(slot)].peer_version.as_ref()
    }

    /// Maximum message length the host of the session in `slot` accepts, valid while it is up.
    pub fn remote_max_message_len(&self, slot: usize) -> usize {
        self.sessions[Self::idx(slot)].remote_max_message_len as usize
    }

    /// The message limit of the session in `slot` while it is up: the smaller of this device's and the host's
    /// (CLT-55). Messages either way are at most this long; [Self::check_send] refuses a longer one.
    pub fn agreed_max_message_len(&self, slot: usize) -> usize {
        self.max_message_len
            .min(self.sessions[Self::idx(slot)].remote_max_message_len) as usize
    }

    /// Medium became usable (e.g., USB configured by the host).
    pub fn on_transport_up(&mut self, now: Instant) {
        let _ = now;
        if !self.transport_up {
            debug!("transport up");
            self.transport_up = true;
            for s in &mut self.sessions {
                s.phase = Phase::Idle;
            }
        }
    }

    /// Medium went down or a write failed. Every session goes down, anything pending is dropped and the slots
    /// are freed.
    pub fn on_transport_down(&mut self) {
        if self.transport_up {
            debug!("transport down");
            self.transport_up = false;
            for s in &mut self.sessions {
                s.go_idle(DownReason::Transport);
                s.phase = Phase::Down;
                s.pending = Pending::new();
                s.key = None;
            }
        }
    }

    /// Feed one de-framed link message (framer `user_kind` and payload) from `key`. Returns what the application
    /// should act on and the slot of the session it came on.
    pub fn handle_message<'m>(
        &mut self,
        now: Instant,
        key: K,
        kind: u8,
        payload: &'m [u8],
    ) -> Option<(usize, Received<'m>)> {
        if N == 0 {
            return None;
        }
        if !self.transport_up {
            warn!("message received while transport is down, ignoring");
            return None;
        }
        // told from the kind and the role byte alone, so that the message is decoded where it is handled and not moved
        // there (550 bytes of flash on Cortex-M0+)
        let sender = ww_link::sender_of(kind, payload);
        // any hello but a device's starts a session, a malformed one to be refused
        let starts_session = kind == Kind::Hello as u8 && sender != Some(Role::Device);
        if sender != Some(Role::Host) && !starts_session {
            // of the session the other way, where this node is the host, or of none: it neither takes a slot nor keeps
            // a session alive
            trace!("a message of kind {} not from a host, ignoring", kind);
            return None;
        }
        let slot = self.slot_for(key, starts_session)?;
        let s = &mut self.sessions[Self::idx(slot)];
        s.last_rx_at = Some(now);
        s.handle(&self.config, &mut self.next_connection, now, kind, payload)
            .map(|received| (slot, received))
    }

    /// Says whether a program is in charge of a level on the session in `slot`: a new host never takes the place of one that is
    /// up then.
    #[cfg(feature = "arming")]
    pub(crate) fn set_holds(&mut self, slot: usize, holds: bool) {
        self.sessions[Self::idx(slot)].holds = holds;
    }

    /// From now on a write to the medium is given up when it takes longer than `limit` (SRV-122).
    #[cfg(feature = "send-limit")]
    pub(crate) fn set_send_limit(&mut self, limit: core::time::Duration) {
        self.send_limit = Some(limit);
    }

    /// How long a write to the medium may take, `None` for as long as the medium lets it.
    #[cfg(feature = "send-limit")]
    pub(crate) fn send_limit(&self) -> Option<core::time::Duration> {
        self.send_limit
    }

    /// The slot for a message from `key`, see the [type docs](Self).
    fn slot_for(&mut self, key: K, starts_session: bool) -> Option<usize> {
        if N == 1 {
            // the only session, without the search below
            let s = &mut self.sessions[0];
            match s.key {
                Some(k) if k == key => return Some(0),
                None => {}
                Some(_) if !starts_session || s.is_kept() => return None,
                Some(_) if s.is_up() => s.go_idle(DownReason::Evicted),
                Some(_) if s.pending.is_empty() => {}
                Some(_) => return None,
            }
            s.assign(key);
            return Some(0);
        }
        // one pass, a plain loop: iterator chains over the table cost 300 bytes of flash on Cortex-M0+ (TR-28)
        let mut free = None;
        let mut idle: Option<(usize, Option<Instant>)> = None;
        let mut up: Option<(usize, Option<Instant>)> = None;
        for (slot, s) in self.sessions.iter().enumerate() {
            let oldest = match s.key {
                Some(k) if k == key => return Some(slot),
                None => {
                    free = free.or(Some(slot));
                    continue;
                }
                Some(_) if !starts_session || s.is_kept() => continue,
                Some(_) if s.is_up() => &mut up,
                // a straggler of an evicted host must not take the slot of a host in link setup
                Some(_) if s.pending.is_empty() => &mut idle,
                Some(_) => continue,
            };
            if oldest.is_none_or(|(_, at)| s.last_rx_at < at) {
                *oldest = Some((slot, s.last_rx_at));
            }
        }
        let slot = match (free, idle, up) {
            (Some(slot), _, _) | (None, Some((slot, _)), _) => slot,
            (None, None, Some((slot, _))) => {
                warn!("every session is taken, the one heard from longest ago goes down");
                self.sessions[Self::idx(slot)].go_idle(DownReason::Evicted);
                slot
            }
            (None, None, None) => {
                debug!("message from a new sender while every session is taken, dropping");
                return None;
            }
        };
        self.sessions[Self::idx(slot)].assign(key);
        Some(slot)
    }

    /// Feed when [Self::poll_timeout] deadline is reached. Calling it earlier is harmless.
    pub fn handle_timeout(&mut self, now: Instant) {
        for s in &mut self.sessions {
            s.handle_timeout(&self.config, now);
        }
    }

    /// Earliest instant at which [Self::handle_timeout] should be called, None if nothing is scheduled.
    ///
    /// Only valid after [Self::poll_transmit] returned None.
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.sessions
            .iter()
            .fold(None, |at, s| earliest(at, s.poll_timeout(&self.config)))
    }

    /// Next control message to write into the framer for the session in the returned slot, encoded into `scratch`,
    /// or a request to flush. Call until None after every input.
    pub fn poll_transmit<'s>(
        &mut self,
        now: Instant,
        scratch: &'s mut [u8],
    ) -> Option<(usize, Transmit<'s>)>
    where
        'a: 's,
    {
        if N == 0 {
            return None;
        }
        // a session with something pending always has something to transmit
        let slot = if N == 1 {
            0
        } else {
            self.sessions.iter().position(|s| !s.pending.is_empty())?
        };
        let transmit = self.sessions[Self::idx(slot)].poll_transmit(
            &self.config,
            self.max_message_len,
            now,
            scratch,
        )?;
        Some((slot, transmit))
    }

    /// Whether [Self::poll_transmit] would return something.
    pub fn wants_transmit(&self) -> bool {
        self.sessions.iter().any(|s| !s.pending.is_empty())
    }

    /// Link state change of a session since the last call, if any. Only the latest one of each session is kept.
    pub fn poll_event(&mut self) -> Option<SessionEvent> {
        self.sessions.iter_mut().enumerate().find_map(|(slot, s)| {
            s.event.take().map(|(connection, event)| SessionEvent {
                slot,
                connection,
                event,
            })
        })
    }

    /// Check before writing a data message of `len` bytes into the framer for the session in `slot`.
    pub fn check_send(&self, slot: usize, len: usize) -> Result<(), SendError> {
        if N == 0 || !self.sessions[Self::idx(slot)].is_up() {
            return Err(SendError::NotConnected);
        }
        if len > self.agreed_max_message_len(slot) {
            return Err(SendError::TooBig);
        }
        Ok(())
    }

    /// The longest message a connected host takes, no limit while none is connected: a longer one is refused by
    /// every session ([SendError::TooBig]), for as long as they last.
    pub(crate) fn longest_message(&self) -> usize {
        let up = (0..N).filter(|&slot| self.sessions[slot].is_up());
        up.map(|slot| self.agreed_max_message_len(slot))
            .max()
            .unwrap_or(usize::MAX)
    }

    /// Send what was written to the session in `slot` so far with the next [Self::poll_transmit] instead of at the
    /// end of the accumulation window, e.g. the reply to an urgent request (CLT-50). No-op if nothing is waiting to
    /// be flushed.
    pub fn flush_now(&mut self, slot: usize) {
        let s = &mut self.sessions[Self::idx(slot)];
        if s.unflushed_since.is_some() {
            s.pending.flush = true;
        }
    }

    /// The framer was flushed for the session in `slot` outside of [Self::poll_transmit], e.g., right after a
    /// deferred reply (SRV-42) or before it was switched to another session: ends the accumulation window and
    /// restarts the ping timer, as a [Transmit::Flush] does. No-op if nothing was waiting to be flushed.
    pub fn on_flushed(&mut self, slot: usize, now: Instant) {
        self.sessions[Self::idx(slot)].on_flushed(&self.config, now);
    }

    /// A data message was written into the framer for the session in `slot`, starts the accumulation window. A window
    /// of zero ends with it: the next [Self::poll_transmit] flushes, without a timer.
    pub fn on_data_written(&mut self, slot: usize, now: Instant) {
        let s = &mut self.sessions[Self::idx(slot)];
        if s.unflushed_since.is_none() {
            s.unflushed_since = Some(now);
        }
        s.pending.flush |= self.config.accumulation_time.is_zero();
    }

    /// Framer kind of the data messages a device sends.
    pub const fn data_kind() -> u8 {
        Kind::Data2 as u8
    }

    /// Tell every host that the device is going away (e.g., rebooting to perform a firmware update).
    /// Disconnect is sent on the next [Self::poll_transmit].
    pub fn disconnect(&mut self, reason: DisconnectReason) {
        for s in &mut self.sessions {
            if s.is_up() {
                s.go_idle(DownReason::Local(reason));
                s.pending.disconnect = Some(reason);
            }
        }
    }
}

/// Sans-IO device side of [ww_link] on a medium with one host at a time (USB, RTT, a WebSocket): the
/// [LinkTable] of one session, with its slot left out of every call. On a medium that numbers its hosts (CAN) `K` is
/// the host's key, and the session is of the host that said hello last.
pub struct DeviceLink<'a, K = ()>(LinkTable<'a, K, 1>);

impl<'a> DeviceLink<'a> {
    /// `max_message_len` is the longest message this device can receive (reported to the host),
    /// usually determined by the receive buffer size.
    pub const fn new(config: LinkConfig<'a>, max_message_len: usize) -> Self {
        Self::keyed(config, max_message_len)
    }

    /// Feed one de-framed link message (framer `user_kind` and payload).
    pub fn handle_message<'m>(
        &mut self,
        now: Instant,
        kind: u8,
        payload: &'m [u8],
    ) -> Option<Received<'m>> {
        self.handle_message_from(now, (), kind, payload)
    }

    /// Framer kind of the data messages a device sends.
    pub const fn data_kind() -> u8 {
        Kind::Data2 as u8
    }
}

impl<'a, K: SessionKey> DeviceLink<'a, K> {
    /// [new](DeviceLink::new) on a medium that numbers its hosts.
    pub(crate) const fn keyed(config: LinkConfig<'a>, max_message_len: usize) -> Self {
        DeviceLink(LinkTable::new(config, max_message_len))
    }

    /// See [LinkTable::set_holds].
    #[cfg(feature = "arming")]
    pub(crate) fn set_holds(&mut self, holds: bool) {
        self.0.set_holds(0, holds);
    }

    /// See [LinkTable::set_send_limit].
    #[cfg(feature = "send-limit")]
    pub(crate) fn set_send_limit(&mut self, limit: core::time::Duration) {
        self.0.set_send_limit(limit);
    }

    /// See [LinkTable::send_limit].
    #[cfg(feature = "send-limit")]
    pub(crate) fn send_limit(&self) -> Option<core::time::Duration> {
        self.0.send_limit()
    }

    /// The table of one session underneath.
    pub fn table(&self) -> &LinkTable<'a, K, 1> {
        &self.0
    }

    /// The host of the current session, or of the last one once it went down.
    pub fn host(&self) -> Option<K> {
        self.0.key(0)
    }

    /// Whether the medium is usable, see [Self::on_transport_up].
    pub fn is_transport_up(&self) -> bool {
        self.0.is_transport_up()
    }

    /// Who the host of the current (or, after [LinkEvent::Down], the last) session said it is, `None` if it sent
    /// nothing (a host built before [ww_link::ClientMeta]). Set before [LinkEvent::Up] is reported.
    pub fn peer_meta(&self) -> Option<&PeerMeta> {
        self.0.peer_meta(0)
    }

    /// The user API version the host of the current (or, after [LinkEvent::Down], the last) session connected with
    /// (CLT-55), `None` before the first link setup. Set before [LinkEvent::Up] is reported.
    pub fn peer_version(&self) -> Option<&PeerVersion> {
        self.0.peer_version(0)
    }

    pub fn phase(&self) -> Phase {
        self.0.phase(0)
    }

    pub fn is_up(&self) -> bool {
        self.0.is_up(0)
    }

    /// The connection of the current session, see [LinkTable::connection].
    pub fn connection(&self) -> ConnectionId {
        self.0.connection(0)
    }

    pub fn config(&self) -> &LinkConfig<'a> {
        self.0.config()
    }

    /// Maximum message length this device accepts, reported to the host.
    pub fn max_message_len(&self) -> usize {
        self.0.max_message_len()
    }

    /// Maximum message length the host accepts, valid when the link is up.
    pub fn remote_max_message_len(&self) -> usize {
        self.0.remote_max_message_len(0)
    }

    /// The link's message limit while it is up: the smaller of this device's and the host's (CLT-55). Messages
    /// either way are at most this long; [Self::check_send] refuses a longer one.
    pub fn agreed_max_message_len(&self) -> usize {
        self.0.agreed_max_message_len(0)
    }

    /// Medium became usable (e.g., USB configured by the host).
    pub fn on_transport_up(&mut self, now: Instant) {
        self.0.on_transport_up(now)
    }

    /// Medium went down or a write failed. Anything pending is dropped.
    pub fn on_transport_down(&mut self) {
        self.0.on_transport_down()
    }

    /// Bytes of a message that is not complete yet arrived: a sign of life as a message is one, so that a long
    /// message on a slow link does not look like silence. Nothing before link setup is done.
    pub fn on_bytes(&mut self, now: Instant) {
        for s in &mut self.0.sessions {
            if s.is_up() {
                s.last_rx_at = Some(now);
            }
        }
    }

    /// Feed one de-framed link message `host` sent.
    pub fn handle_message_from<'m>(
        &mut self,
        now: Instant,
        host: K,
        kind: u8,
        payload: &'m [u8],
    ) -> Option<Received<'m>> {
        self.0
            .handle_message(now, host, kind, payload)
            .map(|(_, received)| received)
    }

    /// Feed when [Self::poll_timeout] deadline is reached. Calling it earlier is harmless.
    pub fn handle_timeout(&mut self, now: Instant) {
        self.0.handle_timeout(now)
    }

    /// Earliest instant at which [Self::handle_timeout] should be called, None if nothing is scheduled.
    ///
    /// Only valid after [Self::poll_transmit] returned None.
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.0.poll_timeout()
    }

    /// Next control message to write into the framer, encoded into `scratch`, or a request to flush.
    /// Call until None after every input.
    pub fn poll_transmit<'s>(&mut self, now: Instant, scratch: &'s mut [u8]) -> Option<Transmit<'s>>
    where
        'a: 's,
    {
        self.0.poll_transmit(now, scratch).map(|(_, t)| t)
    }

    /// Whether [Self::poll_transmit] would return something.
    pub fn wants_transmit(&self) -> bool {
        self.0.wants_transmit()
    }

    /// Link state change since the last call, if any. Only the latest one is kept.
    pub fn poll_event(&mut self) -> Option<LinkEvent> {
        self.0.poll_event().map(|e| e.event)
    }

    /// Check before writing a data message of `len` bytes into the framer.
    pub fn check_send(&self, len: usize) -> Result<(), SendError> {
        self.0.check_send(0, len)
    }

    /// Send what was written so far with the next [Self::poll_transmit] instead of at the end of the accumulation
    /// window, e.g. the reply to an urgent request (CLT-50). No-op if nothing is waiting to be flushed.
    pub fn flush_now(&mut self) {
        self.0.flush_now(0)
    }

    /// The framer was flushed outside of [Self::poll_transmit], e.g., right after a deferred reply (SRV-42): ends
    /// the accumulation window and restarts the ping timer, as a [Transmit::Flush] does. No-op if nothing was waiting
    /// to be flushed.
    pub fn on_flushed(&mut self, now: Instant) {
        self.0.on_flushed(0, now)
    }

    /// A data message was written into the framer, starts the accumulation window.
    pub fn on_data_written(&mut self, now: Instant) {
        self.0.on_data_written(0, now)
    }

    /// Tell the host that the device is going away (e.g., rebooting to perform a firmware update).
    /// Disconnect is sent on the next [Self::poll_transmit].
    pub fn disconnect(&mut self, reason: DisconnectReason) {
        self.0.disconnect(reason)
    }
}

/// The earlier of two instants, either one when the other is None. A plain match: an array of them chained through
/// `flatten().min()` took a 208-byte frame on Cortex-M0+ (TR-28).
pub(crate) fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn is_due(deadline: Option<Instant>, now: Instant) -> bool {
    // in microseconds: a `Duration` of them takes a 64-bit division
    deadline.is_some_and(|d| d.as_micros().saturating_sub(now.as_micros()) < TIMER_TOLERANCE_US)
}

/// Whether `theirs`, a text or with `brief-link` its bytes, is the crate name `ours`.
#[inline(always)]
fn is_crate(theirs: impl AsRef<[u8]>, ours: &str) -> bool {
    theirs.as_ref() == ours.as_bytes()
}
