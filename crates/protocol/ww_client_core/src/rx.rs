//! The receiving half of a link.

use ww_client_server::ww_si::{Micros, Millis};
use ww_link::hello::Mismatch;
use ww_link::payload::{self, DeviceBrief};
use ww_link::{CompactVersion, DeviceInfo, DisconnectReason, FullVersion, Kind, Role, WireVersion};

use crate::time::{Span, Time};
use crate::{GENERATIONS, host_hello};

/// A device that sent nothing for this long is gone, unless [LinkRx::set_peer_timeout] says otherwise.
pub const PEER_TIMEOUT: Millis<u32> = Millis::new(ww_link::PEER_TIMEOUT_MS as u32);
/// Messages that fail to decode, probably of an earlier session, before the link is given up.
const MALFORMED_MAX: u8 = 10;
/// How often link setup starts over because the device answers another hello, before only its deadline is left.
const GREETINGS_AGAIN_MAX: u8 = 5;

/// The answer to a hello, read as far as a host needs it.
pub trait DeviceAnswer<'m>: Sized {
    /// Reads the payload of a [Kind::DeviceInfo].
    ///
    /// # Errors
    /// [ww_link::Error::Malformed].
    fn read(payload: &'m [u8]) -> Result<Self, ww_link::Error>;

    /// The device's version of the link.
    fn link_version(&self) -> CompactVersion;

    /// The token of the hello it answers.
    fn token(&self) -> u64;
}

/// All of it, for a host that shows it or keeps it.
impl<'m> DeviceAnswer<'m> for DeviceInfo<'m> {
    fn read(payload: &'m [u8]) -> Result<Self, ww_link::Error> {
        payload::device_info(payload)
    }

    fn link_version(&self) -> CompactVersion {
        self.dev_link_version
    }

    fn token(&self) -> u64 {
        self.token
    }
}

/// What a client of one API needs, for firmware.
impl<'m> DeviceAnswer<'m> for DeviceBrief<'m> {
    fn read(payload: &'m [u8]) -> Result<Self, ww_link::Error> {
        payload::device_brief(payload)
    }

    fn link_version(&self) -> CompactVersion {
        self.dev_link_version
    }

    fn token(&self) -> u64 {
        self.token
    }
}

/// What a message was, from [LinkRx::handle].
#[derive(Debug)]
pub enum Received<'m, I> {
    /// Nothing to do: the device is there.
    Alive,
    /// The device's answer to the hello, accepted: what the caller took from it. Go on with
    /// [LinkTx::device_info](crate::LinkTx::device_info).
    DeviceInfo(I),
    /// Link setup is done: pass it to [LinkTx::link_ready](crate::LinkTx::link_ready).
    LinkReady,
    /// The device answered another hello after this link's one: an older hello reached it late and restarted its
    /// session, so that it ignores this link's setup. Call [LinkTx::greet_again](crate::LinkTx::greet_again).
    SessionRestarted,
    /// A `ww_client_server` event, never empty.
    Data(&'m [u8]),
    /// The echo of a [loopback message](ww_link::Message::Loopback).
    Loopback {
        /// As sent.
        repeat: u32,
        /// As sent.
        seq: u32,
        /// As sent.
        data: &'m [u8],
    },
    /// The device ended the link: call [LinkRx::stop].
    Disconnected(DisconnectReason),
    /// The message was dropped.
    Dropped(Dropped),
}

/// Why a message was dropped.
#[derive(Copy, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Dropped {
    /// There is no link.
    NoLink,
    /// A host sent it: this side is the device of a session the other way.
    FromHost,
    /// Of an earlier session: an answer still in the device's buffers, a message half sent.
    EarlierSession(Kind),
    /// The answer to a hello that was sent again while the device was slow.
    Repeated(Kind),
    /// Not a message to expect now.
    Unexpected(Kind),
    /// Nothing a client reads.
    Unsupported(Kind),
    /// A kind this build doesn't know.
    UnknownKind(u8),
    /// It can't be decoded, probably of an earlier session.
    Malformed(ww_link::Error),
    /// Data on a channel other than 2, the one of `ww_client_server` events.
    OtherChannel(u8),
    /// Data without a byte.
    Empty,
    /// A disconnect before the link was up, of an earlier session.
    EarlyDisconnect(DisconnectReason),
}

