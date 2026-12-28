//! The bus and the task that moves the clock for it.

use std::fmt::Write;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use crate::fault::{Attempt, Fault};
use crate::log::LogEntry;
use crate::medium::{AlarmKey, Medium};
use crate::node::{Node, NodeConfig, NodeKey};
use crate::timing::BitRate;

/// Decides what goes wrong with a transmission
pub(crate) type FaultHook = Box<dyn FnMut(&Attempt<'_>) -> Option<Fault> + Send>;

/// How often the bus lets every other task run before it goes on, after something that they can see. A task that yields
/// runs again once no other task is ready, or after tokio's 61 polls, so the tasks woken by a frame, and those they wake
/// in turn, are all done with it when the clock moves.
const SETTLE_YIELDS: usize = 4;
/// Tokio's timers fire on whole milliseconds, so the clock stops at each one for them
const TIMER_TICK: Duration = Duration::from_millis(1);

/// From this many ticks without anything due on the bus on, the driver leaves the clock to tokio.
const QUIET_TICKS_MIN: u32 = 4;

/// The ticks before something is due that the driver steps through itself: tokio's timers end up to one tick late.
const QUIET_END_TICKS: u32 = 2;

/// What a bus is like.
#[derive(Clone, Debug)]
pub struct BusConfig {
    /// The bit rate of the arbitration, and of all of a classic frame.
    pub bit_rate: BitRate,
    /// The bit rate of the data phase of CAN FD frames that switch to it. `None` is a classic bus, where nodes can't
    /// send CAN FD frames.
    pub data_rate: Option<BitRate>,
    /// The interface name in [Bus::candump].
    pub interface: String,
    /// The log keeps this many entries, the newest ones.
    pub log_len_max: usize,
}

impl BusConfig {
    /// A classic CAN bus.
    pub fn classic(bit_rate: BitRate) -> Self {
        Self {
            bit_rate,
            data_rate: None,
            interface: "can0".to_owned(),
            log_len_max: 65_536,
        }
    }

    /// A CAN FD bus; classic frames can be sent on it too.
    pub fn fd(bit_rate: BitRate, data_rate: BitRate) -> Self {
        Self {
            data_rate: Some(data_rate),
            ..Self::classic(bit_rate)
        }
    }
}

/// A simulated CAN bus, see the [crate docs](crate). It runs until the last handle to it and its nodes is dropped.
#[derive(Clone)]
pub struct Bus {
    shared: Arc<Shared>,
}

/// What the bus, its nodes and the driver share
pub(crate) struct Shared {
    medium: Mutex<Medium>,
    made_at: Instant,
    /// The buses that share its driver
    group: Arc<Group>,
    /// Woken when the bus may have become idle: after each step that others see, and with every change of a node
    changed: Notify,
}

impl Drop for Shared {
    fn drop(&mut self) {
        // the driver sees that the bus is gone
        self.group.wake.notify_one();
    }
}

/// Buses beside each other: one driver moves the clock for all of them
struct Group {
    buses: Mutex<Vec<Weak<Shared>>>,
    /// Wakes the driver
    wake: Notify,
}

impl Group {
    /// The buses that still have handles.
    fn alive(&self) -> Vec<Arc<Shared>> {
        let mut buses = self.buses.lock().unwrap_or_else(PoisonError::into_inner);
        buses.retain(|bus| bus.strong_count() > 0);
        buses.iter().filter_map(Weak::upgrade).collect()
    }

    /// Does the next thing on the bus where it is due first, and says what to wait for after it.
    fn step(&self) -> Option<Next> {
        let buses = self.alive();
        let made_at = buses.first()?.made_at;
        let next = buses
            .iter()
            .filter_map(|bus| Some((bus.read(|medium| medium.next_due())?, bus)))
            .min_by_key(|(due, _)| *due);
        Some(match next {
            None => Next::Change,
            Some((due, bus)) => bus.step(due, made_at),
        })
    }
}

impl Shared {
    fn new(config: BusConfig, made_at: Instant, group: Arc<Group>) -> Arc<Self> {
        let shared = Arc::new(Shared {
            medium: Mutex::new(Medium::new(config)),
            made_at,
            group: group.clone(),
            changed: Notify::new(),
        });
        let mut buses = group.buses.lock().unwrap_or_else(PoisonError::into_inner);
        buses.push(Arc::downgrade(&shared));
        shared
    }

    pub(crate) fn read<T>(&self, use_medium: impl FnOnce(&mut Medium) -> T) -> T {
        let mut medium = self
            .medium
            .lock()
            .expect("the bus stopped: a fault hook or the simulator panicked");
        use_medium(&mut medium)
    }

    /// Changes something the driver has to know of.
    pub(crate) fn change<T>(&self, change: impl FnOnce(&mut Medium, Duration) -> T) -> T {
        let now = self.made_at.elapsed();
        let result = self.read(|medium| change(medium, now));
        self.changed.notify_waiters();
        self.group.wake.notify_one();
        result
    }

    /// The medium for a destructor. Unlike the other calls it works after a panic, because a test's nodes are dropped
    /// while it unwinds.
    fn lock_to_drop(&self) -> MutexGuard<'_, Medium> {
        self.medium.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a node off the bus.
    pub(crate) fn detach(&self, key: NodeKey) {
        let now = self.made_at.elapsed();
        self.lock_to_drop().detach(key, now);
        self.changed.notify_waiters();
        self.group.wake.notify_one();
    }

    /// Does what is due at `due` if it is time, and says what to wait for after it.
    fn step(&self, due: Duration, made_at: Instant) -> Next {
        let now = made_at.elapsed();
        if due <= now {
            if !self.read(|medium| medium.process(due)) {
                return Next::Step;
            }
            self.changed.notify_waiters();
            return Next::Settle;
        }
        if due - now > QUIET_TICKS_MIN * TIMER_TICK {
            return Next::Quiet(made_at + due - QUIET_END_TICKS * TIMER_TICK);
        }
        let into_tick = now.as_nanos() % TIMER_TICK.as_nanos();
        let tick = TIMER_TICK - Duration::from_nanos(into_tick as u64);
        match due - now {
            // no timer of tokio's fires in the middle of a tick
            left if left < tick => Next::Pass(left),
            _ => Next::Tick(tick),
        }
    }
}

/// What the driver waits for
enum Next {
    /// Nothing: no other task sees what happened
    Step,
    /// The other tasks see what happened
    Settle,
    /// This much time, with nothing in it for the other tasks
    Pass(Duration),
    /// This much time, to a tick of tokio's timers
    Tick(Duration),
    /// Nothing happens on the bus until then: tokio moves the clock, from one timer of the test to the next
    Quiet(Instant),
    /// A node does something
    Change,
}

/// A time the driver stops at and wakes one task, for as long as this lives
struct Alarm<'a> {
    shared: &'a Shared,
    key: AlarmKey,
}

