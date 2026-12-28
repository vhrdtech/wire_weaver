//! What a device does with a trait level when the program in charge of it goes away, the device is about to restart,
//! or it starts (SRV-118): the contract between a driver, the generated server and the device's event loop.
//!
//! - A driver whose level has `steps = ".."` in its `#[lifecycle(..)]` implements [Lifecycle].
//! - The generated server of an API with a declaration implements [Levels]: which levels there are, what their steps
//!   and declared safe values are.
//! - `ww_device::lifecycle` keeps the holds and their times, and runs a level's action through [Levels].
//! - [Gate] is what the two share: which places are held or on their way to the safe state.
//!
//! An API without a declaration generates nothing of this.

use core::ops::Add;
use core::sync::atomic::{AtomicU32, Ordering};
use core::time::Duration;

use exact_units::{Fixed, prefix::One};
use exact_units::{Millis, units::Item};
use shrink_wrap::UNib32;
use shrink_wrap::prelude::ShrinkWrapError;

/// Places a device can have at most: [Gate] keeps a bit for each.
pub const PLACES_MAX: usize = 32;

/// Longest path of a property with a safe value, from the root.
pub const SAFE_PATH_LEN_MAX: usize = 8;

/// Monotonic time point in microseconds since an arbitrary epoch (e.g., boot), provided by the caller.
///
/// Kept independent of any runtime, so that the core can be driven by embassy, RTIC, a bare-metal
/// timer or a test with hand-advanced time alike.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Instant(u64);

impl Instant {
    /// `us` microseconds after the epoch.
    pub const fn from_micros(us: u64) -> Self {
        Instant(us)
    }

    /// `ms` milliseconds after the epoch.
    pub const fn from_millis(ms: u64) -> Self {
        Instant(ms * 1000)
    }

    /// Microseconds since the epoch.
    pub const fn as_micros(self) -> u64 {
        self.0
    }

    /// Time since `earlier`, zero when it is later than `self`.
    pub fn saturating_duration_since(self, earlier: Instant) -> Duration {
        let micros = self.0.saturating_sub(earlier.0);
        // most times are short, and the division for the others takes long on a small CPU
        if micros < 1_000_000 {
            Duration::new(0, micros as u32 * 1_000)
        } else {
            Duration::from_micros(micros)
        }
    }
}

/// The microseconds of `time`, wrapping after more than 500 000 years. As `Duration::as_micros`, but without a division,
/// which takes long on a small CPU.
pub const fn micros_of(time: Duration) -> u64 {
    // 274 877 907 / 2^38 is 1 / 1000, near enough for all numbers below 2^30
    let part = (time.subsec_nanos() as u64 * 274_877_907) >> 38;
    time.as_secs().wrapping_mul(1_000_000).wrapping_add(part)
}

impl Add<Duration> for Instant {
    type Output = Instant;

    fn add(self, rhs: Duration) -> Instant {
        Instant(self.0.saturating_add(micros_of(rhs)))
    }
}

/// What a driver does on its way to the safe values, for a level with `steps = ".."`.
///
/// Every method returns at once. None may block, write flash, call the host, take a hold or switch anything on. The
/// declared safe values are written after it in any case, so a driver whose output only has to go off needs none.
pub trait Lifecycle {
    /// The program that held the level is gone.
    fn on_host_lost(&mut self, now: Instant) -> Step;

    /// The program that held the level ended its hold.
    fn on_host_closed(&mut self, now: Instant) -> Step {
        self.on_host_lost(now)
    }

    /// The device is about to restart, to take an update or to lose its power.
    fn on_going_down(&mut self, _why: GoingDown, now: Instant) -> Step {
        self.on_host_lost(now)
    }

    /// The device started. Runs before the link comes up and takes no steps: a start is short.
    fn on_start(&mut self, _start: &Start) {}
}

/// What a method of [Lifecycle] answers.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[must_use = "a step that isn't done has to be called again"]
pub enum Step {
    /// The way to the safe values is over.
    Done,
    /// Call the same method again after this time, for a ramp.
    Again(Millis<u16>),
    /// It didn't work. The safe values are written now.
    Failed,
}

/// Why a device goes down.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GoingDown {
    /// A firmware update starts.
    Update,
    /// It restarts.
    Reboot,
    /// Its supply fails: milliseconds are left.
    PowerFailing,
}

