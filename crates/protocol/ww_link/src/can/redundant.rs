//! Redundant CAN (TR-49): a node sends every frame on several buses, and a receiver takes the first copy. No IO and no
//! clock of its own: the caller gives the time.
//!
//! The sender stamps a frame's identifier once and queues the same frame on every bus, so the transfer count, per
//! source and priority, tells a copy from a second equal message. No byte is added to a frame.
//!
//! - [CopyMatcher] sits before a [CanReceiver](super::CanReceiver): it passes the first copy on and drops the others,
//!   see [Arrival].
//! - [CopySender] says on which buses a frame goes and when frames that wait are taken back.
//! - [CopyWindow] is the time both go by.
//!
//! The number of buses is a parameter, `BUSES`, and a bus is its index, `0..BUSES`. All of them run at the same bit rate
//! with the same frame type.
//!
//! # Times
//!
//! A count comes back after 64 frames. The window is the time the shortest 31 frames take. The sender takes a copy back
//! once another bus sent it a window ago. The receiver knows a frame for two windows: longer than a copy can still
//! come, and shorter than the 64 frames a new frame with the same count takes.
//!
//! A sender that starts again counts from 0 again. Its first frame of a priority is lost when the last one before had the
//! same count and came less than two windows before: 4.2 ms at 1 Mbit/s, 33 ms at 125 kbit/s. With a [Majority] an earlier
//! one within that time is enough.
//!
//! # Copies that a schedule holds back
//!
//! A time-triggered schedule holds ordinary frames back during its blocks, on each bus by itself. The copy on the second
//! bus can then come a window and a block after the first one. A node with the schedule gives times without the blocks. Any
//! other receiver learns the blocks from the bus: two frames of priority 6 within a window are slots, and no node with the
//! schedule sends an ordinary frame around them. The time between the ordinary frames before and after them is at least the
//! block.
//!
//! For twice that time more than two windows, an ordinary frame with the count and the content of an earlier one is a copy
//! when its bus did not bring the earlier one yet. On a bus that did, it is new after two windows, as always. So a new
//! frame is lost by this only when no bus brings it that brought the earlier one.
//!
//! A longer window for every frame would be wrong: 64 frames can take little more than two windows, and a receiver with
//! filters doesn't see those to other nodes. The next one may be a new frame with the same count and content.
//!
//! # Order
//!
//! A receiver holds no frame back for a time, so no bus may overtake frames that only the others have. The sender sees
//! to that: a bus that missed frames joins in again once the others have sent all of them.
//!
//! A receiver that alone misses a frame on the bus that is ahead gets the frame after it first. The missed one then
//! comes too late on another bus: it is dropped and counted ([CanBusHealth::late]), so the order holds.
//!
//! A receive queue may hand out stops and the frames of slots before the others. Each of these kinds is in order for
//! itself, so what is late and what is forgotten is judged by the frames of the same kind ([CopyFrame::rank]).
//!
//! # A reader that is behind
//!
//! The queues of the buses may hold frames of very different times, after a bus was away or while the reader is too slow.
//! Read the older frame first when two are further apart than a copy can be ([CopyMatcher::is_ahead]), and nothing is
//! lost by it. A frame more than two windows older than those that were read before it is late: its copy may have been
//! passed on and forgotten. This needs the controllers' timestamps.
//!
//! # Voting
//!
//! When a frame is passed on is a type, see [PassRule]: with the [FirstCopy], or with a [Majority] of three buses, against
//! a controller that sends or stores wrong bytes with a right CRC.

use core::num::NonZeroU32;
use core::time::Duration;

use super::CanId;
use wire_weaver::lifecycle::Instant;

/// Bits of the shortest classic frame with a 29-bit identifier: no data, no stuff bits, with the intermission.
const CLASSIC_BITS_MIN: u32 = 67;
/// Bits of the shortest CAN FD frame at the nominal bit rate: up to BRS, and from the CRC delimiter on.
const FD_NOMINAL_BITS_MIN: u32 = 49;
/// Bits of the shortest CAN FD frame at the data bit rate: ESI to the CRC, without data.
const FD_DATA_BITS_MIN: u32 = 32;
/// Frames a copy may be behind: half of what the 6-bit count tells apart.
const FRAMES_BEHIND_MAX: u64 = 31;
const COUNTS: u8 = 64;
/// Windows that a block of a schedule is taken to last at most: 16 ms at 1 Mbit/s, 28 ms at 500 kbit/s and 2 Mbit/s.
const HELD_WINDOWS_MAX: u32 = 8;
/// Blocks that a copy may wait for. It is taken back after a window of the time between them.
const HELD_BLOCKS_MAX: u32 = 2;

/// How long a copy may be behind the first one, see the [module docs](self#times). It holds the one bit rate of all
/// buses, and all nodes use the same.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CopyWindow {
    micros: u32,
}

impl CopyWindow {
    /// The window of classic buses, 2.077 ms at 1 Mbit/s. `bit_rate` is in bits per second.
    pub const fn classic(bit_rate: NonZeroU32) -> Self {
        Self::of_frames(CLASSIC_BITS_MIN, bit_rate, 0, bit_rate)
    }

    /// The window of CAN FD buses. The rates are in bits per second; without a bit rate switch both are the same.
    pub const fn fd(nominal: NonZeroU32, data: NonZeroU32) -> Self {
        Self::of_frames(FD_NOMINAL_BITS_MIN, nominal, FD_DATA_BITS_MIN, data)
    }

    const fn of_frames(bits: u32, rate: NonZeroU32, more: u32, more_rate: NonZeroU32) -> Self {
        let nanos = bits as u64 * 1_000_000_000 / rate.get() as u64
            + more as u64 * 1_000_000_000 / more_rate.get() as u64;
        let micros = nanos * FRAMES_BEHIND_MAX / 1000;
        assert!(micros > 0, "a bit rate no CAN controller has");
        // 64 windows are compared in 32 bits
        assert!(micros < 1 << 25, "a bit rate no CAN controller has");
        CopyWindow {
            micros: micros as u32,
        }
    }

    /// How long a sender leaves a copy in the queue after another bus sent the frame.
    pub const fn sender(self) -> Duration {
        Duration::from_micros(self.micros as u64)
    }

    /// How long a receiver knows a frame: a copy exactly this late is still one. Longer when
    /// [a schedule holds it back](self#copies-that-a-schedule-holds-back).
    pub const fn receiver(self) -> Duration {
        Duration::from_micros(self.micros as u64 * 2)
    }

    /// How often to [look](CopySender::look) while frames wait, in microseconds.
    const fn step(self) -> u64 {
        self.micros as u64 / 4
    }
}

/// What a frame from one of the buses is, see [CopyMatcher].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Arrival {
    /// Pass it on: the first copy, or the one that makes a [Majority].
    First {
        /// It does not follow the last frame of its sender and priority. Frames before it went to other nodes, or this
        /// bus missed them. Read what the other buses already received before passing it on.
        gap: bool,
    },
    /// The copy of a frame another bus brought: drop it.
    Copy,
    /// The bus brought it twice (CAN's double reception): drop it.
    Repeat,
    /// The first copy of a frame, after a later frame of its sender was passed on: drop it, the frame is lost. By its
    /// count, or because it came more than a window before that one and waited in a queue. So is one that waited so long
    /// that its copy may be forgotten.
    Late,
    /// Too few copies agree so far: drop it, a later one may be passed on. Only with a [Majority].
    Waits,
}

/// When a frame is passed on, fixed at build time: [FirstCopy] or [Majority]. The rules are types without values.
pub trait PassRule: rule::Rule {}

/// Passes on the first copy at once. A copy that differs is only counted.
pub enum FirstCopy {}