impl<'a> Alarm<'a> {
    fn set(shared: &'a Shared, at: Duration, waker: &Waker) -> Self {
        let key = shared.read(|medium| medium.set_alarm(at, waker));
        shared.group.wake.notify_one();
        Self { shared, key }
    }
}

impl Drop for Alarm<'_> {
    fn drop(&mut self) {
        self.shared.lock_to_drop().clear_alarm(self.key);
    }
}

/// Wakes everyone who waits for a bus when the driver panics, so that they see it instead of waiting forever
struct WakeOnPanic(Weak<Group>);

impl Drop for WakeOnPanic {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        for shared in self.0.upgrade().iter().flat_map(|group| group.alive()) {
            shared.lock_to_drop().wake_all();
            shared.changed.notify_waiters();
        }
    }
}

async fn drive(group: Arc<Group>) {
    let _wake_on_panic = WakeOnPanic(Arc::downgrade(&group));
    let mut is_settled = false;
    loop {
        if !is_settled {
            for _ in 0..SETTLE_YIELDS {
                tokio::task::yield_now().await;
            }
            // the step below sees every change so far
            pin!(group.wake.notified()).enable();
        }
        let Some(next) = group.step() else {
            return;
        };
        is_settled = matches!(next, Next::Step | Next::Pass(_));
        match next {
            Next::Step | Next::Settle => {}
            Next::Pass(time) | Next::Tick(time) => tokio::time::advance(time).await,
            Next::Quiet(until) => tokio::select! {
                () = tokio::time::sleep_until(until) => {}
                () = group.wake.notified() => {}
            },
            Next::Change => group.wake.notified().await,
        }
    }
}