/// How a device started.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Start {
    /// What reset it.
    pub cause: ResetCause,
    /// Whether a program held a level when it went down.
    pub was_held: bool,
}

/// What reset a device.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResetCause {
    /// Power came on.
    PowerOn,
    /// The supply fell too low.
    BrownOut,
    /// The reset pin.
    Pin,
    /// The firmware asked for it.
    Software,
    /// A watchdog.
    Watchdog,
    /// A panic or a fault.
    Fault,
    /// Not known.
    Unknown,
}

/// What brings a level to its safe state.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The holder ended its hold.
    Closed,
    /// The holder is gone.
    Lost,
    /// The device goes down.
    GoingDown(GoingDown),
    /// The device started.
    Start(Start),
}

/// One place that can be held or has safe values: a level of the API, or one element of an array of it.
///
/// A number below [PLACES_MAX], [Level::first] of its level and the element added.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Place(u8);

impl Place {
    /// The place with this number, `None` from [PLACES_MAX] on.
    pub const fn new(number: u8) -> Option<Self> {
        if (number as usize) < PLACES_MAX {
            Some(Place(number))
        } else {
            None
        }
    }

    /// Its number, an index into a table of all places.
    pub const fn number(self) -> usize {
        self.0 as usize
    }

    const fn bit(self) -> u32 {
        1 << self.0
    }
}

/// Names a level in what a device stores: CRC-32C of the names of the items on its path from the root, joined by `.`
/// (`bay.slot`), without the index of an array.
///
/// It stays the same when an API gains, loses or reorders levels, and changes when the level or one above it is renamed.
/// No two levels of an API have the same: the generated server doesn't compile then. How it is computed never changes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LevelKey(u32);

impl LevelKey {
    /// The key with this number, as the generated server or a store has it.
    pub const fn new(crc: u32) -> Self {
        LevelKey(crc)
    }

    /// Its number, to store.
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// A level with a declaration, as the generated server knows it. Levels are in API order, children before their
/// parent: the order their actions run in. A start runs the other way round.
#[derive(Copy, Clone, Debug)]
pub struct Level {
    /// Its name for a store: the place and the path are positions, which another version of the API gives another level.
    pub key: LevelKey,
    /// Path of the level from the root, `None` where the index of an array goes: once at most.
    pub path: &'static [Option<u32>],
    /// The place of the level, or of element 0 of an array.
    pub first: Place,
    /// Places it has: 1 outside an array. An element past them can't be held.
    pub elements: Fixed<Item, One, u8>,
    /// The terms of a hold, `None` when it can't be held.
    pub hold: Option<HoldRule>,
    /// How long its steps may take, `None` without steps.
    pub limit: Option<Millis<u32>>,
}

/// The levels of an API whose programs arm them through `ww_arming::Arming` (SRV-122): `ARMING` of the generated
/// server, which `ww_device::arming::Arms` works from.
#[derive(Copy, Clone, Debug)]
pub struct ArmTable {
    /// Every level with a declaration, as [Levels::levels].
    pub levels: &'static [Level],
    /// For each of them the item the trait is mounted at, `None` for a level that only has safe values.
    pub items: &'static [Option<u32>],
    /// The version of the `ww_arming` the API has.
    pub version: ww_version::Version<'static>,
}

/// The author's terms of a hold.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HoldRule {
    /// Actuating calls and writes are refused without a hold.
    pub required: bool,
    /// A person may choose that the level keeps its outputs without a host.
    pub keep_going: bool,
    /// The hold time of a program that asks for none.
    pub time: Millis<u32>,
    /// The longest one a program can ask for.
    pub time_max: Millis<u32>,
}

impl Level {
    /// The place at the absolute `path`, `None` when it isn't this level or has no place.
    pub fn place_at(&self, path: &[UNib32]) -> Option<Place> {
        self.place(self.element_at(path)?)
    }

    /// The element at the absolute `path`, 0 outside an array and `None` when it isn't this level. It may have no
    /// [place](Self::place).
    pub fn element_at(&self, path: &[UNib32]) -> Option<u32> {
        if path.len() != self.path.len() {
            return None;
        }
        let mut element = 0;
        for (at, index) in self.path.iter().zip(path) {
            match at {
                Some(id) if *id == index.0 => {}
                Some(_) => return None,
                None => element = index.0,
            }
        }
        Some(element)
    }

