//! Flash of `ww_client_core`'s request table in firmware (CLT-118), see `src/request_table.rs`.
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
use ww_client_core::{Answer, Arrays, Requests, SeqArray, SeqNumbers};

struct Shared {
    numbers: SeqNumbers,
    requests: Requests<u64, Waker, Arrays<SLOTS, LATE>>,
}

impl Table for Shared {
    fn send(&mut self, now: u64, timeout: u32, waker: Waker) -> Option<u32> {
        let seq = self.requests.next_seq(now, &mut self.numbers, u32::MAX)?;
        self.requests.insert(now, seq, timeout, waker).ok()?;
        Some(seq)
    }

    fn answer(&mut self, seq: u32) -> Whose {
        match self.requests.answer(seq) {
            Answer::For(waker) => {
                waker.wake();
                Whose::Waited
            }
            Answer::Late => Whose::Late,
            Answer::Unknown => Whose::Unknown,
        }
    }

    fn queued(&mut self, seq: u32, wait: u32) {
        self.requests.queued(seq, wait);
    }

    fn abandon(&mut self, now: u64, seq: u32) {
        self.requests.abandon(now, seq);
    }

    fn poll(&mut self, now: u64) -> u32 {
        let mut expired = 0;
        while let Some(request) = self.requests.expire(now) {
            request.waiter.wake();
            expired += 1;
        }
        while self.requests.release(now).is_some() {}
        expired
    }

    fn poll_timeout(&self) -> Option<u64> {
        self.requests.poll_timeout()
    }

    fn unwaited(&self) -> u32 {
        self.requests.unwaited()
    }
}

static TABLE: ConstStaticCell<Shared> = ConstStaticCell::new(Shared {
    numbers: SeqNumbers::new(),
    requests: Requests::new(SeqArray::new(), SeqArray::new()),
});

#[entry]
fn main() -> ! {
    request_table::run(TABLE.take())
}