/// Passes a frame on once more than half of all buses brought equal copies: two of three. Needs three buses.
///
/// It takes until the second bus brought the frame, normally about a frame time. The frame is lost when no two copies
/// are equal, when only one bus brings it, as of a node that is on one bus only, or when the copy that decides comes
/// after a later frame of its sender was passed on. Frames of other protocols have no count: each copy is passed on.
///
/// With two of three buses left, both have to agree. `ALONE` says what happens with one left: [GoOn] or [Stop].
pub struct Majority<ALONE>(
    core::convert::Infallible,
    core::marker::PhantomData<fn() -> ALONE>,
);

/// The last bus that works is believed. The frames of about two windows are lost before the others count as gone.
pub enum GoOn {}

/// With one bus left no frame is passed on.
pub enum Stop {}

impl PassRule for FirstCopy {}
impl PassRule for Majority<GoOn> {}
impl PassRule for Majority<Stop> {}

mod rule {
    use super::{FirstCopy, GoOn, Majority, Stop};

    pub trait Rule {
        /// Whether a frame waits for copies that agree.
        const VOTES: bool;
        /// Whether the only bus left is believed.
        const GOES_ON: bool = false;
        type Check: Check;
        type Passed: Passed;
    }

    /// What is kept of a copy's bytes.
    pub trait Check: Copy + PartialEq {
        const NONE: Self;
        fn of(sum: u32) -> Self;
    }

    /// Whether a frame was passed on, and which one later: a number that grows, wrapping.
    pub trait Passed: Copy {
        const NOT: Self;
        fn at(number: u16) -> Self;
        fn number(self) -> Option<u16>;
    }

    impl Rule for FirstCopy {
        const VOTES: bool = false;
        type Check = u8;
        type Passed = ();
    }

    impl Rule for Majority<GoOn> {
        const VOTES: bool = true;
        const GOES_ON: bool = true;
        type Check = u32;
        type Passed = Option<u16>;
    }

    impl Rule for Majority<Stop> {
        const VOTES: bool = true;
        type Check = u32;
        type Passed = Option<u16>;
    }

    /// Enough to see that a bus is faulty.
    impl Check for u8 {
        const NONE: Self = 0;

        fn of(sum: u32) -> Self {
            (sum >> 24) as u8
        }
    }

    /// Wrong bytes must not pass for equal ones by chance.
    impl Check for u32 {
        const NONE: Self = 0;

        fn of(sum: u32) -> Self {
            sum
        }
    }

    /// Every frame that is known was passed on.
    impl Passed for () {
        const NOT: Self = ();

        fn at(_number: u16) {}

        fn number(self) -> Option<u16> {
            Some(0)
        }
    }

    impl Passed for Option<u16> {
        const NOT: Self = None;

        fn at(number: u16) -> Self {
            Some(number)
        }

        fn number(self) -> Option<u16> {
            self
        }
    }
}
use rule::{Check, Passed as _};

/// A frame that came this long before the newest one is late in any case, in microseconds. Ages are compared in 32 bits.
const OLD_US: u64 = 1 << 30;

/// What is known of one bus from its frames, see [CopyMatcher::health].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanBusHealth {
    /// It brings frames. False before its first one, and since a copy was missing until its next frame.
    pub works: bool,
    /// Its last frame. When it does not work it is silent since then.
    pub last_frame: Option<Instant>,
    /// Frames another bus brought and it did not, of nodes heard on both. Wraps, as the others do.
    pub missing: u32,
    /// Copies with other bytes than most of the others. With no majority, as with two copies, it counts for each bus
    /// that brought one. Every frame has a CRC, so two nodes share a node id or a controller is faulty.
    pub differing: u32,
    /// Frames it brought too late, after a later one of the same sender: they are lost.
    pub late: u32,
}

/// When a frame came. By the controller's timestamp it is [exact](Self::exact). A frame that waited in a queue while
/// nobody read it came at any time in between.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CameAt {
    /// Not before this.
    pub earliest: Instant,
    /// Not after this.
    pub latest: Instant,
}

impl CameAt {
    /// The time is known.
    pub const fn exact(at: Instant) -> Self {
        CameAt {
            earliest: at,
            latest: at,
        }
    }
}

/// How many [ranks](CopyFrame::rank) there are.
pub const RANKS: usize = 3;

/// A received frame, for [CopyMatcher].
#[derive(Copy, Clone, Debug)]
pub struct CopyFrame<'a> {
    /// The index of the bus it came from.
    pub bus: usize,
    /// 11 or 29 bits.
    pub id: u32,
    /// A 29-bit identifier.
    pub extended: bool,
    pub data: &'a [u8],
}

impl CopyFrame<'_> {
    /// Source, priority and count in 16 bits, None for a frame of another protocol.
    fn key(&self) -> Option<Key> {
        if !self.extended {
            return None;
        }
        CanId::from_raw(self.id)?;
        // bits 12-0: source and count, bits 28-26: priority
        Some(Key(
            (self.id & 0x1FFF) as u16 | ((self.id >> 26) << 13) as u16
        ))
    }

    /// Which frames a receive queue hands out before others: 0 for a stop, 1 for priority 6 (slots and the time sync), 2 for
    /// all others. Below [RANKS].
    pub const fn rank(&self) -> usize {
        if !self.extended {
            return RANKS - 1;
        }
        rank((self.id >> 26 & 0b111) as u16)
    }

    /// A checksum of the bytes and of the identifier's other fields.
    fn check(&self) -> u32 {
        let mut sum = self.id;
        for byte in self.data {
            sum = (sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
        }
        (sum ^ self.data.len() as u32).wrapping_mul(0x0100_0193)
    }

    /// Whether this frame goes before `other`, a frame of the same sender and priority. False for other frames.
    pub fn precedes(&self, other: &CopyFrame<'_>) -> bool {
        match (self.key(), other.key()) {
            (Some(this), Some(other)) => {
                let behind = this.behind(other);
                this.stream() == other.stream() && behind > 0 && behind < COUNTS / 2
            }
            _ => false,
        }
    }
}

/// The rank of the priority bits of an identifier.
const fn rank(priority: u16) -> usize {
    match priority {
        0 => 0,
        1 => 1,
        _ => RANKS - 1,
    }
}

/// Bits 15-13 the priority, 12-6 the source, 5-0 the count.
#[derive(Copy, Clone, Default, PartialEq, Eq)]
struct Key(u16);

impl Key {
    /// Source and priority: frames of one stream have counts one after the other.
    fn stream(self) -> u16 {
        self.0 >> 6
    }

    /// See [CopyFrame::rank].
    fn rank(self) -> usize {
        rank(self.0 >> 13)
    }

    fn source(self) -> usize {
        usize::from(self.0 >> 6 & 0x7F)
    }

    /// Frames of the stream from this one to `later`, 0..=63.
    fn behind(self, later: Key) -> u8 {
        (later.0.wrapping_sub(self.0) & 0x3F) as u8
    }
}

/// The copies of one frame that came so far.
struct Votes<const BUSES: usize, V: PassRule> {
    /// A bit per bus that brought one.
    buses: u8,
    /// The checksum of each.
    checks: [V::Check; BUSES],
    passed: V::Passed,
}

impl<const BUSES: usize, V: PassRule> Copy for Votes<BUSES, V> {}

impl<const BUSES: usize, V: PassRule> Clone for Votes<BUSES, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<const BUSES: usize, V: PassRule> Votes<BUSES, V> {
    const NONE: Self = Votes {
        buses: 0,
        checks: [V::Check::NONE; BUSES],
        passed: V::Passed::NOT,
    };

    /// A bit per bus.
    const ALL: u8 = (1u16 << BUSES).wrapping_sub(1) as u8;

