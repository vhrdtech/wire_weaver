//! The receiving half of a link.

use ww_client_server::ww_si::{Micros, Millis};
use ww_link::hello::Mismatch;
use ww_link::{
    CompactVersion, DeviceInfo, DisconnectReason, FullVersion, Kind, Message, Role, WireVersion,
};

use crate::time::{Span, Time};
use crate::{GENERATIONS, host_hello};

/// A device that sent nothing for this long is gone.
const PEER_TIMEOUT: Millis<u32> = Millis::new(ww_link::PEER_TIMEOUT_MS as u32);
/// Messages that fail to decode, probably of an earlier session, before the link is given up.
const MALFORMED_MAX: u8 = 10;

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
    /// A `ww_client_server` event, never empty.
    Data(&'m [u8]),
    /// The echo of a [Message::Loopback].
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
    token: u64,
    last_rx_at: Option<T>,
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
            token: 0,
            last_rx_at: None,
        }
    }

    /// Expects the answers to the hello with `token`.
    pub fn start(&mut self, now: T, token: u64) {
        *self = Self {
            state: State::Hello,
            malformed_left: MALFORMED_MAX,
            token,
            last_rx_at: Some(now),
        };
    }

    /// Goes on with a link another program set up, whose device was last heard `last_rx_ago`.
    pub fn restore(&mut self, now: T, token: u64, last_rx_ago: T::Span) {
        *self = Self {
            state: State::Up,
            malformed_left: MALFORMED_MAX,
            token,
            last_rx_at: Some(now.before(last_rx_ago)),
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

    /// How long ago the device was last heard, zero without a link.
    pub fn last_rx_ago(&self, now: T) -> T::Span {
        self.last_rx_at
            .map_or(T::Span::from_micros(Micros::new(0)), |at| now.since(at))
    }

    /// When the device counts as gone, if nothing arrives until then.
    pub fn poll_timeout(&self) -> Option<T> {
        self.last_rx_at
            .filter(|_| self.is_up())
            .map(|at| at.after(T::Span::from_millis(PEER_TIMEOUT)))
    }

    /// Whether the device was silent for the whole peer timeout: the link is lost.
    pub fn is_peer_lost(&self, now: T) -> bool {
        self.poll_timeout().is_some_and(|due| due.is_due(now))
    }

    /// Reads one message, as the framer gave it.
    ///
    /// `accept` says whether this host talks to the device, by its API and wire version ([same_line] is the rule for a
    /// host with one API), and takes what it needs of the `DeviceInfo`, which is too long to hand around.
    ///
    /// # Errors
    /// The two sides can't talk to each other: call [Self::stop].
    pub fn handle<'m, I, R>(
        &mut self,
        now: T,
        kind: u8,
        payload: &'m [u8],
        accept: impl FnOnce(DeviceInfo<'m>) -> Result<I, R>,
    ) -> Result<Received<'m, I>, Refused<R>> {
        if self.state == State::Idle {
            return Ok(Received::Dropped(Dropped::NoLink));
        }
        match ww_link::sender_of(kind, payload) {
            Some(Role::Device) => self.last_rx_at = Some(now),
            Some(Role::Host) => return Ok(Received::Dropped(Dropped::FromHost)),
            None => {}
        }
        let message = match Message::decode(kind, payload) {
            Ok(message) => message,
            Err(e) => return self.undecodable(e),
        };
        if self.state == State::Hello {
            return match message {
                Message::Hello(hello) => self.device_hello(hello),
                // it took the first 8 bytes of the hello for its token and echoes them
                Message::DeviceInfo(info) if info.token == pre_hello_token(self.token) => {
                    Err(Refused::BeforeHello(info.dev_link_version))
                }
                other => Ok(Received::Dropped(Dropped::EarlierSession(other.kind()))),
            };
        }
        match message {
            Message::Data { channel, .. } if channel != Kind::Data2 as u8 => {
                Ok(Received::Dropped(Dropped::OtherChannel(channel)))
            }
            Message::Data { .. } if !self.is_up() => {
                Ok(Received::Dropped(Dropped::Unexpected(Kind::Data2)))
            }
            Message::Data { bytes: [], .. } => Ok(Received::Dropped(Dropped::Empty)),
            Message::Data { bytes, .. } => Ok(Received::Data(bytes)),
            Message::Disconnect { reason, .. }
                if !self.is_up() && reason != DisconnectReason::IncompatibleVersion =>
            {
                Ok(Received::Dropped(Dropped::EarlyDisconnect(reason)))
            }
            Message::Disconnect { reason, .. } => Ok(Received::Disconnected(reason)),
            Message::DevicePing | Message::Nop => Ok(Received::Alive),
            Message::Hello(hello) => self.device_hello(hello),
            Message::DeviceInfo(info) => self.device_info(info, accept),
            Message::LinkReady { token } => Ok(self.link_ready(token)),
            Message::DeviceLoopback { .. } if !self.is_up() => {
                Ok(Received::Dropped(Dropped::Unexpected(Kind::DeviceLoopback)))
            }
            Message::DeviceLoopback { repeat, seq, data } => {
                Ok(Received::Loopback { repeat, seq, data })
            }
            Message::LinkSetup(_)
            | Message::GetStats
            | Message::Stats(_)
            | Message::Ping
            | Message::Loopback { .. } => {
                Ok(Received::Dropped(Dropped::Unsupported(message.kind())))
            }
        }
    }

    fn undecodable<'m, I, R>(&mut self, e: ww_link::Error) -> Result<Received<'m, I>, Refused<R>> {
        match e {
            ww_link::Error::UnknownKind(kind) => Ok(Received::Dropped(Dropped::UnknownKind(kind))),
            // setup messages of this device's own session always decode
            ww_link::Error::Malformed(kind @ (Kind::Hello | Kind::DeviceInfo)) if !self.is_up() => {
                Err(Refused::UnknownFormat(kind))
            }
            e => match self.malformed_left.checked_sub(1) {
                Some(left) => {
                    self.malformed_left = left;
                    Ok(Received::Dropped(Dropped::Malformed(e)))
                }
                None => Err(Refused::Malformed(e)),
            },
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

    fn device_info<'m, I, R>(
        &mut self,
        info: DeviceInfo<'m>,
        accept: impl FnOnce(DeviceInfo<'m>) -> Result<I, R>,
    ) -> Result<Received<'m, I>, Refused<R>> {
        let is_ours = info.token == self.token;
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
        let taken = accept(info).map_err(Refused::Incompatible)?;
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
pub fn same_line(host: &FullVersion<'_>, wire: WireVersion, device: &DeviceInfo<'_>) -> bool {
    host.crate_id == device.user_api_version.crate_id
        && device
            .user_api_wire
            .is_some_and(|theirs| wire.same_line(&theirs))
}

/// The token a device from before the hello reads from the host's hello: its first 8 bytes.
fn pre_hello_token(token: u64) -> u64 {
    let [a, b, c, d, e, f, g, h, ..] = host_hello(token).to_bytes();
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}