impl Bus {
    /// Makes a bus and spawns the task that runs it.
    ///
    /// # Panics
    ///
    /// Panics when called outside of a tokio runtime whose clock is paused (`#[tokio::test(start_paused = true)]`).
    pub fn new(config: BusConfig) -> Self {
        // an advance by nothing has no effect, but it panics right here when the clock is not paused
        let _pending = pin!(tokio::time::advance(Duration::ZERO))
            .poll(&mut Context::from_waker(Waker::noop()));
        let group = Arc::new(Group {
            buses: Mutex::new(Vec::new()),
            wake: Notify::new(),
        });
        let shared = Shared::new(config, Instant::now(), group.clone());
        tokio::spawn(drive(group));
        Self { shared }
    }

    /// Another handle of a node's bus.
    pub(crate) fn of(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    /// Makes a second bus beside this one, for nodes that are on both. Both have the same clock, and what happens on them
    /// happens in the order of its times; [Self::new] twice does not give that.
    pub fn beside(&self, config: BusConfig) -> Self {
        let group = self.shared.group.clone();
        let shared = Shared::new(config, self.shared.made_at, group);
        Self { shared }
    }

    /// Puts a node on the bus.
    ///
    /// # Panics
    ///
    /// Panics when `config` has no TX mailbox or no RX FIFO.
    pub fn attach(&self, config: NodeConfig) -> Node {
        let (key, changed) = self.shared.change(|medium, _| {
            let (key, controller) = medium.attach(config);
            (key, controller.changed.clone())
        });
        Node::new(self.shared.clone(), key, changed)
    }

    /// The time since the bus was made, the clock of the log and of [Received::at](crate::Received::at).
    pub fn now(&self) -> Duration {
        self.shared.made_at.elapsed()
    }

    /// Waits for `duration` to the nanosecond, where tokio's own timers wait for a whole millisecond. A test gets to a
    /// point in the middle of a frame with it.
    pub async fn sleep(&self, duration: Duration) {
        let at = self.now() + duration;
        let mut alarm = None;
        poll_fn(|cx| {
            if self.now() >= at {
                return Poll::Ready(());
            }
            match &alarm {
                Some(Alarm { key, .. }) => {
                    (self.shared).read(|medium| medium.set_waker(*key, cx.waker()))
                }
                None => alarm = Some(Alarm::set(&self.shared, at, cx.waker())),
            }
            Poll::Pending
        })
        .await;
    }

    /// Puts `fault` on the next transmission, or after the faults already waiting for one.
    pub fn inject(&self, fault: Fault) {
        self.shared.read(|medium| medium.inject(fault));
    }

    /// Asks `hook` about every transmission that [Self::inject] has no fault for. It replaces the hook set before.
    ///
    /// The hook runs while the bus is locked, so it must not call the bus or a node. A panic in it stops the bus, and
    /// every later call panics.
    pub fn set_faults(&self, hook: impl FnMut(&Attempt<'_>) -> Option<Fault> + Send + 'static) {
        self.shared
            .read(|medium| medium.set_hook(Some(Box::new(hook))));
    }

    /// Removes the hook of [Self::set_faults].
    pub fn clear_faults(&self) {
        self.shared.read(|medium| medium.set_hook(None));
    }

    /// Waits until the bus is idle and no frame waits to be sent. Frames of a node that stays off the bus don't
    /// count. A node alone on the bus repeats its frame without end, so this never returns then.
    pub async fn wait_idle(&self) {
        loop {
            let mut changed = pin!(self.shared.changed.notified());
            changed.as_mut().enable();
            if self.shared.read(|medium| medium.is_quiet()) {
                return;
            }
            changed.await;
        }
    }

    /// What happened on the bus so far, the newest [BusConfig::log_len_max] entries.
    pub fn log(&self) -> Vec<LogEntry> {
        self.shared.read(|medium| medium.log().copied().collect())
    }

    /// [Self::log] as `candump -L` writes it, for the tools that read such logs. Errors are SocketCAN error frames.
    pub fn candump(&self) -> String {
        self.shared.read(|medium| {
            let mut text = String::new();
            for entry in medium.log() {
                writeln!(text, "{}", entry.candump(&medium.config.interface))
                    .expect("writing to a String doesn't fail");
            }
            text
        })
    }
}