    #[inline(always)]
    fn add(&mut self, bus: usize, check: V::Check) {
        self.buses |= 1 << bus;
        self.checks[bus] = check;
    }

    #[inline(always)]
    fn has(&self, bus: usize) -> bool {
        self.buses & 1 << bus != 0
    }

    /// Whether the frame is passed on now, with the copy that `bus` just brought. The one place that decides it. `gone`
    /// has a bit per bus that brings nothing any more.
    #[inline(always)]
    fn passes(&self, bus: usize, gone: u8) -> bool {
        let is_first = self.buses.is_power_of_two();
        if !V::VOTES {
            return is_first;
        }
        let is_alone = V::GOES_ON && is_first && gone | self.buses == Self::ALL;
        self.passed.number().is_none() && (is_alone || self.agreeing(bus) * 2 > BUSES)
    }

    /// Every bus brought it.
    fn is_complete(&self) -> bool {
        self.buses == Self::ALL
    }

    /// No copy differs from another. Cheaper than to ask for each, and nearly always so.
    fn agree(&self) -> bool {
        let first = self.checks[0];
        self.buses & self.buses.wrapping_sub(1) == 0
            || self.is_complete() && self.checks.iter().all(|check| *check == first)
    }

    /// How many copies are equal to that of `bus`, with itself.
    fn agreeing(&self, bus: usize) -> usize {
        let same = |other: &usize| self.has(*other) && self.checks[*other] == self.checks[bus];
        (0..BUSES).filter(same).count()
    }

    /// Whether the copy of `bus` differs from a majority, or there is none.
    fn is_odd(&self, bus: usize) -> bool {
        self.has(bus) && self.agreeing(bus) * 2 <= self.buses.count_ones() as usize
    }
}

/// What a scan of the frames passed on says about a new one.
#[derive(Copy, Clone)]
enum Found {
    First { gap: bool },
    Copy(usize),
    Repeat,
    Late,
}

/// What [CopyMatcher::find_copy] found out about a frame. Good until the matcher takes a frame.
#[derive(Copy, Clone)]
pub struct FoundCopy {
    /// None for a frame of another protocol.
    key: Option<Key>,
    found: Found,
}

impl FoundCopy {
    /// What the frame is.
    pub fn arrival(&self) -> Arrival {
        match self.found {
            Found::First { gap } => Arrival::First { gap },
            Found::Copy(_) => Arrival::Copy,
            Found::Repeat => Arrival::Repeat,
            Found::Late => Arrival::Late,
        }
    }
}

/// The last copy that a bus brought after more than two windows.
#[derive(Copy, Clone)]
struct HeldCopy {
    key: Key,
    /// The low 32 bits of its time, in microseconds.
    at: u32,
}

/// What the frames of one bus tell of the blocks of a schedule. Times are the low 32 bits, in microseconds.
#[derive(Copy, Clone)]
struct Quiet {
    /// The last ordinary frame, or the first frame at all.
    since: u32,
    /// The last frame of priority 6.
    slot: Option<u32>,
    /// Two frames of priority 6 came within a window since then. The time sync alone comes far more rarely.
    has_block: bool,
}

impl Quiet {
    const fn new(at: u32) -> Self {
        Quiet {
            since: at,
            slot: None,
            has_block: false,
        }
    }

    /// How long no ordinary frame came until `at`, when a block was in that time.
    fn block_until(&self, at: u32) -> Option<u32> {
        let slot = self.slot.filter(|_| self.has_block)?;
        (at.wrapping_sub(slot) as i32 >= 0).then(|| at.wrapping_sub(self.since))
    }

    /// A frame of priority 6 came. `block_max` is the longest time that counts.
    fn slot_came(&mut self, at: u32, window: u32, block_max: u32) {
        self.has_block |= self
            .slot
            .is_some_and(|slot| at.wrapping_sub(slot) <= window);
        self.slot = Some(at);
        // so that a long silence passes no 32 bits
        if at.wrapping_sub(self.since) > block_max {
            self.since = at.wrapping_sub(block_max);
        }
    }

    /// An ordinary frame came. A slot that was read before it may be a later one: the queue hands it out first.
    fn ordinary_came(&mut self, at: u32) {
        self.since = at;
        if self
            .slot
            .is_some_and(|slot| at.wrapping_sub(slot) as i32 >= 0)
        {
            self.slot = None;
            self.has_block = false;
        }
    }
}

/// The receiving side of redundant buses: finds the copies among the frames of all.
///
/// It keeps the last `FRAMES` frames it passed on, 7 bytes and one per bus each. 32 cover one sender window of the
/// shortest frames, and more than two of 8-byte ones. With fewer than the bus carries in two windows, a very late copy
/// may pass as a new frame. On a bus with a schedule, the slots of a block need room too. Frames of other
/// protocols (Cyphal, 11-bit identifiers) are passed on from every bus.
///
/// Give it the frames of a bus in the order the bus brought them, and those of all buses in turn.
///
/// The time of a frame is its arrival, by the controller's timestamp. Without one, a reader that was stalled knows only
/// a range ([CameAt]), and a frame is a copy when it can be one. The order within each bus then still tells a copy from
/// a new frame with the same count, as long as each queue holds no more than 31 frames.
///
/// `V` says when a frame is passed on, see [PassRule].
pub struct CopyMatcher<const BUSES: usize, const FRAMES: usize, V: PassRule = FirstCopy> {
    window: CopyWindow,
    /// Rings: `len` frames before `next`, the oldest first. The low 32 bits of the latest time each came, in
    /// microseconds.
    times: [u32; FRAMES],
    keys: [Key; FRAMES],
    votes: [Votes<BUSES, V>; FRAMES],
    next: usize,
    len: usize,
    /// When a frame last came.
    newest: Instant,
    /// By [rank](CopyFrame::rank): the frames before this were read, on every bus.
    read_to: [Instant; RANKS],
    /// The time of each frame so far was known.
    is_exact: bool,
    /// By bus: a bit per source address heard there.
    heard: [[u32; 4]; BUSES],
    health: [CanBusHealth; BUSES],
    /// A bit per bus whose health changed since [Self::update_health].
    changed: u8,
    /// A bit per bus that did not bring a frame and nothing since. Only with [GoOn].
    gone: u8,
    /// Frames passed on, wrapping. Only with a [Majority].
    passed: u16,
    /// How long the blocks of a schedule hold ordinary frames, in microseconds: the longest of the last ones. 0 without a
    /// schedule, with the times of a node that leaves the blocks out, and with a [Majority].
    held: u32,
    /// By bus, None before its first frame.
    quiet: [Option<Quiet>; BUSES],
    held_copies: [Option<HeldCopy>; BUSES],
}

impl<const BUSES: usize, const FRAMES: usize> CopyMatcher<BUSES, FRAMES> {
    /// One that has seen no frame, and passes on the first copy.
    pub const fn new(window: CopyWindow) -> Self {
        Self::with_rule(window)
    }
}

impl<const BUSES: usize, const FRAMES: usize, V: PassRule> CopyMatcher<BUSES, FRAMES, V> {
    /// One that has seen no frame, and goes by the rule `V`.
    pub const fn with_rule(window: CopyWindow) -> Self {
        const {
            assert!(!V::VOTES || BUSES >= 3, "a majority needs three buses");
            assert!(FRAMES > 0, "it keeps at least one frame");
            assert!(BUSES > 0 && BUSES <= 8, "1 to 8 buses");
        };
        const NO_HEALTH: CanBusHealth = CanBusHealth {
            works: false,
            last_frame: None,
            missing: 0,
            differing: 0,
            late: 0,
        };
        CopyMatcher {
            window,
            times: [0; FRAMES],
            keys: [Key(0); FRAMES],
            votes: [Votes::NONE; FRAMES],
            next: 0,
            len: 0,
            newest: Instant::from_micros(0),
            read_to: [Instant::from_micros(0); RANKS],
            is_exact: true,
            heard: [[0; 4]; BUSES],
            health: [NO_HEALTH; BUSES],
            changed: 0,
            gone: 0,
            passed: 0,
            held: 0,
            quiet: [None; BUSES],
            held_copies: [None; BUSES],
        }
    }

