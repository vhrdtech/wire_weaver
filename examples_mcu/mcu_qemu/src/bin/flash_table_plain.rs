//! Flash of a request table written for firmware alone, plain arrays and loops (CLT-118), to compare
//! `flash_table_shared.rs` with; see `src/request_table.rs`.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[cfg(feature = "table-server")]
#[macro_use]
#[path = "../flash_budget.rs"]
mod flash_budget;
#[cfg(feature = "table-server")]
#[path = "../table_server.rs"]
mod table_server;

#[path = "../request_table.rs"]
mod request_table;

use core::task::Waker;
use cortex_m_rt::entry;
use request_table::{LATE, SLOTS, Table, Whose};
use static_cell::ConstStaticCell;

const LATE_MICROS: u64 = 10_000_000;

struct Slot {
    seq: u32,
    deadline: u64,
    /// From the deadline until no late answer is expected.
    grace: u32,
    waker: Waker,
}

struct Plain {
    next: u32,
    next_large: u32,
    slots: [Option<Slot>; SLOTS],
    /// Number and the time it is free again; number 0 is a free place.
    late: [(u32, u64); LATE],
    forgot_until: u64,
    unwaited: u32,
}

impl Plain {
    fn is_used(&self, seq: u32) -> bool {
        self.slots.iter().flatten().any(|slot| slot.seq == seq)
            || self.late.iter().any(|late| late.0 == seq)
    }

    fn next_seq(&mut self, now: u64) -> u32 {
        let is_large = self.forgot_until > now;
        loop {
            let seq = if is_large {
                let seq = self.next_large;
                self.next_large = seq.checked_add(1).unwrap_or(128);
                seq
            } else {
                let seq = self.next;
                self.next = seq % 127 + 1;
                seq
            };
            // at most SLOTS + LATE numbers are in use
            if !self.is_used(seq) {
                return seq;
            }
        }
    }

    fn hold_back(&mut self, seq: u32, free_at: u64) {
        match self.late.iter_mut().find(|late| late.0 == 0) {
            Some(late) => *late = (seq, free_at),
            None => self.forgot_until = self.forgot_until.max(free_at),
        }
    }
}

impl Table for Plain {
    fn send(&mut self, now: u64, timeout: u32, waker: Waker) -> Option<u32> {
        let place = self.slots.iter().position(Option::is_none)?;
        let seq = self.next_seq(now);
        let deadline = now + u64::from(timeout);
        *self.slots.get_mut(place)? = Some(Slot {
            seq,
            deadline,
            grace: (now + LATE_MICROS).saturating_sub(deadline) as u32,
            waker,
        });
        Some(seq)
    }

    fn answer(&mut self, seq: u32) -> Whose {
        for slot in &mut self.slots {
            if let Some(slot) = slot.take_if(|slot| slot.seq == seq) {
                slot.waker.wake();
                return Whose::Waited;
            }
        }
        self.unwaited += 1;
        for late in &mut self.late {
            if late.0 == seq {
                late.0 = 0;
                return Whose::Late;
            }
        }
        Whose::Unknown
    }

    fn queued(&mut self, seq: u32, wait: u32) {
        for slot in self.slots.iter_mut().flatten() {
            if slot.seq == seq {
                slot.deadline += u64::from(wait);
                return;
            }
        }
        for late in &mut self.late {
            if late.0 == seq {
                late.1 += u64::from(wait);
            }
        }
    }

    fn abandon(&mut self, now: u64, seq: u32) {
        for place in 0..SLOTS {
            if let Some(slot) = self.slots[place].take_if(|slot| slot.seq == seq) {
                self.hold_back(seq, slot.deadline.max(now + LATE_MICROS));
            }
        }
    }

    fn poll(&mut self, now: u64) -> u32 {
        let mut expired = 0;
        for place in 0..SLOTS {
            if let Some(slot) = self.slots[place].take_if(|slot| slot.deadline <= now) {
                self.hold_back(slot.seq, slot.deadline + u64::from(slot.grace));
                slot.waker.wake();
                expired += 1;
            }
        }
        for late in &mut self.late {
            if late.0 != 0 && late.1 <= now {
                late.0 = 0;
            }
        }
        expired
    }

    fn poll_timeout(&self) -> Option<u64> {
        let waiting = self.slots.iter().flatten().map(|slot| slot.deadline);
        let late = self
            .late
            .iter()
            .filter(|late| late.0 != 0)
            .map(|late| late.1);
        waiting.chain(late).min()
    }

    fn unwaited(&self) -> u32 {
        self.unwaited
    }
}

static TABLE: ConstStaticCell<Plain> = ConstStaticCell::new(Plain {
    next: 1,
    next_large: 128,
    slots: [const { None }; SLOTS],
    late: [(0, 0); LATE],
    forgot_until: 0,
    unwaited: 0,
});

#[entry]
fn main() -> ! {
    request_table::run(TABLE.take())
}