impl Dropped {
    /// Whether it happens on a healthy link too, so that it is not worth a warning.
    pub const fn is_routine(&self) -> bool {
        matches!(
            self,
            Self::FromHost | Self::EarlierSession(_) | Self::Repeated(_)
        )
    }
}

impl core::fmt::Display for Dropped {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoLink => f.write_str("a message while there is no link"),
            Self::FromHost => f.write_str("a message from a host"),
            Self::EarlierSession(kind) => write!(f, "{kind:?} of an earlier session"),
            Self::Repeated(kind) => write!(f, "{kind:?} answering a repeated hello"),
            Self::Unexpected(Kind::Hello) => f.write_str("unexpected hello"),
            Self::Unexpected(kind) => write!(f, "unexpected {kind:?}"),
            Self::Unsupported(kind) => write!(f, "{kind:?}, which a client doesn't read"),
            Self::UnknownKind(kind) => write!(f, "unknown link message kind {kind}"),
            Self::Malformed(e) => write!(
                f,
                "malformed link message {e:?}, of an earlier session or another link version"
            ),
            Self::OtherChannel(channel) => {
                write!(f, "data on channel {channel}, only channel 2 is handled")
            }
            Self::Empty => f.write_str("data without a byte"),
            Self::EarlyDisconnect(reason) => {
                write!(
                    f,
                    "Disconnect({reason:?}) of an earlier session, before the link is up"
                )
            }
        }
    }
}

/// Why this host can't go on with the device.
#[derive(Debug)]
pub enum Refused<R> {
    /// A device from before the hello existed, with its link version.
    BeforeHello(CompactVersion),
    /// A foundation layer is of another generation.
    Generation(Mismatch),
    /// The device runs another API or speaks another wire line: what the caller said about it.
    Incompatible(R),
    /// A setup message of this session that can't be decoded: of a format this build doesn't know.
    UnknownFormat(Kind),
    /// More messages failed to decode than an earlier session can leave.
    Malformed(ww_link::Error),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum State {
    /// No link.
    Idle,
    /// Expecting the device's hello: everything before it is of an earlier session.
    Hello,
    /// Expecting `DeviceInfo`.
    Info,
    /// Expecting `LinkReady`.
    Ready,
    /// Data flows.
    Up,
}

/// The receiving half of a link: reads messages and knows whether the device is still there.
#[derive(Clone, Debug)]
pub struct LinkRx<T: Time> {
    state: State,
    malformed_left: u8,
    greetings_left: u8,
    token: u64,
    last_rx_at: Option<T>,
    /// None: silence never ends the link
    peer_timeout: Option<Millis<u32>>,
}

impl<T: Time> Default for LinkRx<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Time> LinkRx<T> {
    /// A half without a link.
    pub const fn new() -> Self {
        Self {
            state: State::Idle,
            malformed_left: MALFORMED_MAX,
            greetings_left: GREETINGS_AGAIN_MAX,
            token: 0,
            last_rx_at: None,
            peer_timeout: Some(PEER_TIMEOUT),
        }
    }

    /// How long the device may send nothing before it counts as gone, [PEER_TIMEOUT] from [Self::new]. `None`: silence
    /// never ends the link, for a medium that ends with its device. Kept by [Self::start], [Self::restore] and
    /// [Self::stop].
    pub const fn set_peer_timeout(&mut self, timeout: Option<Millis<u32>>) {
        self.peer_timeout = timeout;
    }

    /// See [Self::set_peer_timeout].
    pub const fn peer_timeout(&self) -> Option<Millis<u32>> {
        self.peer_timeout
    }

    /// Expects the answers to the hello with `token`.
    pub fn start(&mut self, now: T, token: u64) {
        *self = Self {
            state: State::Hello,
            malformed_left: MALFORMED_MAX,
            greetings_left: GREETINGS_AGAIN_MAX,
            token,
            last_rx_at: Some(now),
            peer_timeout: self.peer_timeout,
        };
    }

    /// Goes on with a link another program set up, whose device was last heard `last_rx_ago`.
    pub fn restore(&mut self, now: T, token: u64, last_rx_ago: T::Span) {
        *self = Self {
            state: State::Up,
            malformed_left: MALFORMED_MAX,
            greetings_left: GREETINGS_AGAIN_MAX,
            token,
            last_rx_at: Some(now.before(last_rx_ago)),
            peer_timeout: self.peer_timeout,
        };
    }

