//! The critical section of the bench, which notes the longest one of each part of the firmware.
//!
//! A section keeps every interrupt waiting, the timer of the slots and a stop too. This one masks the interrupts as that of
//! `cortex-m` does, and measures from there until just before they are allowed again. What masks them without the
//! `critical-section` crate isn't seen, and neither are the cycles of the measuring itself.

use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use cortex_m::interrupt::InterruptNumber;
use cortex_m::register::primask;
use critical_section::RawRestoreState;
use embassy_stm32::pac::Interrupt;

use crate::{board, cycles};

/// What a section belongs to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Part {
    /// The tasks: the server sends and takes received frames.
    Tasks,
    /// Line 1 of the FDCAN: a stop came.
    Stop,
    /// Line 0 of the FDCAN: received frames, sent frames and their stamps.
    Frames,
    /// The timer takes the waiting frames back.
    Hold,
    /// It drops waiting values.
    Drop,
    /// It moves one held frame, out of the controller or back into it.
    Move,
    /// It writes the frame of the next slot into the controller.
    Prepare,
    /// It starts the frame of a slot, or queues one that wasn't prepared.
    Slot,
    /// It cancels slots that still wait.
    Close,
    /// It allows the held frames to go back.
    Release,
    /// The rest of the timer's interrupt: the clock, the counts, the value of a slot.
    Timer,
    /// The task that gives the slots their values.
    Values,
    /// All other interrupts.
    Others,
}

impl Part {
    pub const ALL: [(Part, &str); 13] = [
        (Part::Tasks, "tasks"),
        (Part::Stop, "stop"),
        (Part::Frames, "frames"),
        (Part::Hold, "hold"),
        (Part::Drop, "drop"),
        (Part::Move, "move"),
        (Part::Prepare, "prepare"),
        (Part::Slot, "slot"),
        (Part::Close, "close"),
        (Part::Release, "release"),
        (Part::Timer, "timer"),
        (Part::Values, "values"),
        (Part::Others, "others"),
    ];

    /// Who runs now.
    #[inline(always)]
    fn running() -> u8 {
        // SAFETY: a read without an effect
        let active = unsafe { (*cortex_m::peripheral::SCB::PTR).icsr.read() } & 0x1FF;
        let is = |interrupt: Interrupt| active == u32::from(interrupt.number()) + 16;
        if active == 0 {
            Part::Tasks as u8
        } else if is(board::SLOT_TIMER) {
            STEP.load(Ordering::Relaxed)
        } else if is(board::LINE_0) {
            Part::Frames as u8
        } else if is(board::LINE_1) {
            Part::Stop as u8
        } else if is(board::VALUES) {
            Part::Values as u8
        } else {
            Part::Others as u8
        }
    }
}

const PARTS: usize = Part::ALL.len();

/// What the timer's interrupt does.
static STEP: AtomicU8 = AtomicU8::new(Part::Timer as u8);
/// The cycle in which the section began that runs now.
static START: AtomicU32 = AtomicU32::new(0);
/// Cycles. Written with the interrupts masked.
static LONGEST: [AtomicU32; PARTS] = [const { AtomicU32::new(0) }; PARTS];

struct Measured;

critical_section::set_impl!(Measured);

// SAFETY: from `acquire` to `release` of the outermost section all interrupts are masked, and this is the only core
unsafe impl critical_section::Impl for Measured {
    unsafe fn acquire() -> RawRestoreState {
        let was_on = primask::read().is_active();
        cortex_m::interrupt::disable();
        if was_on {
            START.store(cycles::now(), Ordering::Relaxed);
        }
        u32::from(was_on)
    }

    unsafe fn release(was_on: RawRestoreState) {
        if was_on == 0 {
            return;
        }
        let took = cycles::since(START.load(Ordering::Relaxed));
        if let Some(longest) = LONGEST.get(usize::from(Part::running()))
            && took > longest.load(Ordering::Relaxed)
        {
            longest.store(took, Ordering::Relaxed);
        }
        // SAFETY: they were on when the outermost section began
        unsafe { cortex_m::interrupt::enable() };
    }
}

/// Runs `f` as the step `part` of the timer's interrupt. A copy of a handle that calls it elsewhere changes nothing: only
/// that interrupt is told apart by its step.
#[inline(always)]
pub fn in_step<R>(part: Part, f: impl FnOnce() -> R) -> R {
    STEP.store(part as u8, Ordering::Relaxed);
    let result = f();
    STEP.store(Part::Timer as u8, Ordering::Relaxed);
    result
}

/// The longest section of `part` since the last [clear], in cycles.
pub fn longest(part: Part) -> u32 {
    LONGEST
        .get(part as usize)
        .map_or(0, |longest| longest.load(Ordering::Relaxed))
}

/// Forgets all of them.
pub fn clear() {
    cortex_m::interrupt::free(|_| {
        for longest in &LONGEST {
            longest.store(0, Ordering::Relaxed);
        }
    });
}
