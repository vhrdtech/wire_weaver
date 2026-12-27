//! Redundant CAN on a PC (TR-49): several channels as one bus. The nodes are on all of these buses, every frame goes
//! out on each, and the first copy of a received one counts. When a bus breaks, no call fails and nothing runs twice.
//!
//! [CanBus::redundant] makes one bus of several, a bus name joins their names with `+` (`can0+can1`), and
//! [CanBus::channels] tells how each is doing.
//!
//! # What differs from firmware
//!
//! Copies are matched as `ww_link::can::redundant` does it, but a PC can't keep that module's times: a frame passes the
//! USB stack and the scheduler, and waits there for milliseconds. So neither direction relies on them:
//!
//! - **Sending** goes in step. The next frame goes out once every channel has the last one on the wire, or took it back
//!   ([CanInterface::take_back]). A copy that comes late, whatever the delay, then repeats the last frame of its sender,
//!   and a node drops that by its count alone. A channel that doesn't get a frame out while another one did is out for a
//!   while: it has 20 ms, or 4 windows of the sender at low bit rates, and is tried again after 100 ms and up.
//! - **Receiving** goes by the 6-bit counts. A copy may come up to 500 ms after the first one, alone or in a burst of
//!   any length, and is still dropped. A frame after a gap waits up to 10 ms for another channel to bring what is
//!   missing.
//!
//! Taking a frame back restarts the controller. A SocketCAN interface needs `CAP_NET_ADMIN` for that, and every program
//! that uses the interface notices. While a channel refuses, its frame could still go out, so nothing is sent on any
//! channel. After 2 s of that the bus closes.
//!
//! A channel whose interface failed is opened again by its name, after 1 s and then less often.

mod copies;

use std::io;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::task::Poll;
use std::time::Duration;

use anyhow::{anyhow, bail};
use tokio::sync::Notify;
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{Instant, sleep, timeout_at};
use tracing::{debug, info, trace, warn};
use ww_link::can::redundant::{Arrival, CopyWindow};

use super::name::is_bit_rates;
use super::{
    BusBitRates, CanBus, CanBusConfig, CanFormat, CanFrame, CanInterface, GS_USB_PREFIX,
    OpenFuture, TakeBack, await_closing, check_rates, find_or_open, open_interface, opener,
    parse_bit_rates,
};
use copies::{Copies, LATE_MAX, precedes};

/// Joins the names of the channels in a bus name.
const SEPARATOR: char = '+';

/// Channels of one bus.
const CHANNELS_MAX: usize = 8;

/// How long a frame may wait when no channel gets it out. Then the send fails and the bus closes, as with one channel.
const SEND_TIMEOUT: Duration = Duration::from_secs(1);

/// How long a channel may take longer than another one to get a frame out, at least: more than USB and a busy PC
/// usually add. At low bit rates it is [HOLD_WINDOWS].
const HOLD_MIN: Duration = Duration::from_millis(20);
/// The same in windows of the sender ([CopyWindow::sender]).
const HOLD_WINDOWS: u32 = 4;

/// How long a send waits for a channel to take its frame back: a controller restarts for it. The channel goes on with
/// that in the background.
const TAKE_BACK_TIMEOUT: Duration = Duration::from_millis(500);
/// How long the next send waits for it. Nothing is sent meanwhile, on any channel, because the frame could still go out.
const HOLDS_TIMEOUT: Duration = Duration::from_secs(2);
/// When an interface that refused to take a frame back is asked again, doubled each time.
const TAKE_BACK_AGAIN: Duration = Duration::from_millis(20);
const TAKE_BACK_AGAIN_MAX: Duration = Duration::from_millis(500);

/// How long a frame after a gap waits for the frames before it: another channel may have them in its adapter.
const GAP_HOLD: Duration = Duration::from_millis(10);

/// When a channel whose interface failed is opened again, doubled each time.
const REOPEN_FIRST: Duration = Duration::from_secs(1);
const REOPEN_MAX: Duration = Duration::from_secs(30);

/// How long a channel that got stuck is left out at least, doubled each time it gets stuck again at once.
const RETRY_FIRST: Duration = Duration::from_millis(100);
const RETRY_MAX: Duration = Duration::from_secs(3);
/// When a channel on which nobody is heard gets a frame for trial.
const RETRY_SILENT: Duration = Duration::from_secs(5);

/// The bit rates a CAN bus can have, in bit/s: the times of frames are computed from them.
const BIT_RATES: std::ops::RangeInclusive<u32> = 1_000..=20_000_000;

type BoxIo<'a, T = ()> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

/// A [CanInterface] of any type, for the bus that it is a channel of.
pub(super) trait Channel: Send + Sync {
    fn send<'a>(&'a self, frame: &'a CanFrame) -> BoxIo<'a>;
    fn settled(&self) -> BoxIo<'_>;
    fn take_back(&self) -> BoxIo<'_, TakeBack>;
    fn check_take_back(&self) -> BoxIo<'_>;
    fn receive(&self) -> BoxIo<'_, CanFrame>;
    fn take_rx_overflows(&self) -> u32;
}

impl<I: CanInterface> Channel for I {
    fn send<'a>(&'a self, frame: &'a CanFrame) -> BoxIo<'a> {
        Box::pin(CanInterface::send(self, frame))
    }

