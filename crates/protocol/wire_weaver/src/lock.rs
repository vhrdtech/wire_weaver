//! The lock of a node (CBUS-26): whether a device takes requests that leave a lasting change.
//!
//! A device whose mode is [AccessMode::Locked] refuses an item with the effect `persist`, `destructive`, `permanent` or
//! `reset`, one of a firmware update trait and one without a declared effect, unless a person at the device opened its
//! [NodeLock]. Reads, streams and daily control stay free. There is no key: the lock never asks who sent a request.
//!
//! A server checks it with `ww_codegen!(.., lock = true)`; without that argument nothing of this is in the firmware.

use core::cell::Cell;
use core::time::Duration;

use critical_section::Mutex;
use exact_units::Millis;

use crate::lifecycle::{Instant, ResetCause};

/// How long the lock is open after power came on, unless [NodeLock::with_start_window] says otherwise.
pub const START_WINDOW_DEFAULT: Millis<u32> = Millis::new(60_000);

/// How long a press of the button opens the lock, for [NodeLock::open_for].
pub const BUTTON_WINDOW_DEFAULT: Millis<u32> = Millis::new(300_000);

/// Whether a device protects what leaves a lasting change. The firmware keeps it over reboots.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum AccessMode {
    /// Every request is taken.
    #[default]
    Open,
    /// A lasting change needs the open lock.
    Locked,
}

/// The mode was not changed, for the lock is closed: a person at the device opens it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LockClosed;

impl core::fmt::Display for LockClosed {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the lock of the device is closed")
    }
}

impl core::error::Error for LockClosed {}

#[derive(Copy, Clone)]
struct State {
    mode: AccessMode,
    /// The lock is open before this time, closed without one.
    open_until: Option<Instant>,
}

/// The lock of a device, in one `static` for all its servers.
///
/// It reads the clock itself each time it is asked, so nothing has to run for it to close. Until [NodeLock::start] it
/// is locked and closed: a firmware that forgets the call refuses lasting changes instead of taking them.
///
/// ```
/// use wire_weaver::lifecycle::{Instant, ResetCause};
/// use wire_weaver::lock::{AccessMode, BUTTON_WINDOW_DEFAULT, NodeLock};
///
/// fn now() -> Instant {
///     Instant::from_millis(5)
/// }
///
/// static LOCK: NodeLock = NodeLock::new(now);
///
/// // the mode kept in flash, and why the device started
/// LOCK.start(AccessMode::Locked, ResetCause::Software);
/// assert!(!LOCK.permits_lasting_change());
/// // the button
/// LOCK.open_for(BUTTON_WINDOW_DEFAULT);
/// assert!(LOCK.permits_lasting_change());
/// ```
pub struct NodeLock {
    clock: fn() -> Instant,
    start_window: Millis<u32>,
    state: Mutex<Cell<State>>,
}

impl NodeLock {
    /// A closed lock on the monotonic clock `clock`, which counts from the start of the device.
    pub const fn new(clock: fn() -> Instant) -> Self {
        NodeLock {
            clock,
            start_window: START_WINDOW_DEFAULT,
            state: Mutex::new(Cell::new(State {
                mode: AccessMode::Locked,
                open_until: None,
            })),
        }
    }

    /// The lock with another window after power-on. Zero: only [NodeLock::open_for] opens it.
    #[must_use]
    pub const fn with_start_window(mut self, start_window: Millis<u32>) -> Self {
        self.start_window = start_window;
        self
    }

    /// Takes the mode the firmware kept, once when the device starts and before a host can reach it.
    ///
    /// The lock is open for the start window after [ResetCause::PowerOn] alone. Any other cause leaves it closed, for
    /// a request can bring on a software reset.
    ///
    /// A firmware that starts an image on trial opens the lock itself, for the host has to confirm the image after that
    /// reset and would be refused. No request can misuse this: only an update that the lock permitted brings on a trial.
    ///
    /// ```
    /// # use wire_weaver::lifecycle::{Instant, ResetCause};
    /// # use wire_weaver::lock::{AccessMode, NodeLock};
    /// # use exact_units::Millis;
    /// # let on_trial = true;
    /// # let lock = NodeLock::new(|| Instant::from_millis(5));
    /// lock.start(AccessMode::Locked, ResetCause::Software);
    /// if on_trial {
    ///     lock.open_for(Millis::new(120_000));
    /// }
    /// assert!(lock.permits_lasting_change());
    /// ```
    pub fn start(&self, mode: AccessMode, cause: ResetCause) {
        let open_until = match cause {
            ResetCause::PowerOn => Some(self.after(self.start_window)),
            _ => None,
        };
        self.set(State { mode, open_until });
    }

    /// Opens the lock for `time` from now: a person pressed the button of the device. A lock that is open for longer
    /// stays so.
    ///
    /// Call it only for what needs a person at the device, never for a request. The one exception is an image on trial,
    /// see [NodeLock::start].
    pub fn open_for(&self, time: Millis<u32>) {
        let until = self.after(time);
        self.update(|state| state.open_until = state.open_until.max(Some(until)));
    }

