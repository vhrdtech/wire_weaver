//! A panic or a fault: opens the relay, keeps what happened over the reset, and resets.

use core::mem::MaybeUninit;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use cortex_m::peripheral::SCB;
use cortex_m_rt::{ExceptionFrame, exception};
use heapless::String;

/// After this long the crashes before count no more.
pub const STEADY_SECONDS: u32 = 10;
/// With this many crashes in a row the bench doesn't start again.
const CRASHES_MAX: u32 = 3;

const VALID: u32 = 0x5107_BE4C;
/// Characters of the file's name that are kept, the last ones.
const NAME_LEN: usize = 48;

/// What stays in RAM over a reset.
struct Kept {
    /// [VALID], or anything after power came
    valid: AtomicU32,
    /// Starts of the firmware
    starts: AtomicU32,
    crashes: AtomicU32,
    /// The line of a panic, 0 for a fault or none
    line: AtomicU32,
    /// Where a fault happened, 0 for none
    pc: AtomicU32,
    file: [AtomicU32; NAME_LEN / 4],
    /// [Kept::sum] of the words above: the RAM may still have [VALID] where another firmware wrote the rest
    check: AtomicU32,
    /// Written last: RAM with error correction may lose the last write before a reset
    end: AtomicU32,
}

impl Kept {
    /// Every word but the last two. Another value of any single one gives another sum.
    fn sum(&self) -> u32 {
        let words = [
            &self.valid,
            &self.starts,
            &self.crashes,
            &self.line,
            &self.pc,
        ];
        let words = words.into_iter().chain(&self.file);
        // FNV-1a, a word at a time
        words.fold(0x811C_9DC5, |sum, word| {
            (sum ^ word.load(Relaxed)).wrapping_mul(0x0100_0193)
        })
    }

    /// Whether this firmware wrote it.
    fn is_valid(&self) -> bool {
        self.valid.load(Relaxed) == VALID && self.check.load(Relaxed) == self.sum()
    }

    /// After each change of a word. With a reset in between, the next start counts from 0.
    fn seal(&self) {
        self.check.store(self.sum(), Relaxed);
    }
}

#[unsafe(link_section = ".uninit.slots_bench")]
static KEPT: MaybeUninit<Kept> = MaybeUninit::uninit();

fn kept() -> &'static Kept {
    // SAFETY: every bit pattern is a valid `AtomicU32`. The section isn't initialized at the start, so it holds what the
    // RAM does.
    unsafe { KEPT.assume_init_ref() }
}

/// [kept], with zeros in place of what another firmware left. Not after a change that isn't sealed yet.
fn checked() -> &'static Kept {
    let kept = kept();
    if !kept.is_valid() {
        let words = [&kept.starts, &kept.crashes, &kept.line, &kept.pc];
        for word in words.into_iter().chain(&kept.file) {
            word.store(0, Relaxed);
        }
        kept.valid.store(VALID, Relaxed);
    }
    kept
}

/// What the last run left, as text, and how often the firmware started: a number for this run.
pub struct Before {
    pub text: String<100>,
    pub starts: u32,
    /// It crashed too often to start again.
    pub gives_up: bool,
}

/// Reads what the last run left. Called once, at the start.
pub fn take() -> Before {
    use core::fmt::Write;
    let kept = checked();
    let starts = kept.starts.load(Relaxed).wrapping_add(1);
    kept.starts.store(starts, Relaxed);
    let (line, pc) = (kept.line.load(Relaxed), kept.pc.load(Relaxed));
    let mut text = String::new();
    // the text has room for each of them
    _ = if line != 0 {
        let mut name = [0; NAME_LEN];
        for (bytes, word) in name.chunks_exact_mut(4).zip(&kept.file) {
            bytes.copy_from_slice(&word.load(Relaxed).to_le_bytes());
        }
        let name = core::str::from_utf8(&name).unwrap_or("?");
        write!(text, "a panic at {}:{line}", name.trim_matches('\0'))
    } else if pc != 0 {
        write!(text, "a fault at {pc:#010x}")
    } else {
        write!(text, "no crash")
    };
    kept.line.store(0, Relaxed);
    kept.pc.store(0, Relaxed);
    kept.seal();
    Before {
        text,
        starts,
        gives_up: kept.crashes.load(Relaxed) >= CRASHES_MAX,
    }
}

/// The board ran for a while: the crashes before count no more.
pub fn forget() {
    let kept = kept();
    kept.crashes.store(0, Relaxed);
    kept.seal();
}

/// Opens the relay and resets the board. `kept` is [checked]: this may come before [take].
fn stop(kept: &Kept, line: u32, pc: u32) -> ! {
    #[cfg(feature = "b135b")]
    crate::relay::open_now();
    let crashes = kept.crashes.load(Relaxed);
    kept.crashes.store(crashes.wrapping_add(1), Relaxed);
    kept.line.store(line, Relaxed);
    kept.pc.store(pc, Relaxed);
    kept.seal();
    kept.end.store(0, Relaxed);
    cortex_m::asm::dsb();
    SCB::sys_reset()
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    cortex_m::interrupt::disable();
    let (file, line) = info
        .location()
        .map_or((&[][..], 0), |at| (at.file().as_bytes(), at.line()));
    let skipped = file.len().saturating_sub(NAME_LEN);
    let mut bytes = file.iter().skip(skipped);
    let kept = checked();
    for word in &kept.file {
        let mut next = || bytes.next().copied().unwrap_or(0);
        word.store(
            u32::from_le_bytes([next(), next(), next(), next()]),
            Relaxed,
        );
    }
    stop(kept, line, 0)
}

#[exception]
unsafe fn HardFault(frame: &ExceptionFrame) -> ! {
    cortex_m::interrupt::disable();
    stop(checked(), 0, frame.pc())
}
