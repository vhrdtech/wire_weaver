//! The sending half of a link.

use ww_client_server::ww_si::{Micros, Millis};
use ww_link::{DisconnectReason, Hello};

use crate::host_hello;
use crate::time::{Span, Time};

/// A host that sent nothing else for this long sends a ping.
const PING_INTERVAL: Millis<u32> = Millis::new(ww_link::PING_INTERVAL_MS as u32);
/// A device that hasn't answered the hello after this long is late, reported once.
const LATE: Millis<u32> = Millis::new(1000);
/// Held messages wait this long at least for [LinkTx::flush], when the device's window is shorter.
const HOLD: Millis<u32> = Millis::new(1);

/// When the hello is sent again during link setup, derived from the timeout, so that there is one setting to adjust.
///
/// The first retry comes after 1/20 of it (10 to 500 ms), then the interval doubles up to 1/4 of the timeout. A slow
/// medium is not flooded with copies, while a fast one still gets several chances.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LinkSetupPacing<S> {
    timeout: S,
}

impl<S: Span> LinkSetupPacing<S> {
    /// The retries within `timeout`.
    pub const fn new(timeout: S) -> Self {
        Self { timeout }
    }

    /// The wait before the first retry.
    pub fn first_interval(&self) -> S {
        (self.timeout / 20).clamp(
            S::from_millis(Millis::new(10)),
            S::from_millis(Millis::new(500)),
        )
    }

    /// The wait after one of `previous`.
    pub fn next_interval(&self, previous: S) -> S {
        (previous * 2)
            .min(self.timeout / 4)
            .max(self.first_interval())
    }
}

/// What the caller writes next, from [LinkTx::poll_transmit].
#[derive(Copy, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Transmit {
    /// [Message::Nop](ww_link::Message::Nop).
    Nop,
    /// The hello, outside the framer where the medium freezes a frame for it.
    Hello(Hello),
    /// [Message::LinkSetup](ww_link::Message::LinkSetup) with this token; the caller knows the rest of it.
    LinkSetup {
        /// The setup token.
        token: u64,
    },
    /// [Message::Ping](ww_link::Message::Ping).
    Ping,
    /// [Message::Disconnect](ww_link::Message::Disconnect) from the host.
    Disconnect(DisconnectReason),
    /// Send the current frame now, even if not full.
    Flush,
}

/// What [LinkTx::handle_timeout] did.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Timed<S> {
    /// Nothing was due.
    Nothing,
    /// The hello goes out again; `late` is how long the device took so far, set once when that deserves a warning.
    HelloAgain {
        /// The time since the first hello.
        late: Option<S>,
    },
    /// The accumulation window ended.
    Flushed,
    /// The link was quiet for a ping interval.
    Ping,
}

/// The device didn't finish link setup in time.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SetupTimeout;

impl core::fmt::Display for SetupTimeout {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the device didn't finish link setup in time")
    }
}

impl core::error::Error for SetupTimeout {}

/// Where the link is, with the timers of that stage.
#[derive(Copy, Clone, Debug)]
enum State<T: Time> {
    /// No link.
    Idle,
    /// Sending the hello until the device's `DeviceInfo` arrives.
    Hello {
        pacing: LinkSetupPacing<T::Span>,
        deadline: T,
        interval: T::Span,
        retry_at: T,
        /// When the first hello of this greeting went out, until the device was reported as late.
        started: Option<T>,
    },
    /// `LinkSetup` sent, waiting for `LinkReady` until the hello's deadline.
    Setup {
        pacing: LinkSetupPacing<T::Span>,
        deadline: T,
    },
    /// Data flows.
    Up {
        ping_at: T,
        /// When the oldest message not flushed yet was written.
        unflushed_since: Option<T>,
        /// What waits includes messages from [LinkTx::hold].
        held: bool,
    },
    /// The link stays, nothing goes out.
    Paused { ping_in: T::Span },
}

/// What waits for [LinkTx::poll_transmit], a bit each, sent in this order.
#[derive(Copy, Clone, Debug, Default)]
struct Steps(u8);

impl Steps {
    const NOP: u8 = 1 << 0;
    const NOP_FLUSH: u8 = 1 << 1;
    const HELLO: u8 = 1 << 2;
    const LINK_SETUP: u8 = 1 << 3;
    const PING: u8 = 1 << 4;
    const DISCONNECT: u8 = 1 << 5;
    const FLUSH: u8 = 1 << 6;

    fn add(&mut self, steps: u8) {
        self.0 |= steps;
    }

    fn take(&mut self, step: u8) -> bool {
        let is_set = self.0 & step != 0;
        self.0 &= !step;
        is_set
    }
}

/// The sending half of a link: what goes out besides requests, and when.
///
/// Every call may leave something to send: drain [Self::poll_transmit] after each, then sleep until
/// [Self::poll_timeout].
#[derive(Clone, Debug)]
pub struct LinkTx<T: Time> {
    state: State<T>,
    steps: Steps,
    token: u64,
    /// How long messages gather in one frame, from the device's `DeviceInfo`.
    accumulation: Micros<u16>,
    reason: DisconnectReason,
}