    /// What is known of each bus.
    pub fn health(&self) -> [CanBusHealth; BUSES] {
        self.health
    }

    /// Copies the health of the buses where it changed since the last call to `health`.
    pub fn update_health(&mut self, health: &mut [CanBusHealth; BUSES]) {
        for (bus, health) in health.iter_mut().enumerate() {
            if self.changed & 1 << bus != 0 {
                *health = self.health[bus];
            }
        }
        self.changed = 0;
    }

    /// What `frame` is, without taking it. With a [Majority] it is a [First](Arrival::First) until the frame was passed
    /// on, and [Self::take] says whether it is now.
    pub fn look(&self, frame: &CopyFrame<'_>, at: CameAt) -> Arrival {
        self.find_copy(frame, at).arrival()
    }

    /// [Self::look], for [Self::take_found], which then doesn't search again.
    pub fn find_copy(&self, frame: &CopyFrame<'_>, at: CameAt) -> FoundCopy {
        let key = frame.key();
        let found = match key {
            None => Found::First { gap: false },
            Some(key) => self.find(key, frame, at),
        };
        FoundCopy { key, found }
    }

    /// Takes in `frame` and says what it is.
    pub fn take(&mut self, frame: &CopyFrame<'_>, at: CameAt) -> Arrival {
        let found = self.find_copy(frame, at);
        self.take_found(frame, at, found)
    }

    /// Whether a frame that came `at` is so far ahead of one that came at `other` on another bus that neither can be a copy
    /// of the other. Then read the other one first. Never true when the time of `at` isn't known.
    pub fn is_ahead(&self, at: CameAt, other: Instant) -> bool {
        self.is_overdue(other, at.earliest)
    }

    /// Every frame of all buses was read: what came before the last one isn't expected any more, whatever its
    /// [rank](CopyFrame::rank) is. Without this call, frames without a later one of their rank are forgotten only when
    /// `FRAMES` others came.
    pub fn all_read(&mut self) {
        let last = self.read_before(0);
        self.read_to = [last; RANKS];
    }

    /// [Self::take] with what [Self::find_copy] just said about the same frame and time.
    pub fn take_found(&mut self, frame: &CopyFrame<'_>, at: CameAt, found: FoundCopy) -> Arrival {
        self.take_beside(frame, at, found, at.earliest)
    }

    /// [Self::take_found] while frames of other buses wait to be taken, of which the oldest came at `oldest`: what they may
    /// be copies of is kept.
    pub fn take_beside(
        &mut self,
        frame: &CopyFrame<'_>,
        at: CameAt,
        found: FoundCopy,
        oldest: Instant,
    ) -> Arrival {
        let copy_of = if let Found::Copy(index) = found.found {
            Some(index)
        } else {
            None
        };
        if !V::VOTES && found.key.is_some() {
            self.learn_block(frame, at.latest);
        }
        if let (Some(index), Some(key)) = (copy_of, found.key)
            && !self.knows(index, at.earliest)
        {
            let at = at.latest.as_micros() as u32;
            self.held_copies[frame.bus] = Some(HeldCopy { key, at });
        }
        self.forget(frame.rank(), at.earliest.min(oldest), copy_of);
        self.is_exact &= at.earliest == at.latest;
        self.newest = self.newest.max(at.latest);
        self.changed |= 1 << frame.bus;
        let health = &mut self.health[frame.bus];
        health.works = true;
        health.last_frame = Some(at.latest);
        let Some(key) = found.key else {
            return Arrival::First { gap: false };
        };
        self.heard[frame.bus][key.source() / 32] |= 1 << (key.source() % 32);
        if V::GOES_ON {
            self.gone &= !(1 << frame.bus);
        }
        let waiting = if V::VOTES {
            self.find_waiting(key, at)
        } else {
            None
        };
        let (index, gap) = match found.found {
            Found::First { gap } => match waiting {
                Some(index) => (index, gap),
                None => (self.push(key, at.latest), gap),
            },
            Found::Copy(index) => (index, false),
            Found::Repeat => return Arrival::Repeat,
            Found::Late => {
                if let Some(index) = waiting {
                    self.votes[index].add(frame.bus, Check::of(frame.check()));
                    let votes = self.votes[index];
                    if votes.is_complete() {
                        self.count_differing(&votes);
                    }
                }
                let late = &mut self.health[frame.bus].late;
                *late = late.wrapping_add(1);
                return Arrival::Late;
            }
        };
        let votes = &mut self.votes[index];
        votes.add(frame.bus, Check::of(frame.check()));
        let votes = *votes;
        if votes.is_complete() {
            self.count_differing(&votes);
        }
        if votes.passes(frame.bus, self.gone) {
            if V::VOTES {
                self.passed = self.passed.wrapping_add(1);
                self.votes[index].passed = V::Passed::at(self.passed);
            }
            Arrival::First { gap }
        } else if V::VOTES && votes.passed.number().is_none() {
            Arrival::Waits
        } else {
            Arrival::Copy
        }
    }

    fn count_differing(&mut self, votes: &Votes<BUSES, V>) {
        if votes.agree() {
            return;
        }
        for (bus, health) in self.health.iter_mut().enumerate() {
            if votes.is_odd(bus) {
                health.differing = health.differing.wrapping_add(1);
                self.changed |= 1 << bus;
            }
        }
    }

    /// Forgets all frames and goes by `window` from now on. What is known of the buses stays. For a change of the bit
    /// rate: the caller drops the frames that came before it. True when it knew any.
    pub fn restart(&mut self, window: CopyWindow) -> bool {
        self.window = window;
        self.held = 0;
        self.quiet = [None; BUSES];
        self.held_copies = [None; BUSES];
        core::mem::take(&mut self.len) != 0
    }

    /// The longest time between two ordinary frames that counts as a block.
    fn block_max(&self) -> u32 {
        self.window.micros * HELD_WINDOWS_MAX
    }

    /// Takes in what a frame tells of the blocks of a schedule.
    fn learn_block(&mut self, frame: &CopyFrame<'_>, at: Instant) {
        const ORDINARY: usize = RANKS - 1;
        let at = at.as_micros() as u32;
        let (window, block_max) = (self.window.micros, self.block_max());
        let quiet = self.quiet[frame.bus].get_or_insert(Quiet::new(at));
        match frame.rank() {
            1 => {
                quiet.slot_came(at, window, block_max);
                // the block goes on
                let block = quiet.block_until(at).unwrap_or(0);
                self.held = self.held.max(block.min(block_max));
            }
            ORDINARY => {
                let block = quiet.block_until(at);
                quiet.ordinary_came(at);
                if let Some(block) = block {
                    // A node without the schedule may send in a block, which then looks shorter: the ones before still
                    // count. One that looked too long, on a bus with few frames, is forgotten in the same way.
                    let before = self.held - self.held / 8;
                    self.held = before.max(block.min(block_max));
                }
            }
            // no block holds a stop
            _ => {}
        }
    }

    /// How much longer than two windows a copy of `frame` may take, in microseconds, by the blocks up to `at`.
    fn held_until(&self, frame: &CopyFrame<'_>, at: Instant) -> u32 {
        if V::VOTES || frame.rank() != RANKS - 1 {
            return 0;
        }
        let quiet = self.quiet[frame.bus];
        let block = quiet.and_then(|quiet| quiet.block_until(at.as_micros() as u32));
        let block = block.unwrap_or(0).min(self.block_max());
        self.held.max(block) * HELD_BLOCKS_MAX
    }

