//! The flash of a client's request table (CLT-118): one script for the table of `ww_client_core` and for a plain
//! array table written for firmware alone. The bins `qemu-flash-table-*` differ only in the table they pass, and a
//! table that does its job differently fails the run.

use core::fmt::Write;
use core::hint::black_box;
use core::task::Waker;
use cortex_m_semihosting::{debug, hio};

#[expect(dead_code, reason = "the bench measures no stack")]
#[path = "steps.rs"]
mod steps;

/// Requests at a time.
pub const SLOTS: usize = 4;
/// Numbers held back for a late answer.
pub const LATE: usize = 8;

const MS: u32 = 1000;

/// What came with an answer's number.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    Waited,
    Late,
    Unknown,
}

/// What firmware needs of a request table.
pub trait Table {
    /// Takes a number for a request sent at `now`, `None` when there is no room.
    fn send(&mut self, now: u64, timeout: u32, waker: Waker) -> Option<u32>;
    fn answer(&mut self, seq: u32) -> Whose;
    fn queued(&mut self, seq: u32, wait: u32);
    fn abandon(&mut self, now: u64, seq: u32);
    /// Wakes who timed out by `now` and frees numbers; how many timed out.
    fn poll(&mut self, now: u64) -> u32;
    fn poll_timeout(&self) -> Option<u64>;
    fn unwaited(&self) -> u32;
}

/// Runs the script on `table` and ends QEMU.
pub fn run(table: &mut impl Table) -> ! {
    #[cfg(feature = "table-server")]
    crate::table_server::run();
    steps::mark_start();
    let is_ok = script(table);
    steps::mark_end();
    if let Ok(mut out) = hio::hstdout() {
        let _ = out.write_str(if is_ok {
            "table: ok\n"
        } else {
            "table: wrong\n"
        });
    }
    debug::exit(if is_ok {
        debug::EXIT_SUCCESS
    } else {
        debug::EXIT_FAILURE
    });
    loop {}
}

fn send(table: &mut impl Table, now: u64, timeout: u32) -> Option<u32> {
    table.send(black_box(now), black_box(timeout), Waker::noop().clone())
}

fn script(table: &mut impl Table) -> bool {
    let mut now = 1_000_000;
    let mut is_ok = true;
    let mut check = |ok: bool| is_ok &= ok;

    // an answer, a second one to the same request
    check(send(table, now, 500 * MS) == Some(1));
    check(table.answer(black_box(1)) == Whose::Waited);
    check(table.answer(black_box(1)) == Whose::Unknown);

    // the device runs it later
    check(send(table, now, 500 * MS) == Some(2));
    table.queued(black_box(2), black_box(1000 * MS));
    check(table.poll_timeout() == Some(now + 1_500_000));
    now += 1_500_000;
    check(table.poll(black_box(now)) == 1);
    check(table.answer(black_box(2)) == Whose::Late);

    // no room for a fifth
    for seq in 3..=6 {
        check(send(table, now, 500 * MS) == Some(seq));
    }
    check(send(table, now, 500 * MS).is_none());
    table.abandon(black_box(now), black_box(3));
    check(table.answer(black_box(3)) == Whose::Late);
    now += 500_000;
    check(table.poll(black_box(now)) == 3);

    // three numbers are held back, five more fit
    for _ in 0..6 {
        check(send(table, now, MS).is_some_and(|seq| seq < 128));
        now += 1000;
        check(table.poll(black_box(now)) == 1);
    }
    check(send(table, now, MS).is_some_and(|seq| seq > 127));
    now += 11_000_000;
    check(table.poll(black_box(now)) == 1);
    check(table.poll_timeout().is_none());
    check(send(table, now, MS).is_some_and(|seq| seq < 128));
    check(table.unwaited() == 3);
    is_ok
}