impl<T: Time> Default for LinkTx<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Time> LinkTx<T> {
    /// A half without a link.
    pub const fn new() -> Self {
        Self {
            state: State::Idle,
            steps: Steps(0),
            token: 0,
            accumulation: Micros::new(1000),
            reason: DisconnectReason::RequestByUser,
        }
    }

    /// Starts link setup over a medium that just opened, all of it done within `setup_timeout`.
    ///
    /// `token` tells this session from the ones before it: 64 random bits, which must differ between boots too.
    pub fn start(&mut self, now: T, token: u64, setup_timeout: T::Span) {
        self.token = token;
        self.greet(
            now,
            LinkSetupPacing::new(setup_timeout),
            now.after(setup_timeout),
        );
    }

    /// Another hello restarted the device's session after it answered this link's one
    /// ([Received::SessionRestarted](crate::Received::SessionRestarted)): the hello goes out again, and is repeated as
    /// the first one was. The deadline stays the one of [Self::start]. False when link setup wasn't that far.
    pub fn greet_again(&mut self, now: T) -> bool {
        let State::Setup { pacing, deadline } = self.state else {
            return false;
        };
        self.greet(now, pacing, deadline);
        true
    }

    fn greet(&mut self, now: T, pacing: LinkSetupPacing<T::Span>, deadline: T) {
        let interval = pacing.first_interval();
        // a `LinkSetup` not written yet is for the session that is gone
        self.steps = Steps::default();
        self.state = State::Hello {
            pacing,
            deadline,
            interval,
            retry_at: now.after(interval).min(deadline),
            started: Some(now),
        };
        self.say_hello();
    }

    /// Goes on with a link another program set up: its token, and how long until its next ping.
    pub fn restore(&mut self, now: T, token: u64, accumulation: Micros<u16>, ping_in: T::Span) {
        self.token = token;
        self.accumulation = accumulation;
        self.steps = Steps::default();
        self.state = Self::up(now.after(ping_in));
    }

    /// The link is gone: nothing is sent anymore.
    pub fn stop(&mut self) {
        self.state = State::Idle;
        self.steps = Steps::default();
    }

    /// The device answered the hello: link setup goes on. False when no answer was expected.
    ///
    /// `accumulation` is its `packet_accumulation_time_us`.
    pub fn device_info(&mut self, accumulation: Micros<u16>) -> bool {
        let State::Hello {
            pacing, deadline, ..
        } = self.state
        else {
            return false;
        };
        self.accumulation = accumulation;
        self.state = State::Setup { pacing, deadline };
        // a retry not written yet has its answer already
        self.steps = Steps::default();
        self.steps.add(Steps::LINK_SETUP | Steps::FLUSH);
        true
    }

    /// The device is ready: data flows from here. False when link setup wasn't that far.
    pub fn link_ready(&mut self, now: T) -> bool {
        if !matches!(self.state, State::Setup { .. }) {
            return false;
        }
        self.state = Self::up(Self::next_ping(now));
        true
    }

    /// A message was written into the current frame. It waits for more until the window ends.
    pub fn written(&mut self, now: T) {
        let is_over = self.flush_due().is_some_and(|due| due.is_due(now));
        if let State::Up {
            unflushed_since, ..
        } = &mut self.state
        {
            if is_over {
                // the caller's timer hasn't fired yet
                self.flush(now);
            } else if unflushed_since.is_none() {
                *unflushed_since = Some(now);
            }
        }
    }

    /// What was written waits for [Self::flush], a millisecond at least: its sender says when its batch ends.
    pub fn hold(&mut self) {
        if let State::Up {
            unflushed_since: Some(_),
            held,
            ..
        } = &mut self.state
        {
            *held = true;
        }
    }

    /// The current frame goes out now, which puts off the next ping.
    pub fn flush(&mut self, now: T) {
        self.steps.add(Steps::FLUSH);
        if matches!(self.state, State::Up { .. }) {
            self.state = Self::up(Self::next_ping(now));
        }
    }

    /// Whether something written waits to be flushed.
    pub const fn is_unflushed(&self) -> bool {
        matches!(
            self.state,
            State::Up {
                unflushed_since: Some(_),
                ..
            }
        )
    }

    /// Sends a ping now, if the link is up.
    pub fn ping(&mut self, now: T) {
        if matches!(self.state, State::Up { .. }) {
            self.steps.add(Steps::PING);
            self.flush(now);
        }
    }

    /// Ends the link: the device is told, if it may know of the link.
    pub fn disconnect(&mut self, reason: DisconnectReason) {
        if matches!(
            self.state,
            State::Hello { .. } | State::Setup { .. } | State::Up { .. }
        ) {
            self.reason = reason;
            self.steps.add(Steps::DISCONNECT | Steps::FLUSH);
        }
        self.state = State::Idle;
    }