    /// Forgets the frames older than two windows at `now`, and counts the copies that did not come.
    pub fn expire(&mut self, now: Instant) {
        let all = self.is_stale(now, self.held * HELD_BLOCKS_MAX);
        self.read_to = self.read_to.map(|to| to.max(now));
        self.drop_old(all, None);
    }

    /// Forgets the frames older than two windows once those of `rank` were read up to `to`. Not the one at `copy_of`.
    fn forget(&mut self, rank: usize, to: Instant, copy_of: Option<usize>) {
        // frames of a higher rank wait behind the others, so their copies may still come
        let silence_max = match rank + 1 {
            RANKS => u64::from(self.window.micros * 2 + self.held * HELD_BLOCKS_MAX),
            _ => OLD_US,
        };
        let silent = to.as_micros().saturating_sub(self.newest.as_micros());
        if let Some(read_to) = self.read_to.get_mut(rank) {
            *read_to = to.max(*read_to);
        }
        self.drop_old(silent > silence_max, copy_of);
    }

    fn drop_old(&mut self, all: bool, copy_of: Option<usize>) {
        while self.len > 0 {
            let oldest = self.index(0);
            let read_to = self.read_before(self.keys[oldest].rank());
            if !all && (copy_of == Some(oldest) || self.keeps(oldest, read_to)) {
                break;
            }
            self.drop_oldest();
        }
    }

    /// The time that the frames of `rank` were read up to. Those of a higher rank come after them.
    fn read_before(&self, rank: usize) -> Instant {
        let later = self.read_to.iter().skip(rank);
        later.fold(Instant::from_micros(0), |last, to| last.max(*to))
    }

    /// Two windows and more after a frame that came `at`: no copy of it can come as late as `now`.
    fn is_overdue(&self, at: Instant, now: Instant) -> bool {
        now.as_micros().saturating_sub(at.as_micros()) > u64::from(self.window.micros * 2)
    }

    /// The frame at `index` came more than two windows after `at`. It is another one with the same count then.
    fn is_after(&self, index: usize, at: Instant) -> bool {
        self.is_exact
            && at < self.newest
            && self.age(index, at) < -((self.window.micros * 2) as i32)
    }

    /// Every frame is older than two windows and `held`. Ages are compared in 32 bits, which a long silence passes.
    fn is_stale(&self, now: Instant, held: u32) -> bool {
        let silent = now.as_micros().saturating_sub(self.newest.as_micros());
        silent > u64::from(self.window.micros * 2 + held)
    }

    /// The ring's index of the frame `age` places after the oldest.
    fn index(&self, place: usize) -> usize {
        // no `%`: a Cortex-M0+ divides in software
        let index = self.next + FRAMES - self.len + place;
        if index >= FRAMES {
            index - FRAMES
        } else {
            index
        }
    }

    /// The frame at `index` is at most two windows old. Its time may be after `now`: the clocks of two controllers and
    /// reads of two queues differ by some microseconds.
    #[inline(always)]
    fn knows(&self, index: usize, now: Instant) -> bool {
        self.age(index, now) <= (self.window.micros * 2) as i32
    }

    /// The frame at `index` is [known](Self::knows), or a bus may still bring its copy after a block.
    fn keeps(&self, index: usize, now: Instant) -> bool {
        self.knows(index, now)
            || (self.held > 0
                && self.keys[index].rank() == RANKS - 1
                && !self.votes[index].is_complete()
                && self.is_within(index, now, self.held * HELD_BLOCKS_MAX))
    }

    /// The frame at `index` is at most two windows and `held` old.
    fn is_within(&self, index: usize, now: Instant, held: u32) -> bool {
        self.age(index, now) <= (self.window.micros * 2 + held) as i32
    }

    /// Whether `frame` is the copy of the one at `index`, which came more than two windows ago: its bus didn't bring that
    /// yet, and the bytes are equal. One whose bytes differ from bus to bus has no late copies.
    fn is_held_copy(
        &self,
        index: usize,
        key: Key,
        frame: &CopyFrame<'_>,
        at: Instant,
        held: u32,
    ) -> bool {
        let votes = &self.votes[index];
        if held == 0
            || self.keys[index] != key
            || votes.has(frame.bus)
            || !self.is_within(index, at, held)
        {
            return false;
        }
        let check = V::Check::of(frame.check());
        (0..BUSES).any(|bus| votes.has(bus) && votes.checks[bus] == check)
    }

    /// The bus brought this frame a moment ago, more than two windows after another one.
    fn is_held_repeat(&self, key: Key, bus: usize, at: Instant) -> bool {
        self.held_copies[bus].is_some_and(|copy| {
            let since = (at.as_micros() as u32).wrapping_sub(copy.at);
            copy.key == key && since <= self.window.micros * 2
        })
    }

    #[inline(always)]
    fn age(&self, index: usize, now: Instant) -> i32 {
        (now.as_micros() as u32).wrapping_sub(self.times[index]) as i32
    }

    /// No frame `behind` places before the newest of its stream can be a new one yet: the ones up to it take longer.
    fn is_too_early(&self, behind: u8, newest: usize, now: Instant) -> bool {
        let frames = u32::from(COUNTS - behind);
        let Ok(age) = u32::try_from(self.age(newest, now)) else {
            return true;
        };
        age * (FRAMES_BEHIND_MAX as u32) < frames * self.window.micros
    }

    /// A frame that came at `at` waited in a queue while the one at `index` was passed on: it came more than a window
    /// before that one, further than a bus gets behind. Its count tells nothing then, the sender may have begun again.
    fn is_from_before(&self, index: usize, at: Instant) -> bool {
        // ages wrap after 35 minutes: the full times tell first that it can be before any frame at all
        self.is_exact && at < self.newest && self.age(index, at) < -(self.window.micros as i32)
    }

    /// From the newest frame to the oldest: a copy is mostly one of the last.
    fn find(&self, key: Key, frame: &CopyFrame<'_>, came: CameAt) -> Found {
        let bus = frame.bus;
        let before_newest = self
            .newest
            .as_micros()
            .saturating_sub(came.latest.as_micros());
        if before_newest > OLD_US {
            return Found::Late;
        }
        if V::VOTES {
            return self.find_voted(key, bus, came);
        }
        let at = came.earliest;
        if self.is_held_repeat(key, bus, came.latest) {
            return Found::Repeat;
        }
        // 0 once the bus is past the frames that it may still have held back
        let mut held = self.held_until(frame, came.latest);
        // the last frame of the stream, and the last one this bus brought
        let mut newest = None;
        let mut newest_here = None;
        // a later one with the same count was passed on
        let mut is_passed = false;
        let mut index = self.next;
        let len = if self.is_stale(at, held) { 0 } else { self.len };
        for _ in 0..len {
            index = if index == 0 { FRAMES } else { index } - 1;
            let seen = self.keys[index];
            if seen.stream() != key.stream() {
                continue;
            }
            let is_here = self.votes[index].has(bus);
            if !self.knows(index, at) {
                if self.is_held_copy(index, key, frame, at, held) {
                    return Found::Copy(index);
                }
                if is_here {
                    held = 0;
                }
                continue;
            }
            if seen == key {
                is_passed = self.is_after(index, came.latest);
                if !is_passed {
                    return if is_here {
                        Found::Repeat
                    } else {
                        Found::Copy(index)
                    };
                }
            }
            newest = newest.or(Some(index));
            if is_here {
                // a bus keeps the order: it went past any older frame with this count, so this one is 64 later
                newest_here = Some(seen);
                break;
            }
        }
        // what it may be a copy of is forgotten
        if is_passed || self.is_overdue(came.latest, self.read_to[key.rank()]) {
            return Found::Late;
        }
        let Some(newest) = newest else {
            return Found::First { gap: true };
        };
        let last = self.keys[newest];
        let late = self.is_from_before(newest, came.latest)
            || match newest_here {
                Some(here) => here.behind(key) < here.behind(last),
                None => {
                    let behind = key.behind(last);
                    behind < COUNTS / 2 && self.is_too_early(behind, newest, at)
                }
            };
        if late {
            Found::Late
        } else {
            Found::First {
                gap: last.behind(key) != 1,
            }
        }
    }