    /// The link is gone: whatever arrives is dropped.
    pub fn stop(&mut self) {
        self.state = State::Idle;
        self.last_rx_at = None;
    }

    /// Whether data flows.
    pub const fn is_up(&self) -> bool {
        matches!(self.state, State::Up)
    }

    /// Bytes came in at `at`, of a message that may not be complete yet: a sign of life as a message is one, so that a
    /// long answer on a slow link does not look like silence (SRV-120). Nothing without a link.
    pub fn on_bytes(&mut self, at: T) {
        self.last_rx_at = self.last_rx_at.map(|last| last.max(at));
    }

    /// How long ago the device was last heard, zero without a link.
    pub fn last_rx_ago(&self, now: T) -> T::Span {
        self.last_rx_at
            .map_or(T::Span::from_micros(Micros::new(0)), |at| now.since(at))
    }

    /// When the device counts as gone, if nothing arrives until then. None without a link or a peer timeout.
    pub fn poll_timeout(&self) -> Option<T> {
        let timeout = self.peer_timeout?;
        self.last_rx_at
            .filter(|_| self.is_up())
            .map(|at| at.after(T::Span::from_millis(timeout)))
    }

    /// Whether the device was silent for the whole peer timeout: the link is lost.
    pub fn is_peer_lost(&self, now: T) -> bool {
        self.poll_timeout().is_some_and(|due| due.is_due(now))
    }

    /// Reads one message, as the framer gave it.
    ///
    /// `accept` says whether this host talks to the device, by its API and wire version ([same_line] is the rule for a
    /// host with one API), and takes what it needs of the [DeviceAnswer], which is too long to hand around.
    ///
    /// # Errors
    /// The two sides can't talk to each other: call [Self::stop].
    pub fn handle<'m, D: DeviceAnswer<'m>, I, R>(
        &mut self,
        now: T,
        kind: u8,
        message: &'m [u8],
        accept: impl FnOnce(&D) -> Result<I, R>,
    ) -> Result<Received<'m, I>, Refused<R>> {
        if self.state == State::Idle {
            return Ok(Received::Dropped(Dropped::NoLink));
        }
        match ww_link::sender_of(kind, message) {
            Some(Role::Device) => self.last_rx_at = Some(now),
            Some(Role::Host) => return Ok(Received::Dropped(Dropped::FromHost)),
            None => {}
        }
        let Some(kind) = Kind::from_repr(kind) else {
            return Ok(Received::Dropped(Dropped::UnknownKind(kind)));
        };
        // each kind is decoded where it is handled: moving a [Message] of any kind around costs flash
        let received = match kind {
            Kind::Hello => match payload::hello(message) {
                Ok(hello) => return self.device_hello(hello),
                Err(_) => return self.undecodable(kind),
            },
            Kind::DeviceInfo => return self.device_info(message, accept),
            Kind::Data2 if !self.is_up() => Received::Dropped(Dropped::Unexpected(kind)),
            Kind::Data2 if message.is_empty() => Received::Dropped(Dropped::Empty),
            Kind::Data2 => Received::Data(message),
            Kind::Data1 => Received::Dropped(Dropped::OtherChannel(kind as u8)),
            Kind::DevicePing | Kind::Nop => Received::Alive,
            Kind::Disconnect => match payload::disconnect(message) {
                Ok((_, reason)) => {
                    if self.is_up() || reason == DisconnectReason::IncompatibleVersion {
                        Received::Disconnected(reason)
                    } else {
                        Received::Dropped(Dropped::EarlyDisconnect(reason))
                    }
                }
                Err(_) => return self.undecodable(kind),
            },
            Kind::LinkReady => match payload::link_ready(message) {
                Ok(_) if self.state == State::Hello => Received::Alive,
                Ok(token) => self.link_ready(token),
                Err(_) => return self.undecodable(kind),
            },
            Kind::DeviceLoopback => match payload::loopback(kind, message) {
                Ok((repeat, seq, data)) if self.is_up() => Received::Loopback { repeat, seq, data },
                Ok(_) => Received::Dropped(Dropped::Unexpected(kind)),
                Err(_) => return self.undecodable(kind),
            },
            Kind::Data0
            | Kind::LinkSetup
            | Kind::GetStats
            | Kind::Stats
            | Kind::Ping
            | Kind::Loopback => Received::Dropped(Dropped::Unsupported(kind)),
        };
        if self.state == State::Hello {
            return Ok(Received::Dropped(Dropped::EarlierSession(kind)));
        }
        Ok(received)
    }