    /// Stops sending, with what was written flushed first. False when the link isn't up.
    pub fn pause(&mut self, now: T) -> bool {
        let State::Up {
            ping_at,
            unflushed_since,
            ..
        } = self.state
        else {
            return false;
        };
        let ping_at = match unflushed_since {
            Some(_) => {
                self.steps.add(Steps::FLUSH);
                Self::next_ping(now)
            }
            None => ping_at,
        };
        self.state = State::Paused {
            ping_in: ping_at.since(now),
        };
        true
    }

    /// The paused link goes on over the same medium. False when it wasn't paused.
    pub fn resume(&mut self, now: T) -> bool {
        let State::Paused { ping_in } = self.state else {
            return false;
        };
        self.state = Self::up(now.after(ping_in));
        true
    }

    /// The link's setup token.
    pub const fn token(&self) -> u64 {
        self.token
    }

    /// How long until the next ping was due when the link was paused; a whole interval otherwise.
    pub fn ping_in(&self) -> T::Span {
        match self.state {
            State::Paused { ping_in } => ping_in,
            _ => T::Span::from_millis(PING_INTERVAL),
        }
    }

    /// What to write next, until `None`.
    pub fn poll_transmit(&mut self) -> Option<Transmit> {
        // Nop is flushed alone first: after a reconnection the first USB packet may get lost to a data toggle bit
        // out of step, and this way it isn't the hello
        if self.steps.take(Steps::NOP) {
            return Some(Transmit::Nop);
        }
        if self.steps.take(Steps::NOP_FLUSH) {
            return Some(Transmit::Flush);
        }
        if self.steps.take(Steps::HELLO) {
            return Some(Transmit::Hello(host_hello(self.token)));
        }
        if self.steps.take(Steps::LINK_SETUP) {
            return Some(Transmit::LinkSetup { token: self.token });
        }
        if self.steps.take(Steps::PING) {
            return Some(Transmit::Ping);
        }
        if self.steps.take(Steps::DISCONNECT) {
            return Some(Transmit::Disconnect(self.reason));
        }
        self.steps.take(Steps::FLUSH).then_some(Transmit::Flush)
    }

    /// When to call [Self::handle_timeout] at the latest.
    pub fn poll_timeout(&self) -> Option<T> {
        match self.state {
            State::Hello { retry_at, .. } => Some(retry_at),
            State::Up { ping_at, .. } => {
                Some(self.flush_due().map_or(ping_at, |due| due.min(ping_at)))
            }
            State::Setup { deadline, .. } => Some(deadline),
            State::Idle | State::Paused { .. } => None,
        }
    }

    /// Does what is due at `now`.
    ///
    /// # Errors
    /// The device never answered the hello, or never said that it is ready. The link is stopped.
    pub fn handle_timeout(&mut self, now: T) -> Result<Timed<T::Span>, SetupTimeout> {
        let is_flush_due = self.flush_due().is_some_and(|due| due.is_due(now));
        match &mut self.state {
            State::Hello {
                pacing,
                deadline,
                interval,
                retry_at,
                started,
            } if retry_at.is_due(now) => {
                if now >= *deadline {
                    self.stop();
                    return Err(SetupTimeout);
                }
                let late = started
                    .map(|started| now.since(started))
                    .filter(|waited| *waited >= T::Span::from_millis(LATE));
                if late.is_some() {
                    *started = None;
                }
                *interval = pacing.next_interval(*interval);
                // the last wait ends at the deadline, nothing is sent again then
                *retry_at = now.after(*interval).min(*deadline);
                self.say_hello();
                Ok(Timed::HelloAgain { late })
            }
            State::Setup { deadline, .. } if deadline.is_due(now) => {
                self.stop();
                Err(SetupTimeout)
            }
            State::Up { .. } if is_flush_due => {
                self.flush(now);
                Ok(Timed::Flushed)
            }
            State::Up { ping_at, .. } if ping_at.is_due(now) => {
                self.ping(now);
                Ok(Timed::Ping)
            }
            _ => Ok(Timed::Nothing),
        }
    }

    /// The same token on every retry: a late answer to an earlier one is as good.
    fn say_hello(&mut self) {
        self.steps
            .add(Steps::NOP | Steps::NOP_FLUSH | Steps::HELLO | Steps::FLUSH);
    }

    fn up(ping_at: T) -> State<T> {
        State::Up {
            ping_at,
            unflushed_since: None,
            held: false,
        }
    }

    fn next_ping(now: T) -> T {
        now.after(T::Span::from_millis(PING_INTERVAL))
    }

    /// When what was written goes out at the latest.
    fn flush_due(&self) -> Option<T> {
        let State::Up {
            unflushed_since: Some(since),
            held,
            ..
        } = self.state
        else {
            return None;
        };
        let window = T::Span::from_micros(Micros::new(self.accumulation.get().into()));
        Some(since.after(if held {
            window.max(T::Span::from_millis(HOLD))
        } else {
            window
        }))
    }
}