    fn settled(&self) -> BoxIo<'_> {
        Box::pin(CanInterface::settled(self))
    }

    fn take_back(&self) -> BoxIo<'_, TakeBack> {
        Box::pin(CanInterface::take_back(self))
    }

    fn check_take_back(&self) -> BoxIo<'_> {
        Box::pin(CanInterface::check_take_back(self))
    }

    fn receive(&self) -> BoxIo<'_, CanFrame> {
        Box::pin(CanInterface::receive(self))
    }

    fn take_rx_overflows(&self) -> u32 {
        CanInterface::take_rx_overflows(self)
    }
}

/// How a channel of a redundant bus is doing, see [CanBus::channels]. The counters wrap.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelHealth {
    /// The bus name of the channel.
    pub name: String,
    /// Frames go out on it, and it brought one since the last frame that it missed.
    pub works: bool,
    /// The time since its last frame, `None` before the first one.
    pub silent_for: Option<Duration>,
    /// Frames another channel brought and it did not, of nodes heard on both.
    pub missing: u32,
    /// Copies with other bytes than most of the others: two nodes share a node id, or a controller is faulty. With two
    /// channels it counts for both.
    pub differing: u32,
    /// Frames it brought too late, after a later one of the same sender: they are lost.
    pub late: u32,
    /// Frames that went to other channels only.
    pub skipped: u32,
    /// How often a frame was taken back because the channel did not get it out.
    pub taken_back: u32,
    /// Why its interface failed, for example an adapter that was unplugged. When the bus was opened by name, the
    /// channel is opened again by its own, after 1 s and up to every 30 s. It stays out when it comes back with another
    /// node id, format, or bit rate, and on a bus of [CanBus::redundant].
    pub failed: Option<String>,
}

/// The channels of a redundant bus, whatever their number.
pub(super) trait Channels: Send + Sync {
    fn health(&self) -> Vec<ChannelHealth>;
}

impl CanBus {
    /// Makes one bus of several, whose nodes are on all of them (TR-49): it is attached as `name`, and everything that
    /// works on a bus works on it. Each of `channels` was attached or opened with the same node id and format, and is
    /// from now on a part of this bus: it takes no connection of its own, and closes with it.
    ///
    /// All of them run at one bit rate. `rates` gives it when no interface tells it ([CanBus::bit_rates]).
    ///
    /// The host is not the time leader of such a bus ([BusTime](super::time::BusTime)). Through the ww hub a program opens
    /// it by name.
    ///
    /// # Errors
    ///
    /// Less than 2 channels or more than 8, a channel twice, one that is in use, another node id, format or bit rate on
    /// one of them, no bit rate known, an interface that can't take frames back ([CanInterface::check_take_back]), or a
    /// bus that is attached as `name`.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub async fn redundant(
        name: impl Into<String>,
        channels: Vec<CanBus>,
        rates: Option<BusBitRates>,
    ) -> Result<CanBus, anyhow::Error> {
        Self::join(name.into(), channels, rates, false).await
    }

    /// [Self::redundant]. With `reopens` the channels were opened by their names, and are again after they failed.
    async fn join(
        name: String,
        channels: Vec<CanBus>,
        rates: Option<BusBitRates>,
        reopens: bool,
    ) -> Result<CanBus, anyhow::Error> {
        let setup = Setup::of(&channels, rates).map_err(|e| anyhow!("CAN bus {name}: {e:#}"))?;
        if CanBus::find(&name).is_some() {
            bail!("a CAN bus is attached as {name} already");
        }
        let changed = Arc::new(Notify::new());
        let mut members = Vec::with_capacity(channels.len());
        for bus in channels {
            let Some(channel) = bus.shared.channel.clone() else {
                bail!(
                    "CAN bus {} goes through the ww hub: a channel is an interface of this program",
                    bus.name()
                );
            };
            // the reason in the same line: some callers show the outermost error only
            if let Err(e) = channel.check_take_back().await {
                bail!("CAN bus {} can't be one of several: {e}", bus.name());
            }
            members.push((bus, channel));
        }
        for (bus, _) in &members {
            bus.check_unused()?;
        }
        let members = members.into_iter().map(|(bus, channel)| {
            bus.lend(&name);
            Arc::new(Member::new(bus, channel, changed.clone()))
        });
        let members: Vec<_> = members.collect();
        let setup = Setup {
            changed,
            reopens,
            ..setup
        };
        match members.len() {
            2 => start::<2>(name, members, setup),
            3 => start::<3>(name, members, setup),
            4 => start::<4>(name, members, setup),
            5 => start::<5>(name, members, setup),
            6 => start::<6>(name, members, setup),
            7 => start::<7>(name, members, setup),
            _ => start::<CHANNELS_MAX>(name, members, setup),
        }
    }

    /// How each channel of a [redundant](Self::redundant) bus is doing, in the order of its name. Empty for a bus with
    /// one interface, and for one that goes through the ww hub.
    pub fn channels(&self) -> Vec<ChannelHealth> {
        let channels = self.shared.channels.as_ref();
        channels.map_or_else(Vec::new, |channels| channels.health())
    }

    /// It is open, and nothing connects through it.
    fn check_unused(&self) -> Result<(), anyhow::Error> {
        let routes = &self.shared.routes;
        if let Some(reason) = self.closed() {
            bail!("CAN bus {} is closed: {reason}", self.name());
        }
        let has_node = !routes.nodes.lock().expect("not poisoned").is_empty();
        let has_port = {
            let ports = routes.chorus.lock().expect("not poisoned");
            ports.as_ref().is_some_and(|p| p.receiver_count() > 0)
        };
        if has_node || has_port {
            bail!("CAN bus {} is in use without the others", self.name());
        }
        Ok(())
    }

    /// Ends the bus's own sending and receiving: its interface is from now on a channel of the bus `to`.
    fn lend(&self, to: &str) {
        let routes = &self.shared.routes;
        routes.close(format!("it is a channel of the bus {to}"));
        for task in &self.shared.tasks {
            task.abort();
        }
    }
}