    fn undecodable<'m, I, R>(&mut self, kind: Kind) -> Result<Received<'m, I>, Refused<R>> {
        // setup messages of this device's own session always decode
        if matches!(kind, Kind::Hello | Kind::DeviceInfo) && !self.is_up() {
            return Err(Refused::UnknownFormat(kind));
        }
        let e = ww_link::Error::Malformed(kind);
        match self.malformed_left.checked_sub(1) {
            Some(left) => {
                self.malformed_left = left;
                Ok(Received::Dropped(Dropped::Malformed(e)))
            }
            None => Err(Refused::Malformed(e)),
        }
    }

    fn device_hello<'m, I, R>(
        &mut self,
        hello: ww_link::Hello,
    ) -> Result<Received<'m, I>, Refused<R>> {
        let is_ours = hello.token == self.token;
        if self.state != State::Hello {
            return Ok(Received::Dropped(if is_ours {
                Dropped::Repeated(Kind::Hello)
            } else {
                Dropped::Unexpected(Kind::Hello)
            }));
        }
        if !is_ours {
            return Ok(Received::Dropped(Dropped::EarlierSession(Kind::Hello)));
        }
        if let Some(mismatch) = GENERATIONS.mismatch(&hello.generations) {
            return Err(Refused::Generation(mismatch));
        }
        self.state = State::Info;
        Ok(Received::Alive)
    }

    fn device_info<'m, D: DeviceAnswer<'m>, I, R>(
        &mut self,
        message: &'m [u8],
        accept: impl FnOnce(&D) -> Result<I, R>,
    ) -> Result<Received<'m, I>, Refused<R>> {
        let Ok(info) = D::read(message) else {
            return self.undecodable(Kind::DeviceInfo);
        };
        if self.state == State::Hello {
            // it took the first 8 bytes of the hello for its token and echoes them
            if info.token() == pre_hello_token(self.token) {
                return Err(Refused::BeforeHello(info.link_version()));
            }
            return Ok(Received::Dropped(Dropped::EarlierSession(Kind::DeviceInfo)));
        }
        let is_ours = info.token() == self.token;
        if self.state == State::Ready
            && !is_ours
            && let Some(left) = self.greetings_left.checked_sub(1)
        {
            // The device answers in the order of the hellos, and its answer to this link's one is here: it took
            // another hello after it. A copy of the own answer never gets here, and what else is on the way from
            // before the restart is dropped until the device's next hello with this link's token.
            self.greetings_left = left;
            self.state = State::Hello;
            return Ok(Received::SessionRestarted);
        }
        if self.state != State::Info {
            return Ok(Received::Dropped(if is_ours {
                Dropped::Repeated(Kind::DeviceInfo)
            } else {
                Dropped::Unexpected(Kind::DeviceInfo)
            }));
        }
        if !is_ours {
            return Ok(Received::Dropped(Dropped::EarlierSession(Kind::DeviceInfo)));
        }
        let taken = accept(&info).map_err(Refused::Incompatible)?;
        self.state = State::Ready;
        Ok(Received::DeviceInfo(taken))
    }

    fn link_ready<'m, I>(&mut self, token: u64) -> Received<'m, I> {
        if self.state == State::Up {
            return Received::Dropped(Dropped::Unexpected(Kind::LinkReady));
        }
        if token != self.token {
            return Received::Dropped(Dropped::EarlierSession(Kind::LinkReady));
        }
        if self.state != State::Ready {
            return Received::Dropped(Dropped::Unexpected(Kind::LinkReady));
        }
        self.state = State::Up;
        self.malformed_left = MALFORMED_MAX;
        Received::LinkReady
    }
}

/// Whether a device runs the API `host` on the wire line `wire`: the same line always talks, whatever the crate
/// versions.
pub fn same_line(
    host: &FullVersion<'_>,
    wire: WireVersion,
    device: &FullVersion<'_>,
    device_wire: Option<WireVersion>,
) -> bool {
    host.crate_id == device.crate_id && device_wire.is_some_and(|theirs| wire.same_line(&theirs))
}

/// The token a device from before the hello reads from the host's hello: its first 8 bytes.
fn pre_hello_token(token: u64) -> u64 {
    let [a, b, c, d, e, f, g, h, ..] = host_hello(token).to_bytes();
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}