    /// The place of `element`, 0 outside an array. `None` when it has none.
    pub fn place(&self, element: u32) -> Option<Place> {
        if element >= u32::from(self.elements.get()) {
            return None;
        }
        Place::new(self.first.0.checked_add(u8::try_from(element).ok()?)?)
    }
}

/// A declared safe value, encoded as in a plain write.
#[derive(Copy, Clone, Debug)]
pub struct SafeValue<'b> {
    /// Path of the property from the root.
    pub path: &'b [UNib32],
    /// The value.
    pub value: &'b [u8],
}

/// Why a value a holder sent can't be kept.
#[derive(Clone, Debug)]
pub enum CheckError {
    /// No writable property at this path.
    NotWritable,
    /// The write has an effect the device must not cause by itself: `reset`, `unprotect` or `permanent`.
    NotByItself,
    /// The bytes aren't a value of the property.
    Malformed(ShrinkWrapError),
}

/// The levels of a server with their steps and safe values, implemented by the generated server of an API with
/// `#[lifecycle(..)]` or `#[safe(..)]`. A backend hands it out with `levels()`.
///
/// Writing is not here: a safe value is written as any request, so it takes the property's own handler and checks.
pub trait Levels {
    /// Every level with a declaration, in the order their actions run.
    fn levels(&self) -> &'static [Level];

    /// Drops what waits at the level `place` and at the levels without a declaration under it, staged values and open
    /// sinks, so that nothing of it is applied after the safe state. Called first for each place of an action.
    fn forget(&mut self, place: Place);

    /// Runs one step of `place`: a method of its [Lifecycle], [Step::Done] for a level without steps.
    fn step(&mut self, place: Place, event: Event, now: Instant) -> Step;

    /// The `index`th value written at `place` when `event` comes, in API order, `None` past the last. `path` and
    /// `value` are what it is put into.
    ///
    /// # Errors
    ///
    /// When it doesn't fit `path` ([SAFE_PATH_LEN_MAX]) or `value`.
    fn safe_value<'b>(
        &mut self,
        place: Place,
        event: Event,
        index: usize,
        path: &'b mut [UNib32],
        value: &'b mut [u8],
    ) -> Result<Option<SafeValue<'b>>, ShrinkWrapError>;

    /// Whether a write of `value` to the property at the absolute `path` would reach its handler.
    ///
    /// # Errors
    ///
    /// When it would not, and why.
    fn check(&self, path: &[UNib32], value: &[u8]) -> Result<(), CheckError>;
}

/// Which places are held and which are on their way to the safe state. A `static` of the firmware holds it, inside
/// `ww_device::lifecycle::Holds`: the holds write it, the generated server reads it before it runs a handler.
///
/// All servers of one hold table run at one priority on one core: the mark of the holds' own write is one for the
/// device, so a server that interrupts that write would pass as the holds too.
#[derive(Debug)]
pub struct Gate {
    held: AtomicU32,
    acting: AtomicU32,
    /// The request being served is one of the holds' own writes.
    own: AtomicU32,
}