    /// The frames known at `at` of the stream of `key`, from the last that began to come to the first.
    fn stream_of(&self, key: Key, at: Instant) -> impl Iterator<Item = usize> + '_ {
        let len = if self.is_stale(at, 0) { 0 } else { self.len };
        (0..len)
            .rev()
            .map(|place| self.index(place))
            .filter(move |index| {
                self.keys[*index].stream() == key.stream() && self.knows(*index, at)
            })
    }

    /// The frame, if it came and was not passed on yet.
    fn find_waiting(&self, key: Key, came: CameAt) -> Option<usize> {
        let mut known = self.stream_of(key, came.earliest);
        known.find(|index| {
            self.keys[*index] == key
                && self.votes[*index].passed.number().is_none()
                && !self.is_after(*index, came.latest)
        })
    }

    /// [Self::find] with a [Majority]. Frames wait for copies, so they are not known in their order, and one is late
    /// only after a later one that was passed on.
    fn find_voted(&self, key: Key, bus: usize, came: CameAt) -> Found {
        let at = came.earliest;
        // of the stream: the last frame that was passed on with its number, and one of the last that this bus brought
        let mut last: Option<(usize, u16)> = None;
        let mut here = None;
        for index in self.stream_of(key, at) {
            let votes = &self.votes[index];
            let passed = votes.passed.number();
            if self.keys[index] == key && !self.is_after(index, came.latest) {
                if votes.has(bus) {
                    return Found::Repeat;
                }
                if passed.is_some() {
                    return Found::Copy(index);
                }
                continue;
            }
            if votes.has(bus) {
                here = here.or(Some(self.keys[index]));
            }
            if let Some(number) = passed
                && last.is_none_or(|(_, last)| number.wrapping_sub(last) as i16 > 0)
            {
                last = Some((index, number));
            }
        }
        // what it may be a copy of is forgotten
        if self.is_overdue(came.latest, self.read_to[key.rank()]) {
            return Found::Late;
        }
        let Some((index, _)) = last else {
            return Found::First { gap: true };
        };
        let last = self.keys[index];
        // a frame half of the counts or more ahead is one from before
        let is_late = self.is_from_before(index, came.latest)
            || match here {
                Some(here) => {
                    let ahead = here.behind(last);
                    ahead < COUNTS / 2 && here.behind(key) < ahead
                }
                None => {
                    let behind = key.behind(last);
                    behind < COUNTS / 2 && self.is_too_early(behind, index, at)
                }
            };
        if is_late {
            Found::Late
        } else {
            Found::First {
                gap: last.behind(key) != 1,
            }
        }
    }

    /// Adds a frame no bus has brought yet, and says where.
    fn push(&mut self, key: Key, at: Instant) -> usize {
        if self.len == FRAMES {
            self.drop_oldest();
        }
        let index = self.next;
        self.times[index] = at.as_micros() as u32;
        self.keys[index] = key;
        self.votes[index] = Votes::NONE;
        self.next = if index + 1 == FRAMES { 0 } else { index + 1 };
        self.len += 1;
        index
    }

    fn drop_oldest(&mut self) {
        let index = self.index(0);
        let (votes, source) = (self.votes[index], self.keys[index].source());
        self.len -= 1;
        if votes.is_complete() {
            return;
        }
        self.count_differing(&votes);
        let came = self.times[index];
        for (bus, health) in self.health.iter_mut().enumerate() {
            // a node that is not on this bus misses nothing there
            let is_heard = self.heard[bus][source / 32] & 1 << (source % 32) != 0;
            if votes.has(bus) || !(is_heard || V::GOES_ON) {
                continue;
            }
            let heard_since = health
                .last_frame
                .is_some_and(|last| (last.as_micros() as u32).wrapping_sub(came) as i32 > 0);
            if V::GOES_ON && !heard_since {
                self.gone |= 1 << bus;
            }
            if !is_heard {
                continue;
            }
            health.missing = health.missing.wrapping_add(1);
            self.changed |= 1 << bus;
            health.works &= heard_since;
        }
    }
}

/// What a driver tells about its transmit queue, read at one moment.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanQueueState {
    /// Frames queued and not finished yet, with the one on the wire. A cancelled frame that is on the wire counts until
    /// its attempt ends.
    pub waiting: usize,
    /// The controller takes part in the bus: not bus-off, and not stopped by the firmware. A bus where nobody
    /// acknowledges still counts as one it takes part in.
    pub on_bus: bool,
    /// Whether the controller is error passive, as after 16 attempts that nobody acknowledged. It is not when frames of a
    /// higher priority keep its own waiting, and [CopySender] then waits longer before it gives those up. `None` when the
    /// driver doesn't know it, which counts as error passive.
    pub is_error_passive: Option<bool>,
    /// How often the controller left the bus since it was made (bus-off or stopped), wrapping. It tells of a bus-off
    /// that began and ended between two looks.
    pub times_off: u32,
    /// How many of its frames were unsent when the controller last left the bus, counted as in `waiting` before the driver
    /// dropped them. So what went out right before that counts as sent, although no look saw it.
    ///
    /// `None` when the driver doesn't know it, and once it queued a frame after that. Too many are fine, too few are not:
    /// a frame would count as sent that no receiver got.
    pub unsent_at_off: Option<usize>,
}

/// A frame's number among all that were sent, wrapping.
type Number = u32;

/// Whether `now` is `micros` after `at` or later. Not in [Duration]s: a Cortex-M0+ divides in software to make one.
#[inline(always)]
fn is_past(at: Instant, micros: u64, now: Instant) -> bool {
    now.as_micros() >= at.as_micros().saturating_add(micros)
}

/// Numbers further apart than this are not compared.
const FAR: Number = 1 << 30;

/// `this` is `other` or a later one.
fn reached(this: Number, other: Number) -> bool {
    this.wrapping_sub(other) as i32 >= 0
}

/// From `at`, the low 32 bits of a time, to `now`.
fn micros_since(at: u32, now: Instant) -> u32 {
    (now.as_micros() as u32).wrapping_sub(at)
}

/// How a bus takes part in the sending.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Part {
    /// It gets every frame.
    Full,
    /// It got one frame, to see whether the bus works again. It gets no other until that one went out.
    Trial,
    /// It missed a frame and gets none, while those it has still go out.
    Behind,
    /// It gets none and has none: it left the bus, or was stuck.
    Out,
}

/// A frame that the bus had sent, with a time at or a little before that.
#[derive(Copy, Clone)]
struct Passed {
    number: Number,
    /// The low 32 bits, in microseconds. Out of a silence of more than an hour, a stuck bus may be seen a window later.
    at: u32,
}

/// Samples a step of a quarter window apart cover one window.
const SAMPLES: usize = 5;

/// One bus as [CopySender] sees it.
struct TxBus {
    part: Part,
    /// The last frame it got.
    last: Number,
    /// The last frame it is known to have sent.
    sent: Number,
    /// The last frame it did not get, or that was taken back.
    lacks: Number,
    /// When it last sent a frame or had none.
    moved: Instant,
    /// Since when it gets no frames.
    out_since: Instant,
    times_off: u32,
    /// What it sent within the last window, the oldest first, `samples` of them.
    passed: [Passed; SAMPLES],
    samples: usize,
    /// It sent this one and all before it a window ago.
    due: Number,
    /// The last look.
    looked: Instant,
    stats: CanTxHealth,
}