/// What all channels have in common.
struct Setup {
    config: CanBusConfig,
    rates: BusBitRates,
    /// A channel failed, came back, or has no frame that waits any more
    changed: Arc<Notify>,
    /// Channels are opened again after they failed
    reopens: bool,
}

impl Setup {
    fn of(channels: &[CanBus], stated: Option<BusBitRates>) -> Result<Setup, anyhow::Error> {
        let [first, others @ ..] = channels else {
            bail!("a redundant bus without channels");
        };
        if others.is_empty() || channels.len() > CHANNELS_MAX {
            bail!(
                "a redundant bus has 2 to {CHANNELS_MAX} channels, not {}",
                channels.len()
            );
        }
        for (index, bus) in channels.iter().enumerate() {
            let is_same = |other: &CanBus| Arc::ptr_eq(&other.shared, &bus.shared);
            if channels[..index].iter().any(is_same) {
                bail!("{} is in it twice", bus.name());
            }
        }
        let mut rates = stated.map(|rates| (rates, "the bus name or the program"));
        for bus in channels {
            if (bus.own(), bus.format()) != (first.own(), first.format()) {
                bail!(
                    "{} is node {} with {:?} frames and {} is node {} with {:?} frames: all channels are alike",
                    first.name(),
                    first.own().get(),
                    first.format(),
                    bus.name(),
                    bus.own().get(),
                    bus.format()
                );
            }
            let Some(told) = bus.bit_rates() else {
                continue;
            };
            let (rates, by) = *rates.get_or_insert((told, bus.name()));
            if rates != told {
                bail!(
                    "{} runs at {told:?}, and {by} says {rates:?}: all channels have one bit rate",
                    bus.name()
                );
            }
        }
        let Some((rates, _)) = rates else {
            bail!(
                "no channel tells its bit rate: add it to a name, {}@500k",
                first.name()
            );
        };
        check_rates(first.format(), rates)?;
        for rate in [Some(rates.nominal), rates.data].into_iter().flatten() {
            if !BIT_RATES.contains(&rate.get()) {
                bail!("a CAN bus doesn't run at {} bit/s", rate.get());
            }
        }
        Ok(Setup {
            config: CanBusConfig::new().own(first.own()).format(first.format()),
            rates,
            changed: Arc::default(),
            reopens: false,
        })
    }
}

/// The window of `rates`, which are within [BIT_RATES].
fn window_of(rates: BusBitRates) -> CopyWindow {
    let rate = |rate: u32| NonZeroU32::new(rate).expect("a bit rate of a CAN bus");
    let nominal = rate(rates.nominal.get());
    match rates.data {
        None => CopyWindow::classic(nominal),
        Some(data) => CopyWindow::fd(nominal, rate(data.get())),
    }
}

/// How long a channel may take longer than another one to get a frame out.
fn hold_of(rates: BusBitRates) -> Duration {
    HOLD_MIN.max(window_of(rates).sender() * HOLD_WINDOWS)
}

fn start<const N: usize>(
    name: String,
    members: Vec<Arc<Member>>,
    setup: Setup,
) -> Result<CanBus, anyhow::Error> {
    let Ok(members) = <[Arc<Member>; N]>::try_from(members) else {
        unreachable!("the caller picks N by their number");
    };
    let inner = Arc::new(Inner {
        name: name.clone(),
        members,
        config: setup.config,
        rates: Mutex::new(setup.rates),
        started: Instant::now(),
        sending: tokio::sync::Mutex::new(()),
        reading: tokio::sync::Mutex::new(Reading {
            slots: [None; N],
            turn: 0,
        }),
        copies: Mutex::new(Copies::new(window_of(setup.rates))),
        changed: setup.changed,
        reopening: Mutex::new(None),
    });
    if setup.reopens {
        let task = tokio::spawn(reopen_failed(Arc::downgrade(&inner), inner.changed.clone()));
        *inner.reopening.lock().expect("not poisoned") = Some(task.abort_handle());
    }
    let channels: Arc<dyn Channels> = inner.clone();
    CanBus::attach_with(name, Redundant(inner), setup.config, Some(channels))
}

/// Several channels as the interface of one bus.
struct Redundant<const N: usize>(Arc<Inner<N>>);

struct Inner<const N: usize> {
    /// Of the bus over all channels
    name: String,
    members: [Arc<Member>; N],
    config: CanBusConfig,
    rates: Mutex<BusBitRates>,
    /// Of the clock that the copies are matched by
    started: Instant,
    /// Held while a frame goes out, or the bit rates change: only a channel that [holds](Member::holds) one has a
    /// frame that waits otherwise
    sending: tokio::sync::Mutex<()>,
    reading: tokio::sync::Mutex<Reading<N>>,
    copies: Mutex<Copies<N>>,
    /// See [Setup::changed]
    changed: Arc<Notify>,
    /// The task that opens failed channels again
    reopening: Mutex<Option<AbortHandle>>,
}

impl<const N: usize> Drop for Inner<N> {
    fn drop(&mut self) {
        self.stop_reopening();
        for member in &self.members {
            member.stop_taking_back();
        }
    }
}