/// Why [Gate::check] refuses a request.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Closed {
    /// The place needs a hold and has none.
    NeedsHold,
    /// It is on its way to its safe state.
    Acting,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    /// Nothing held.
    pub const fn new() -> Self {
        Gate {
            held: AtomicU32::new(0),
            acting: AtomicU32::new(0),
            own: AtomicU32::new(0),
        }
    }

    /// Whether a request that changes something at `place` may run: `required` is [HoldRule::required] of its level.
    ///
    /// # Errors
    ///
    /// When it may not, and why.
    pub fn check(&self, place: Place, required: bool) -> Result<(), Closed> {
        if self.is_own() {
            return Ok(());
        }
        if self.acting.load(Ordering::Relaxed) & place.bit() != 0 {
            return Err(Closed::Acting);
        }
        if required && !self.is_held(place) {
            return Err(Closed::NeedsHold);
        }
        Ok(())
    }

    /// Whether a program holds `place`.
    pub fn is_held(&self, place: Place) -> bool {
        self.held.load(Ordering::Relaxed) & place.bit() != 0
    }

    /// Whether any place is held: a call with the `reset` effect is refused to others then.
    pub fn any_held(&self) -> bool {
        self.held.load(Ordering::Relaxed) != 0
    }

    /// Says whether `place` is held. Only the holds call it, one at a time.
    pub fn set_held(&self, place: Place, held: bool) {
        Self::set(&self.held, place, held);
    }

    /// Says whether `place` is on its way to its safe state. Only the holds call it, one at a time.
    pub fn set_acting(&self, place: Place, acting: bool) {
        Self::set(&self.acting, place, acting);
    }

    /// Says which places are held and which are on their way to their safe state, a bit for each by its
    /// [number](Place::number). Only the holds call it, one at a time.
    pub fn set_places(&self, held: u32, acting: u32) {
        self.held.store(held, Ordering::Relaxed);
        self.acting.store(acting, Ordering::Relaxed);
    }

    /// Whether the request being served is one of the holds' own writes.
    pub fn is_own(&self) -> bool {
        self.own.load(Ordering::Relaxed) != 0
    }

    /// Says whether what is served next is a write of the holds themselves.
    pub fn set_own(&self, own: bool) {
        self.own.store(u32::from(own), Ordering::Relaxed);
    }

    // a load and a store: Cortex-M0 has no read-modify-write
    fn set(bits: &AtomicU32, place: Place, on: bool) {
        let old = bits.load(Ordering::Relaxed);
        let new = if on {
            old | place.bit()
        } else {
            old & !place.bit()
        };
        bits.store(new, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: Level = Level {
        key: LevelKey::new(7),
        path: &[Some(3), None],
        first: Place(4),
        elements: Fixed::new(2),
        hold: None,
        limit: None,
    };

    #[test]
    fn times_are_converted_as_with_a_division() {
        let secs = [0, 1, 59, 1_000_000, u64::MAX / 1_000_000, u64::MAX];
        let nanos = [
            0,
            1,
            999,
            1_000,
            1_001,
            499_999_999,
            999_998_999,
            999_999_000,
            999_999_999,
        ];
        for secs in secs {
            for nanos in nanos {
                let time = Duration::new(secs, nanos);
                assert_eq!(micros_of(time), time.as_micros() as u64, "{time:?}");
            }
        }
        for nanos in (0..1_000_000_000).step_by(999_983) {
            assert_eq!(micros_of(Duration::new(0, nanos)), u64::from(nanos / 1_000));
        }
        for micros in [0, 1, 999_999, 1_000_000, 1_000_001, u64::MAX] {
            let since = Instant::from_micros(micros).saturating_duration_since(Instant(0));
            assert_eq!(since, Duration::from_micros(micros));
        }
    }

    #[test]
    fn an_element_has_a_place_of_its_own() {
        let at = |path: [u32; 2]| CHANNEL.place_at(&path.map(UNib32));
        assert_eq!(at([3, 0]), Some(Place(4)));
        assert_eq!(at([3, 1]), Some(Place(5)));
        assert_eq!(at([3, 2]), None);
        assert_eq!(at([2, 0]), None);
        assert_eq!(CHANNEL.place_at(&[UNib32(3)]), None);
        assert_eq!(Place::new(PLACES_MAX as u8), None);
    }

    #[test]
    fn a_gate_closes_without_a_hold_and_while_acting() {
        let gate = Gate::new();
        let (a, b) = (Place(0), Place(31));
        assert_eq!(gate.check(a, false), Ok(()));
        assert_eq!(gate.check(a, true), Err(Closed::NeedsHold));
        gate.set_held(a, true);
        assert_eq!(gate.check(a, true), Ok(()));
        assert_eq!(gate.check(b, true), Err(Closed::NeedsHold));
        gate.set_held(a, false);
        gate.set_acting(a, true);
        assert_eq!(gate.check(a, false), Err(Closed::Acting));
        gate.set_own(true);
        assert!(gate.is_own());
        assert_eq!(gate.check(a, true), Ok(()));
        gate.set_own(false);
        assert!(!gate.is_own());
        gate.set_acting(a, false);
        assert_eq!(gate.check(a, false), Ok(()));
    }
}