impl TxBus {
    const fn new() -> Self {
        const START: Instant = Instant::from_micros(0);
        TxBus {
            part: Part::Full,
            last: 0,
            sent: 0,
            lacks: 0,
            moved: START,
            out_since: START,
            times_off: 0,
            passed: [Passed { number: 0, at: 0 }; SAMPLES],
            samples: 0,
            due: 0,
            looked: START,
            stats: CanTxHealth {
                works: true,
                times_off: 0,
                skipped: 0,
                cancelled: 0,
            },
        }
    }

    /// It gets no more frames, and those that waited are gone.
    fn leave(&mut self, now: Instant, newest: Number) {
        self.stop(Part::Out, now, newest);
    }

    fn stop(&mut self, part: Part, now: Instant, newest: Number) {
        self.part = part;
        self.lacks = newest;
        self.out_since = now;
        self.stats.works = false;
    }

    /// The controller left the bus since the last look, or is off it.
    #[inline(never)]
    fn left(&mut self, state: &CanQueueState, now: Instant, newest: Number, window: CopyWindow) {
        let is_next = state.times_off == self.times_off.wrapping_add(1);
        self.times_off = state.times_off;
        self.stats.times_off = state.times_off;
        if self.part == Part::Out {
            return;
        }
        // after more than one bus-off, the count is that of the last one
        if let Some(unsent) = state.unsent_at_off.filter(|_| is_next) {
            self.count_sent(unsent, now, window);
        }
        self.leave(now, newest);
    }

    /// All but the last `unsent` frames went out since the last look, or before. Whether that is news.
    #[inline(always)]
    fn count_sent(&mut self, unsent: usize, now: Instant, window: CopyWindow) -> bool {
        let sent = self.last.wrapping_sub(unsent as u32);
        let is_new = sent != self.sent && reached(sent, self.sent);
        if is_new {
            self.sent = sent;
            self.moved = now;
            self.sample(self.looked, window);
        }
        is_new
    }

    /// Notes what it sent since the last look.
    fn follow(&mut self, state: CanQueueState, now: Instant, window: CopyWindow) {
        if self.part != Part::Out && self.count_sent(state.waiting, now, window) {
            // also a trial that went out
            self.stats.works |= state.waiting == 0 || self.part == Part::Full;
        }
        self.looked = now;
        if state.waiting == 0 {
            self.moved = now;
        }
        let old = |passed: &Passed| micros_since(passed.at, now) >= window.micros;
        while self.samples > 0 && old(&self.passed[0]) {
            self.due = self.passed[0].number;
            self.passed.copy_within(1.., 0);
            self.samples -= 1;
        }
    }

    /// The frames up to `sent` went out after `before`. One sample stands for a step, with the time of its first frame.
    fn sample(&mut self, before: Instant, window: CopyWindow) {
        let number = self.sent;
        if let Some(last) = self.passed[..self.samples].last_mut()
            && (micros_since(last.at, before) < window.micros / 4 || self.samples == SAMPLES)
        {
            last.number = number;
            return;
        }
        let at = before.as_micros() as u32;
        self.passed[self.samples] = Passed { number, at };
        self.samples += 1;
    }
}

/// What the sender knows of one bus, see [CopySender::health].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanTxHealth {
    /// False while its controller is off the bus or stuck, until a frame went out again.
    pub works: bool,
    /// How often its controller left the bus, wrapping.
    pub times_off: u32,
    /// Frames that went to other buses only, wrapping.
    pub skipped: u32,
    /// How often its waiting frames were taken back because it was stuck, wrapping.
    pub cancelled: u32,
}

/// Where the frame being sent goes, for one bus, see [CopySender::offer].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Offer {
    /// Queue it there. When the queue has no room, ask again after its next change.
    Queue,
    /// It does not go there: another bus has it.
    Skip,
    /// Ask again after the next change of any bus, or at the next look.
    Wait,
}

/// Which of the frames that wait on a bus to cancel, see [CopySender::take_stuck].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[must_use = "the frames of a stuck bus have to be cancelled"]
pub enum Cancel {
    Nothing,
    /// All but this many of the newest ones, which no other bus is known to have sent. More than 0, and the bus goes on
    /// with them.
    AllBut(usize),
    /// All: the bus gets no frames until one goes there for trial.
    All,
}

/// Windows without a frame sent after which a bus with waiting frames counts as stuck, whatever the others did, when its
/// controller is error passive or the driver doesn't know.
const STUCK_WINDOWS: u64 = 4;
/// The same for a controller that is not: its frames wait behind those of a higher priority. That is 66 ms at 1 Mbit/s:
/// a send that waits for it has to end before the send timeout of 100 ms, which drops the frames of every bus.
const BUSY_WINDOWS: u64 = 32;
/// Windows after which a bus that was out gets a frame for trial even when another one always has frames waiting.
const RETRY_WINDOWS: u64 = 4;

/// The sending side of redundant buses: on which of them each frame goes, and when a bus's waiting frames are taken
/// back.
///
/// | Bus | What happens |
/// |---|---|
/// | left the bus | its driver dropped the frames; it gets none until it is back |
/// | stuck: another one sent its oldest frame a window ago | its frames are taken back; it gets none |
/// | stuck, and that other one doesn't get every frame itself | only what the other sent is taken back; it goes on |
/// | all stuck | nothing is taken back early; the caller's send timeout ends it ([abandon](Self::abandon)) |
/// | works again | one frame for trial, then all of them, once the others sent all that it missed |
///
/// The caller calls [look](Self::look) before anything else and at least at [next_look](Self::next_look), then
/// [begin](Self::begin) for a frame and [offer](Self::offer) for each bus until none has to wait. A caller that locks its
/// queues for one bus at a time looks with [follow](Self::follow) and [take_stuck](Self::take_stuck) instead.
pub struct CopySender<const BUSES: usize> {
    window: CopyWindow,
    /// The frame being sent, or the last one.
    newest: Number,
    buses: [TxBus; BUSES],
}

impl<const BUSES: usize> CopySender<BUSES> {
    /// All buses are taken to work.
    pub const fn new(window: CopyWindow) -> Self {
        CopySender {
            window,
            newest: 0,
            buses: [const { TxBus::new() }; BUSES],
        }
    }

    /// What is known of each bus.
    pub fn health(&self) -> [CanTxHealth; BUSES] {
        core::array::from_fn(|bus| self.buses[bus].stats)
    }

    /// Takes in the state of every queue at `now`. Cancel what it says for each bus, right away.
    #[must_use = "the frames of a stuck bus have to be cancelled"]
    #[inline(always)]
    pub fn look(&mut self, now: Instant, states: [CanQueueState; BUSES]) -> [Cancel; BUSES] {
        for (bus, state) in states.into_iter().enumerate() {
            self.follow(bus, now, state);
        }
        core::array::from_fn(|bus| match states[bus].waiting {
            0 => Cancel::Nothing,
            _ => self.take_stuck(bus, now),
        })
    }

    /// The first step of a [look](Self::look), for each bus: takes in the state of its queue at `now`. Read that and call this
    /// without a frame queued there in between.
    #[inline(always)]
    pub fn follow(&mut self, bus: usize, now: Instant, state: CanQueueState) {
        let bus = &mut self.buses[bus];
        // another look may have come between the clock and this one
        let now = now.max(bus.looked);
        if state.times_off != bus.times_off || !state.on_bus {
            bus.left(&state, now, self.newest, self.window);
        }
        bus.follow(state, now, self.window);
    }

