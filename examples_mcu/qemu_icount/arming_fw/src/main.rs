//! What a program that arms a level costs the firmware (SRV-122): a board of three levels on its link, the blocking
//! server or the async one with the feature `use-async`.
//!
//! The host's side is scripted here too, and its answers and the outputs are checked: a wrong one fails the run. Each
//! step is bracketed by `mark_start` / `mark_end` for `qemu_icount`, and prints the stack it used below `main`'s frame,
//! from a painted stack. The Cortex-M0+ image runs on QEMU's Cortex-M3: the count is of its own instructions. They are
//! instructions, not cycles.
//!
//! Without the feature `arming` the same board has no trait in its levels: the steps that are left are what to compare
//! with. `examples_mcu/fw_budget --arming` runs all of it, also as a part of `just holds-budget`.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[cfg(feature = "use-async")]
#[path = "../../../mcu_qemu/src/async_exec.rs"]
mod async_exec;
mod board;
#[cfg_attr(feature = "use-async", path = "async_device.rs")]
#[cfg_attr(not(feature = "use-async"), path = "blocking_device.rs")]
mod device;
mod host;
#[path = "../../../mcu_qemu/src/steps.rs"]
mod steps;

use core::time::Duration;

use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::debug;
use steps::{mark_end, mark_start};
use ww_device::Instant;

/// When the device starts.
const STARTED: Instant = Instant::from_micros(10_000);
/// Runs of all steps. The first one is the cold one, and is not reported.
const RUNS: usize = 3;
/// Between two steps: less than a level's deadline.
const STEP: Duration = Duration::from_millis(20);

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

#[entry]
fn main() -> ! {
    #[cfg(feature = "arming")]
    host::print_static(size_of_val(&board::ARMS), "the table of 3 levels");
    device::with_device();
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}

/// Runs all steps on the board, which has started.
fn bench(device: impl host::Drive) {
    let mut host = host::Host::new(device);
    host.link_up();
    mark_start();
    mark_end();
    for run in 0..RUNS {
        host.run = run;
        steps_of_a_run(&mut host);
    }
    host.finish();
}

#[cfg(not(feature = "arming"))]
fn steps_of_a_run(host: &mut host::Host<impl host::Drive>) {
    host.write("a write", 2, true);
    host.idle("a look at the clock, nothing due");
}

#[cfg(feature = "arming")]
fn steps_of_a_run(host: &mut host::Host<impl host::Drive>) {
    host.arm("arm", 2);
    host.arm("(arm)", 1);
    host.arm("(arm)", 0);
    host.write("a write to an armed level", 2, true);
    host.ping("ping", 2);
    host.idle("the deadline check, 3 levels armed");
    // the last level misses its deadline, the others don't
    while host.now() + 2 * STEP < host.deadline(2) {
        host.ping("(ping)", 0);
        host.ping("(ping)", 1);
    }
    host.pass_deadline("a deadline is over, its safe value is written", 2);
    host.disarm("disarm", 1);
    host.disarm("(disarm)", 0);
}