    /// Closes the lock now. A transfer into a credit sink that began with the lock open may still finish.
    pub fn close(&self) {
        self.update(|state| state.open_until = None);
    }

    /// The mode, for the firmware to show.
    pub fn mode(&self) -> AccessMode {
        self.get().mode
    }

    /// Whether the lock is open now, whatever the mode: for a lamp.
    pub fn is_open(&self) -> bool {
        self.get()
            .open_until
            .is_some_and(|until| (self.clock)() < until)
    }

    /// Whether a request may leave a lasting change now.
    pub fn permits_lasting_change(&self) -> bool {
        self.mode() == AccessMode::Open || self.is_open()
    }

    /// Takes another mode, which the firmware then keeps over reboots.
    ///
    /// # Errors
    ///
    /// [LockClosed] while the lock is closed, in both modes: a program on the bus can neither unlock a node nor lock
    /// one. Nothing changed.
    pub fn set_mode(&self, mode: AccessMode) -> Result<(), LockClosed> {
        if !self.is_open() {
            return Err(LockClosed);
        }
        self.update(|state| state.mode = mode);
        Ok(())
    }

    fn after(&self, time: Millis<u32>) -> Instant {
        (self.clock)() + Duration::from_millis(u64::from(time.get()))
    }

    fn get(&self) -> State {
        critical_section::with(|cs| self.state.borrow(cs).get())
    }

    fn set(&self, state: State) {
        critical_section::with(|cs| self.state.borrow(cs).set(state));
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        critical_section::with(|cs| {
            let cell = self.state.borrow(cs);
            let mut state = cell.get();
            change(&mut state);
            cell.set(state);
        });
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use std::thread_local;

    thread_local! {
        static NOW: Cell<u64> = const { Cell::new(0) };
    }

    fn now() -> Instant {
        Instant::from_millis(NOW.get())
    }

    fn at(ms: u32) {
        NOW.set(u64::from(ms));
    }

    fn started(mode: AccessMode, cause: ResetCause) -> NodeLock {
        at(0);
        let lock = NodeLock::new(now);
        lock.start(mode, cause);
        lock
    }

    #[test]
    fn a_node_is_open_by_default() {
        let lock = started(AccessMode::default(), ResetCause::Software);
        assert!(!lock.is_open());
        assert!(lock.permits_lasting_change());
    }

    #[test]
    fn a_lock_that_was_never_started_is_closed() {
        at(0);
        assert!(!NodeLock::new(now).permits_lasting_change());
    }

    #[test]
    fn only_power_on_opens_it_at_the_start() {
        let window = START_WINDOW_DEFAULT.get();
        let lock = started(AccessMode::Locked, ResetCause::PowerOn);
        at(window - 1);
        assert!(lock.permits_lasting_change());
        at(window);
        assert!(!lock.permits_lasting_change());

        for cause in [
            ResetCause::BrownOut,
            ResetCause::Pin,
            ResetCause::Software,
            ResetCause::Watchdog,
            ResetCause::Fault,
            ResetCause::Unknown,
        ] {
            let lock = started(AccessMode::Locked, cause);
            assert!(!lock.permits_lasting_change(), "{cause:?}");
        }
    }

    #[test]
    fn the_button_opens_it_for_a_while() {
        let lock = started(AccessMode::Locked, ResetCause::Software);
        at(1_000);
        lock.open_for(BUTTON_WINDOW_DEFAULT);
        // a shorter time doesn't cut it
        lock.open_for(Millis::new(1));
        at(1_000 + BUTTON_WINDOW_DEFAULT.get() - 1);
        assert!(lock.permits_lasting_change());
        at(1_000 + BUTTON_WINDOW_DEFAULT.get());
        assert!(!lock.permits_lasting_change());

        lock.open_for(BUTTON_WINDOW_DEFAULT);
        lock.close();
        assert!(!lock.permits_lasting_change());
    }

    #[test]
    fn another_mode_needs_the_open_lock() {
        for (from, to) in [
            (AccessMode::Open, AccessMode::Locked),
            (AccessMode::Locked, AccessMode::Open),
        ] {
            let lock = started(from, ResetCause::Software);
            assert_eq!(lock.set_mode(to), Err(LockClosed));
            assert_eq!(lock.mode(), from);
            lock.open_for(BUTTON_WINDOW_DEFAULT);
            assert_eq!(lock.set_mode(to), Ok(()));
            assert_eq!(lock.mode(), to);
        }
    }

    #[test]
    fn a_device_without_a_start_window_stays_closed() {
        at(0);
        let lock = NodeLock::new(now).with_start_window(Millis::new(0));
        lock.start(AccessMode::Locked, ResetCause::PowerOn);
        assert!(!lock.permits_lasting_change());
    }
}