    /// The second step of a [look](Self::look), after the first one of all buses, for each bus with waiting frames: which of
    /// them to cancel, right away, as the bus is stuck.
    ///
    /// Another bus that gets every frame sends the later ones too, so all are cancelled. When the others are out or lack
    /// frames, the later ones may wait here only, and these stay. A driver that can't cancel a part of its frames cancels
    /// all of them, and the caller says so with [refused](Self::refused).
    #[inline(always)]
    pub fn take_stuck(&mut self, bus: usize, now: Instant) -> Cancel {
        let this = &self.buses[bus];
        let oldest = this.sent.wrapping_add(1);
        let is_stuck = this.part != Part::Out
            && (self.others(bus)).any(|(_, other)| reached(other.due, oldest));
        if is_stuck {
            self.cancel_stuck(bus, now)
        } else {
            Cancel::Nothing
        }
    }

    /// [Self::take_stuck] for a bus that is.
    #[inline(never)]
    fn cancel_stuck(&mut self, bus: usize, now: Instant) -> Cancel {
        let this = &self.buses[bus];
        let (oldest, last) = (this.sent.wrapping_add(1), this.last);
        // the last frame that another bus sent a window ago
        let mut due = this.sent;
        let mut has_rest = false;
        for (_, other) in self.others(bus) {
            if reached(other.due, oldest) {
                has_rest |= other.part == Part::Full;
                due = if reached(other.due, due) {
                    other.due
                } else {
                    due
                };
            }
        }
        let newest = self.newest;
        let bus = &mut self.buses[bus];
        bus.stats.cancelled = bus.stats.cancelled.wrapping_add(1);
        if has_rest || reached(due, last) {
            bus.leave(now, newest);
            return Cancel::All;
        }
        bus.sent = due;
        bus.stats.works = false;
        Cancel::AllBut(last.wrapping_sub(due) as usize)
    }

    /// The buses but `bus`, with their indexes.
    fn others(&self, bus: usize) -> impl Iterator<Item = (usize, &TxBus)> {
        let all = self.buses.iter().enumerate();
        all.filter(move |(index, _)| *index != bus)
    }

    /// When to [look](Self::look) again with nothing else to do, None while no frame waits.
    #[inline(always)]
    pub fn next_look(&self, now: Instant, states: [CanQueueState; BUSES]) -> Option<Instant> {
        let waits = states.iter().any(|state| state.waiting > 0);
        waits.then(|| self.look_after(now))
    }

    /// When to look after a frame was queued at `now`.
    pub fn look_after(&self, now: Instant) -> Instant {
        Instant::from_micros(now.as_micros() + self.window.step())
    }

    /// The next frame. A bus the last one was given up for without a decision missed it.
    pub fn begin(&mut self, now: Instant) {
        for bus in &mut self.buses {
            if bus.last == self.newest {
                continue;
            }
            if bus.part == Part::Full {
                bus.stop(Part::Behind, now, self.newest);
            }
            bus.lacks = self.newest;
        }
        self.newest = self.newest.wrapping_add(1);
    }

    /// Whether the frame goes on `bus`. `is_taken` says that another bus got it already: only then it may be skipped.
    #[inline(always)]
    pub fn offer(
        &self,
        bus: usize,
        now: Instant,
        states: [CanQueueState; BUSES],
        is_taken: bool,
    ) -> Offer {
        if self.buses[bus].part == Part::Full {
            return Offer::Queue;
        }
        self.offer_missed(bus, now, &states, is_taken)
    }

    /// To a bus that missed frames.
    #[inline(never)]
    fn offer_missed(
        &self,
        bus: usize,
        now: Instant,
        states: &[CanQueueState; BUSES],
        is_taken: bool,
    ) -> Offer {
        let (index, bus, state) = (bus, &self.buses[bus], states[bus]);
        let or_skip = if is_taken { Offer::Skip } else { Offer::Wait };
        if !state.on_bus || state.waiting > 0 {
            return or_skip;
        }
        // every frame it lacks has to be out on the others, or this one would overtake them
        let window = u64::from(self.window.micros);
        let is_all_sent = self.others(index).all(|(index, other)| {
            let state = states[index];
            let windows = match state.is_error_passive {
                Some(false) => BUSY_WINDOWS,
                Some(true) | None => STUCK_WINDOWS,
            };
            state.waiting == 0
                || reached(other.sent, bus.lacks)
                || is_past(other.moved, window * windows, now)
        });
        if is_all_sent {
            return Offer::Queue;
        }
        let retry = is_past(bus.out_since, window * RETRY_WINDOWS, now);
        // a trial that went out
        if bus.part == Part::Trial || retry {
            Offer::Wait
        } else {
            or_skip
        }
    }

    /// The frame was queued on `bus`.
    pub fn queued(&mut self, bus: usize) {
        let bus = &mut self.buses[bus];
        // the trial went out
        bus.stats.works |= bus.part == Part::Trial;
        bus.part = match bus.part {
            Part::Out | Part::Behind => Part::Trial,
            Part::Trial | Part::Full => Part::Full,
        };
        bus.last = self.newest;
        // its queue was empty when it was not in full part
        if bus.part == Part::Trial {
            bus.sent = self.newest.wrapping_sub(1);
        }
    }

    /// The frame does not go on `bus`.
    pub fn skipped(&mut self, bus: usize) {
        let bus = &mut self.buses[bus];
        bus.lacks = self.newest;
        bus.stats.skipped = bus.stats.skipped.wrapping_add(1);
        // a bus that is out for days stays behind the numbers of the others
        if !reached(bus.sent, self.newest.wrapping_sub(FAR)) {
            bus.sent = self.newest.wrapping_sub(FAR);
            bus.due = bus.sent;
        }
    }

    /// The frame is not worth sending any more, on no bus, and was not queued on `bus`. Later frames may overtake it, so a
    /// bus that gets every frame goes on so: its driver counts the frame as [waiting](CanQueueState::waiting) until a later
    /// one went out. [Skipped](Self::skipped) on another bus.
    pub fn dropped(&mut self, bus: usize) {
        if self.buses[bus].part == Part::Full {
            self.buses[bus].last = self.newest;
        } else {
            self.skipped(bus);
        }
    }

    /// The driver of `bus` dropped all that waited there, frames not worth sending any more. A frame for trial among them
    /// shows nothing: the bus gets another one.
    pub fn emptied(&mut self, bus: usize) {
        let bus = &mut self.buses[bus];
        if bus.part != Part::Full {
            bus.part = Part::Out;
        }
    }

    /// The firmware gave up all that waited on `bus`, whatever the bus is like: the same frames on every bus that still had
    /// them. One that gets every frame isn't behind the others by those. Else as [Self::emptied].
    pub fn given_up(&mut self, bus: usize) {
        match &mut self.buses[bus] {
            bus if bus.part == Part::Full => bus.sent = bus.last,
            bus => bus.part = Part::Out,
        }
    }

    /// The driver of `bus` refused a frame, or cancelled all where a [part](Cancel::AllBut) was asked for: the bus is out.
    pub fn refused(&mut self, bus: usize, now: Instant) {
        self.buses[bus].leave(now, self.newest);
    }

    /// [Self::abandon], and goes by `window` from now on. For a change of the bit rate.
    pub fn restart(&mut self, now: Instant, window: CopyWindow) {
        self.abandon(now);
        self.window = window;
    }

    /// The window it goes by.
    pub const fn window(&self) -> CopyWindow {
        self.window
    }

    /// No bus sent anything within the send timeout: the caller cancels the waiting frames of all.
    pub fn abandon(&mut self, now: Instant) {
        for bus in &mut self.buses {
            bus.leave(now, self.newest);
        }
    }
}

#[cfg(test)]
#[path = "redundant_tests.rs"]
mod tests;