/// The oldest frame of each channel that was not looked at yet.
struct Reading<const N: usize> {
    slots: [Option<CanSlot>; N],
    /// The channel to look at first, so that all are read in turn
    turn: usize,
}

#[derive(Copy, Clone)]
struct CanSlot {
    frame: CanFrame,
    read_at: Instant,
}

/// What [Inner::pick] found.
enum Picked {
    /// The first copy of a frame
    Frame(CanFrame),
    /// Another copy, or a frame that comes too late
    Copy,
    /// A frame after a gap, which waits for other channels until then
    Held(Instant),
    Nothing,
}

/// One channel.
struct Member {
    name: String,
    /// The bit rates it was opened with
    first_rates: Option<BusBitRates>,
    link: Mutex<Link>,
    state: Mutex<MemberState>,
    /// See [Setup::changed]
    changed: Arc<Notify>,
}

/// The interface of a channel, another one after it was opened again.
struct Link {
    /// Its bus, which no longer reads the interface: it keeps the name taken and puts the interface back. `None` once it
    /// was closed to be opened again
    bus: Option<CanBus>,
    channel: Arc<dyn Channel>,
}

/// In place of an interface that was closed.
struct NoInterface;

impl NoInterface {
    fn error() -> io::Error {
        io::Error::new(io::ErrorKind::NotConnected, "it is not open")
    }
}

impl CanInterface for NoInterface {
    async fn send(&self, _: &CanFrame) -> io::Result<()> {
        Err(Self::error())
    }

    async fn receive(&self) -> io::Result<CanFrame> {
        Err(Self::error())
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        false
    }
}

struct MemberState {
    failed: Option<String>,
    /// It failed, and is not opened again
    is_final: bool,
    heard: Option<Instant>,
    /// The task that takes a frame back: until it is done, the frame may still go out
    taking_back: Option<AbortHandle>,
    /// The interface itself is gone, and with it every frame that waited there
    is_gone: bool,
    /// Since when it gets no frames
    out_since: Option<Instant>,
    /// How long it is left out the next time
    retry: Duration,
    skipped: u32,
    taken_back: u32,
}

/// Whether a channel gets a frame.
enum Offer {
    Yes,
    /// Only when no other one gets it out
    Spare,
    Never,
}

impl Member {
    fn new(bus: CanBus, channel: Arc<dyn Channel>, changed: Arc<Notify>) -> Self {
        Member {
            name: bus.name().to_owned(),
            first_rates: bus.bit_rates(),
            link: Mutex::new(Link {
                bus: Some(bus),
                channel,
            }),
            state: Mutex::new(MemberState {
                failed: None,
                is_final: false,
                heard: None,
                taking_back: None,
                is_gone: false,
                out_since: None,
                retry: RETRY_FIRST,
                skipped: 0,
                taken_back: 0,
            }),
            changed,
        }
    }

    fn state(&self) -> MutexGuard<'_, MemberState> {
        self.state.lock().expect("not poisoned")
    }

    fn link(&self) -> MutexGuard<'_, Link> {
        self.link.lock().expect("not poisoned")
    }

    fn channel(&self) -> Arc<dyn Channel> {
        self.link().channel.clone()
    }

    async fn close(&self) -> io::Result<()> {
        let bus = self.link().bus.clone();
        match bus {
            Some(bus) => bus.close().await,
            None => Ok(()),
        }
    }

    async fn set_bit_rates(&self, rates: BusBitRates) -> io::Result<()> {
        let bus = self.link().bus.clone();
        let bus = bus.ok_or_else(NoInterface::error)?;
        bus.set_bit_rates(rates).await
    }

    async fn check_bit_rates(&self, rates: BusBitRates) -> io::Result<()> {
        let bus = self.link().bus.clone();
        let bus = bus.ok_or_else(NoInterface::error)?;
        bus.check_bit_rates(rates).await
    }

    /// Lets go of the interface, which one handle keeps from being opened again.
    async fn release(&self) {
        let closed = Link {
            bus: None,
            channel: Arc::new(NoInterface),
        };
        let link = std::mem::replace(&mut *self.link(), closed);
        if let Some(bus) = link.bus
            && let Err(e) = bus.close().await
        {
            debug!("CAN bus {}: closing it: {e}", self.name);
        }
    }

    fn has_failed(&self) -> bool {
        self.state().failed.is_some()
    }

    /// A frame may still go out on it: the interface did not take it back yet.
    fn holds(&self) -> bool {
        self.state().taking_back.is_some()
    }

    /// Whether it can bring frames. One that failed to send may still tell that its interface is gone.
    fn is_read(&self) -> bool {
        let state = self.state();
        !state.is_gone && (state.failed.is_none() || state.taking_back.is_some())
    }

    fn fail(&self, reason: String) {
        warn!("CAN bus {}: it is out: {reason}", self.name);
        self.state().failed.get_or_insert(reason);
        self.changed.notify_waiters();
    }

    /// Reading it failed: its interface is gone.
    fn lost(&self, e: &io::Error) {
        self.state().is_gone = true;
        self.fail(format!("receive: {e}"));
    }

    fn stop_taking_back(&self) {
        if let Some(task) = self.state().taking_back.take() {
            task.abort();
        }
    }

    fn offer(&self, now: Instant) -> Offer {
        let state = self.state();
        if state.failed.is_some() || state.taking_back.is_some() {
            return Offer::Never;
        }
        let Some(since) = state.out_since else {
            return Offer::Yes;
        };
        let is_heard = state.heard.is_some_and(|heard| heard > since);
        let wait = if is_heard { state.retry } else { RETRY_SILENT };
        if now.duration_since(since) >= wait {
            Offer::Yes
        } else {
            Offer::Spare
        }
    }

    /// It got a frame out.
    fn sent(&self) {
        let mut state = self.state();
        if state.out_since.take().is_some() {
            debug!("CAN bus {}: it works again", self.name);
        }
        state.retry = RETRY_FIRST;
    }

    /// Takes back the frame that it did not get out, in a task that goes on until that is done. The task tells whether
    /// the frame was on the bus after all. `None` when it runs already.
    fn start_take_back(self: &Arc<Self>) -> Option<JoinHandle<bool>> {
        let mut state = self.state();
        if state.taking_back.is_some() {
            return None;
        }
        // the task needs the lock to end, so it can't end before its handle is here
        let task = tokio::spawn(self.clone().take_back());
        state.taking_back = Some(task.abort_handle());
        Some(task)
    }

    /// Leaves the channel out for a while, unless its frame was on the bus.
    async fn take_back(self: Arc<Self>) -> bool {
        let channel = self.channel();
        let mut again = TAKE_BACK_AGAIN;
        let taken = loop {
            match channel.take_back().await {
                Ok(taken) => break Some(taken),
                // with its frame
                Err(_) if self.state().is_gone => break None,
                Err(e) => debug!("CAN bus {}: taking a frame back: {e}", self.name),
            }
            sleep(again).await;
            again = (again * 2).min(TAKE_BACK_AGAIN_MAX);
        };
        if taken == Some(TakeBack::Sent) {
            self.sent();
        }
        {
            let mut state = self.state();
            state.taking_back = None;
            if taken == Some(TakeBack::Dropped) {
                if state.out_since.replace(Instant::now()).is_some() {
                    state.retry = (state.retry * 2).min(RETRY_MAX);
                }
                state.taken_back = state.taken_back.wrapping_add(1);
            }
        }
        self.changed.notify_waiters();
        debug!("CAN bus {}: stuck, its frame: {taken:?}", self.name);
        taken == Some(TakeBack::Sent)
    }
}

/// A frame on its way out on a channel, by the channel's index.
type Sending<'a> = (usize, BoxIo<'a>);

/// Waits for the first of `sending` that is done, and removes it. Cancel-safe.
async fn first_done(sending: &mut Vec<Sending<'_>>) -> (usize, io::Result<()>) {
    std::future::poll_fn(|cx| {
        for index in 0..sending.len() {
            let (bus, sent) = &mut sending[index];
            if let Poll::Ready(result) = sent.as_mut().poll(cx) {
                let bus = *bus;
                drop(sending.swap_remove(index));
                return Poll::Ready((bus, result));
            }
        }
        Poll::Pending
    })
    .await
}

impl<const N: usize> Inner<N> {
    /// The time that copies are matched by. It starts late enough for a frame to have come before the first look.
    fn time(&self, at: Instant) -> wire_weaver::lifecycle::Instant {
        let passed = LATE_MAX + at.saturating_duration_since(self.started);
        let micros = u64::try_from(passed.as_micros()).expect("585 000 years");
        wire_weaver::lifecycle::Instant::from_micros(micros)
    }

    fn copies(&self) -> MutexGuard<'_, Copies<N>> {
        self.copies.lock().expect("not poisoned")
    }

    fn rates(&self) -> BusBitRates {
        *self.rates.lock().expect("not poisoned")
    }

    /// Every channel failed, and why.
    fn all_failed(&self) -> io::Error {
        let why = self.members.iter().map(|member| {
            let state = member.state();
            let reason = state.failed.as_deref().unwrap_or("it takes no frame");
            format!("{}: {reason}", member.name)
        });
        io::Error::new(
            io::ErrorKind::BrokenPipe,
            why.collect::<Vec<_>>().join("; "),
        )
    }

    /// Hands `frame` to the channel `bus`, and is done once the frame is on the wire.
    fn hand<'a>(&self, bus: usize, frame: &'a CanFrame) -> Sending<'a> {
        let channel = self.members[bus].channel();
        let sent = async move {
            channel.send(frame).await?;
            channel.settled().await
        };
        (bus, Box::pin(sent))
    }

    /// Waits until no channel has a frame that could still go out.
    async fn released(&self, limit: Duration) -> io::Result<()> {
        let until = Instant::now() + limit;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let Some(member) = self.members.iter().find(|member| member.holds()) else {
                return Ok(());
            };
            if timeout_at(until, changed).await.is_err() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "{} did not take a frame back, which could still go out and run a request again",
                        member.name
                    ),
                ));
            }
        }
    }

    /// Sends `frame` on all channels that work. Afterwards none of them has a frame that waits, or it
    /// [holds](Member::holds) it.
    async fn send_on_all(&self, frame: &CanFrame) -> io::Result<()> {
        self.released(HOLDS_TIMEOUT).await?;
        let started = Instant::now();
        let hold = hold_of(self.rates());
        let mut sending = Vec::with_capacity(N);
        let mut spare = Vec::new();
        let mut failed = Vec::new();
        for (bus, member) in self.members.iter().enumerate() {
            match member.offer(started) {
                Offer::Yes => sending.push(self.hand(bus, frame)),
                Offer::Spare => spare.push(bus),
                Offer::Never => {}
            }
        }
        let mut is_sent = false;
        let mut until = started + hold;
        loop {
            if sending.is_empty() {
                if is_sent || spare.is_empty() {
                    break;
                }
                sending.extend(spare.drain(..).map(|bus| self.hand(bus, frame)));
            }
            match timeout_at(until, first_done(&mut sending)).await {
                Ok((bus, Ok(()))) => {
                    self.members[bus].sent();
                    if !is_sent {
                        is_sent = true;
                        until = Instant::now() + hold;
                    }
                }
                // what became of the frame is unknown
                Ok((bus, Err(e))) => failed.push((bus, format!("send: {e}"))),
                Err(_elapsed) if is_sent => break,
                Err(_elapsed) => {
                    if until >= started + SEND_TIMEOUT {
                        break;
                    }
                    until = started + SEND_TIMEOUT.max(hold);
                    sending.extend(spare.drain(..).map(|bus| self.hand(bus, frame)));
                }
            }
        }
        for bus in spare {
            let mut state = self.members[bus].state();
            state.skipped = state.skipped.wrapping_add(1);
        }
        let mut stuck: Vec<usize> = sending.iter().map(|(bus, _)| *bus).collect();
        stuck.extend(failed.iter().map(|(bus, _)| *bus));
        // before anything is taken back: they would go on handing the frame over
        drop(sending);
        let tasks: Vec<_> = stuck
            .iter()
            .filter_map(|bus| self.members[*bus].start_take_back())
            .collect();
        let until = Instant::now() + TAKE_BACK_TIMEOUT;
        for task in tasks {
            is_sent |= matches!(timeout_at(until, task).await, Ok(Ok(true)));
        }
        for (bus, reason) in failed {
            self.members[bus].fail(reason);
        }
        if is_sent {
            Ok(())
        } else if self.members.iter().all(|member| member.has_failed()) {
            Err(self.all_failed())
        } else {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "no channel got a frame out: no other node acknowledges, or the controllers are bus-off",
            ))
        }
    }

    /// Takes back what still waits on any channel, before the interfaces close.
    async fn clear(&self) -> io::Result<()> {
        let until = Instant::now() + HOLD_MIN;
        for member in &self.members {
            if member.has_failed() || member.holds() {
                continue;
            }
            let channel = member.channel();
            if !matches!(timeout_at(until, channel.settled()).await, Ok(Ok(()))) {
                // the task goes on by itself, `released` waits for it
                drop(member.start_take_back());
            }
        }
        self.released(TAKE_BACK_TIMEOUT).await
    }

    /// Reads what the channels with an empty slot have. Waits for a frame when all slots are empty, and with `until`
    /// until then for another one, or for a channel that changes.
    async fn fill(
        &self,
        slots: &mut [Option<CanSlot>; N],
        until: Option<Instant>,
    ) -> io::Result<()> {
        let changed = self.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let mut reads: Vec<(usize, BoxIo<'static, CanFrame>)> = Vec::with_capacity(N);
        for (bus, member) in self.members.iter().enumerate() {
            if slots[bus].is_none() && member.is_read() {
                let channel = member.channel();
                let read = async move { channel.receive().await };
                reads.push((bus, Box::pin(read)));
            }
        }
        let has_frame = until.is_none() && slots.iter().any(Option::is_some);
        let filling = std::future::poll_fn(|cx| {
            let before = reads.len();
            reads.retain_mut(|(bus, read)| {
                let Poll::Ready(read) = read.as_mut().poll(cx) else {
                    return true;
                };
                let member = &self.members[*bus];
                match read {
                    Ok(frame) => {
                        let read_at = Instant::now();
                        member.state().heard = Some(read_at);
                        slots[*bus] = Some(CanSlot { frame, read_at });
                    }
                    Err(e) => member.lost(&e),
                }
                false
            });
            let is_done = has_frame || reads.len() < before || reads.is_empty();
            if is_done || changed.as_mut().poll(cx).is_ready() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        match until {
            None => filling.await,
            Some(until) => {
                if timeout_at(until, filling).await.is_err() {
                    trace!("no CAN channel brought what is missing before a frame");
                }
            }
        }
        let has_none = slots.iter().all(Option::is_none);
        if has_none && self.members.iter().all(|member| member.has_failed()) {
            return Err(self.all_failed());
        }
        Ok(())
    }

    /// Takes the next frame out of the slots.
    fn pick(&self, reading: &mut Reading<N>) -> Picked {
        let now = Instant::now();
        let can_bring: [bool; N] = std::array::from_fn(|bus| {
            reading.slots[bus].is_none() && !self.members[bus].has_failed()
        });
        let mut copies = self.copies();
        let Some((bus, slot)) = self.next(&copies, reading, now) else {
            return Picked::Nothing;
        };
        let until = slot.read_at + GAP_HOLD;
        let gap = Arrival::First { gap: true };
        if now < until && copies.look(bus, &slot.frame, self.time(now)) == gap {
            if copies.may_fill_gap(&slot.frame, self.time(now), &can_bring) {
                return Picked::Held(until);
            }
        }
        reading.turn = (bus + 1) % N;
        reading.slots[bus] = None;
        match copies.take(bus, &slot.frame, self.time(now)) {
            Arrival::First { .. } => Picked::Frame(slot.frame),
            Arrival::Copy | Arrival::Repeat | Arrival::Late => Picked::Copy,
        }
    }

    /// The channel whose frame goes next: one that follows what was passed on, or else one that no other frame here
    /// goes before.
    fn next(
        &self,
        copies: &Copies<N>,
        reading: &Reading<N>,
        now: Instant,
    ) -> Option<(usize, CanSlot)> {
        let mut next: Option<(usize, CanSlot)> = None;
        for bus in (reading.turn..N).chain(0..reading.turn) {
            let Some(slot) = reading.slots[bus] else {
                continue;
            };
            let arrival = copies.look(bus, &slot.frame, self.time(now));
            if arrival != (Arrival::First { gap: true }) {
                return Some((bus, slot));
            }
            if next.is_none_or(|(_, first)| precedes(&slot.frame, &first.frame)) {
                next = Some((bus, slot));
            }
        }
        next
    }

    /// Switches every channel that works, or none.
    async fn switch(&self, rates: BusBitRates) -> io::Result<()> {
        let before = self.rates();
        let working = || self.members.iter().filter(|member| !member.has_failed());
        for (index, member) in working().enumerate() {
            let Err(e) = member.set_bit_rates(rates).await else {
                continue;
            };
            for switched in working().take(index) {
                if let Err(e) = switched.set_bit_rates(before).await {
                    switched.fail(format!("going back to the old bit rates: {e}"));
                }
            }
            return Err(io::Error::new(
                e.kind(),
                format!("CAN bus {}: {e}", member.name),
            ));
        }
        *self.rates.lock().expect("not poisoned") = rates;
        *self.copies() = Copies::new(window_of(rates));
        Ok(())
    }

    fn stop_reopening(&self) {
        let mut task = self.reopening.lock().expect("not poisoned");
        if let Some(task) = task.take() {
            task.abort();
        }
    }

    /// Opens the failed channels again. One that isn't there yet stays failed.
    async fn reopen_all(&self) {
        for member in &self.members {
            {
                let state = member.state();
                if state.failed.is_none() || state.is_final {
                    continue;
                }
            }
            if member.holds() {
                continue;
            }
            match self.reopen(member).await {
                Ok(Ok(())) => info!("CAN bus {}: it is open again", member.name),
                Ok(Err(other)) => {
                    warn!("CAN bus {}: it stays out: {other}", member.name);
                    let mut state = member.state();
                    state.failed = Some(other);
                    state.is_final = true;
                }
                Err(e) => debug!("CAN bus {}: not open yet: {e:#}", member.name),
            }
        }
    }

    /// Opens a failed channel by its name, and takes it into the bus. The inner error is why it doesn't belong there any
    /// more.
    async fn reopen(&self, member: &Member) -> Result<Result<(), String>, anyhow::Error> {
        member.release().await;
        if let Err(e) = await_closing(|bus| bus == member.name).await {
            debug!("CAN bus {}: closing its last opening: {e}", member.name);
        }
        let bus = open_interface(&member.name).await?;
        if (bus.own(), bus.format()) != (self.config.own, self.config.format) {
            return Ok(Err(format!(
                "it is node {} with {:?} frames now, not node {} with {:?} frames",
                bus.own().get(),
                bus.format(),
                self.config.own.get(),
                self.config.format
            )));
        }
        let Some(channel) = bus.shared.channel.clone() else {
            bail!("it goes through the ww hub");
        };
        channel.check_take_back().await?;
        let _turn = self.sending.lock().await;
        let rates = self.rates();
        if let Some(told) = bus.bit_rates().filter(|told| *told != rates) {
            if Some(told) != member.first_rates {
                return Ok(Err(format!("it runs at {told:?} now, not at {rates:?}")));
            }
            // spirit-level: allow(lock-held-across) no frame goes out while a channel switches
            bus.set_bit_rates(rates).await?;
        }
        bus.lend(&self.name);
        *member.link() = Link {
            bus: Some(bus),
            channel,
        };
        {
            let mut state = member.state();
            state.failed = None;
            state.is_gone = false;
            state.out_since = None;
            state.retry = RETRY_FIRST;
        }
        self.changed.notify_waiters();
        Ok(Ok(()))
    }
}

/// Opens failed channels again until the bus is gone.
async fn reopen_failed<const N: usize>(inner: Weak<Inner<N>>, changed: Arc<Notify>) {
    let mut again = REOPEN_FIRST;
    loop {
        let waiting = changed.notified();
        tokio::pin!(waiting);
        waiting.as_mut().enable();
        let is_needed = {
            let Some(inner) = inner.upgrade() else {
                return;
            };
            inner.members.iter().any(|member| {
                let state = member.state();
                state.failed.is_some() && !state.is_final
            })
        };
        if !is_needed {
            again = REOPEN_FIRST;
            waiting.await;
            continue;
        }
        sleep(again).await;
        again = (again * 2).min(REOPEN_MAX);
        let Some(inner) = inner.upgrade() else {
            return;
        };
        inner.reopen_all().await;
    }
}

impl<const N: usize> Channels for Inner<N> {
    fn health(&self) -> Vec<ChannelHealth> {
        let now = Instant::now();
        let received = self.copies().health(self.time(now));
        let each = self.members.iter().zip(received);
        each.map(|(member, rx)| {
            let state = member.state();
            let is_quiet = rx.last_frame.is_none();
            ChannelHealth {
                name: member.name.clone(),
                works: state.failed.is_none()
                    && state.taking_back.is_none()
                    && state.out_since.is_none()
                    && (rx.works || is_quiet),
                silent_for: state
                    .heard
                    .map(|heard| now.saturating_duration_since(heard)),
                missing: rx.missing,
                differing: rx.differing,
                late: rx.late,
                skipped: state.skipped,
                taken_back: state.taken_back,
                failed: state.failed.clone(),
            }
        })
        .collect()
    }
}

impl<const N: usize> CanInterface for Redundant<N> {
    async fn send(&self, frame: &CanFrame) -> io::Result<()> {
        let _turn = self.0.sending.lock().await;
        // spirit-level: allow(lock-held-across) one frame at a time: the next one waits until no channel has this one
        self.0.send_on_all(frame).await
    }

    /// Every send waits for that itself.
    async fn settled(&self) -> io::Result<()> {
        Ok(())
    }

    /// Cancel-safe: what was read stays in the slots.
    async fn receive(&self) -> io::Result<CanFrame> {
        let mut reading = self.0.reading.lock().await;
        let mut until = None;
        loop {
            // spirit-level: allow(lock-held-across) the one reader's own state, which outlives a cancelled read
            self.0.fill(&mut reading.slots, until).await?;
            until = match self.0.pick(&mut reading) {
                Picked::Frame(frame) => return Ok(frame),
                Picked::Held(until) => Some(until),
                Picked::Copy | Picked::Nothing => None,
            };
        }
    }

    /// Of all controllers. Another channel may have brought the frames all the same.
    fn take_rx_overflows(&self) -> u32 {
        let each = self.0.members.iter();
        each.fold(0, |sum, member| {
            sum.saturating_add(member.channel().take_rx_overflows())
        })
    }

    fn is_fd(&self) -> bool {
        matches!(self.0.config.format, CanFormat::Fd { .. })
    }

    fn bit_rates(&self) -> Option<BusBitRates> {
        let mut members = self.0.members.iter();
        let can_all = members.all(|member| member.first_rates.is_some());
        can_all.then(|| self.0.rates())
    }

    async fn set_bit_rates(&self, rates: BusBitRates) -> io::Result<()> {
        let _turn = self.0.sending.lock().await;
        // spirit-level: allow(lock-held-across) no frame goes out while the channels switch
        self.0.released(HOLDS_TIMEOUT).await?;
        // spirit-level: allow(lock-held-across) as above
        self.0.switch(rates).await
    }

    async fn check_bit_rates(&self, rates: BusBitRates) -> io::Result<()> {
        let working = self.0.members.iter().filter(|member| !member.has_failed());
        for member in working {
            member.check_bit_rates(rates).await?;
        }
        Ok(())
    }

    /// Takes back what waits, then closes every channel. The first failure is returned.
    async fn close(&self) -> io::Result<()> {
        self.0.stop_reopening();
        // a send that was under way was dropped, and what it handed over may still wait
        let _turn = self.0.sending.lock().await;
        // spirit-level: allow(lock-held-across) nothing is sent on a bus that closes
        let mut result = self.0.clear().await;
        for member in &self.0.members {
            // after this the interface belongs to others
            member.stop_taking_back();
            // spirit-level: allow(lock-held-across) as above
            result = result.and(member.close().await);
        }
        result
    }
}

/// A channel in the name of a redundant bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChannelName {
    pub(super) name: String,
    /// The bit rates that follow the name of an interface which takes none, `vcan0@1M`
    pub(super) rates: Option<BusBitRates>,
}

/// The channels that `name` joins with `+`, `None` for the name of one interface.
pub(super) fn channels_of(name: &str) -> Option<Vec<ChannelName>> {
    if !name.contains(SEPARATOR) {
        return None;
    }
    // an adapter's label may have a `+` in it, `ww_can:a+b@1M`: its first half then lacks the bit rate
    let is_part = |part: &str| !part.is_empty() && (part.contains('@') || !part.contains(':'));
    if !name.split(SEPARATOR).all(is_part) {
        return None;
    }
    Some(name.split(SEPARATOR).map(channel_name).collect())
}

fn channel_name(part: &str) -> ChannelName {
    let whole = ChannelName {
        name: part.to_owned(),
        rates: None,
    };
    // two openers of one name fail when it is opened
    let takes_rates = part.starts_with(GS_USB_PREFIX) || !matches!(opener(part), Ok(None));
    if takes_rates || CanBus::find(part).is_some() {
        return whole;
    }
    match part.rsplit_once('@') {
        Some((name, rates)) if is_bit_rates(rates) => ChannelName {
            name: name.to_owned(),
            rates: parse_bit_rates(rates).ok(),
        },
        _ => whole,
    }
}

/// Whether the bus `name` is a redundant one with the channel `channel`.
pub(super) fn has_channel(name: &str, channel: &str) -> bool {
    channels_of(name).is_some_and(|all| all.iter().any(|c| c.name == channel))
}

/// Opens the channels of the redundant bus `name`, or takes those that are attached in this process, and attaches it.
pub(super) async fn open(name: &str, channels: Vec<ChannelName>) -> Result<CanBus, anyhow::Error> {
    let mut rates = None;
    let mut buses = Vec::with_capacity(channels.len());
    for channel in channels {
        if let Some(stated) = channel.rates
            && *rates.get_or_insert(stated) != stated
        {
            bail!("CAN bus {name}: all channels have one bit rate");
        }
        buses.push(open_channel(channel.name).await?);
    }
    CanBus::join(name.to_owned(), buses, rates, true).await
}

/// Boxed: opening a bus by name opens its channels by name.
fn open_channel(name: String) -> OpenFuture {
    Box::pin(async move { find_or_open(&name).await })
}
