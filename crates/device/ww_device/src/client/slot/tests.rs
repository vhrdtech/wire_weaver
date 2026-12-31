//! Who owns the bytes, in every order the call and the loop can act. Run under miri too (`just miri`).

extern crate std;

use core::task::{Context, Poll, Waker};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::Wake;
use std::vec::Vec;

use super::*;
use crate::wakers::tests::first_waker;

/// Counts how often it was woken.
struct Count(AtomicU32);

impl Wake for Count {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

fn counted() -> (Arc<Count>, Waker) {
    let count = Arc::new(Count(AtomicU32::new(0)));
    (count.clone(), count.into())
}

fn cx() -> Context<'static> {
    Context::from_waker(Waker::noop())
}

struct Pool {
    slot: Slot<[u8; 8]>,
    wakers: Wakers,
}

impl Pool {
    fn new() -> Self {
        Self {
            slot: Slot::new(),
            wakers: Wakers::new(),
        }
    }

    fn slot(&self) -> &Slot {
        &self.slot
    }

    /// A request `[turn; 3]` at the turn.
    fn submit(&self, turn: u32) -> Submitted<'_> {
        let mut claimed = self.slot().claim(&self.wakers, turn).expect("a free slot");
        claimed.bytes_mut()[2..5].fill(turn as u8);
        claimed.submit(&(2..5), 1000)
    }

    fn lend(&self, turn: u32) -> Loaned<'_> {
        self.slot().lend(&self.wakers, turn).expect("a request")
    }

    fn answer(&self, turn: u32, answer: &[u8]) {
        let mut loaned = self.slot().lend_for_answer(&self.wakers, turn).unwrap();
        loaned.bytes_mut()[..answer.len()].copy_from_slice(answer);
        loaned.end(Ended::Answered, answer.len(), 2000);
    }

    fn assert_free(&self, turn: u32) {
        assert!(self.slot().claim(&self.wakers, turn).is_some());
    }
}

#[test]
fn a_request_and_its_answer_in_the_same_bytes() {
    let pool = Pool::new();
    let call = pool.submit(1);
    assert!(call.is_ready());
    assert_eq!(pool.slot().look(), Seen::Ready(1));
    let request = pool.lend(1);
    assert_eq!(request.bytes()[request.range.clone()], [1, 1, 1]);
    assert!(call.poll(&cx()).is_pending());
    assert!(request.sent());
    assert_eq!(pool.slot().look(), Seen::Waiting(1));
    pool.answer(1, &[9, 8]);
    let Poll::Ready(Ok((slot, Ended::Answered))) = call.poll(&cx()) else {
        panic!("answered");
    };
    drop(call);
    assert!(pool.slot().claim(&pool.wakers, 2).is_none(), "still read");
    assert_eq!(slot.bytes()[slot.range()], [9, 8]);
    drop(slot);
    pool.assert_free(3);
}

#[test]
fn dropped_before_it_was_sent() {
    let pool = Pool::new();
    drop(pool.submit(1));
    assert!(pool.slot().lend(&pool.wakers, 1).is_none());
    pool.assert_free(2);
}

#[test]
fn dropped_while_the_loop_reads_the_request() {
    let pool = Pool::new();
    let call = pool.submit(1);
    let request = pool.lend(1);
    drop(call);
    assert!(pool.slot().claim(&pool.wakers, 2).is_none(), "still sent");
    assert_eq!(request.bytes()[request.range.clone()], [1, 1, 1]);
    assert!(!request.sent(), "nobody waits for it");
    pool.assert_free(2);
}

#[test]
fn dropped_while_the_loop_writes_the_answer() {
    let pool = Pool::new();
    let call = pool.submit(1);
    assert!(pool.lend(1).sent());
    let mut loaned = pool.slot().lend_for_answer(&pool.wakers, 1).unwrap();
    drop(call);
    loaned.bytes_mut().fill(7);
    loaned.end(Ended::Answered, 8, 2000);
    pool.assert_free(2);
}

#[test]
fn dropped_after_it_was_sent_and_another_took_the_slot() {
    let pool = Pool::new();
    let call = pool.submit(1);
    assert!(pool.lend(1).sent());
    let (count, waker) = counted();
    pool.wakers.driver.set(&Context::from_waker(&waker));
    drop(call);
    assert_eq!(count.0.load(Ordering::Relaxed), 1, "the loop forgets it");
    let next = pool.submit(2);
    assert!(pool.lend(2).sent());
    // the late answer to the first one
    assert!(pool.slot().lend_for_answer(&pool.wakers, 1).is_none());
    pool.slot().time_out(&pool.wakers, 1);
    pool.slot().extend(1, 5);
    assert_eq!(next.deadline(), Some(1000));
    pool.answer(2, &[2]);
    assert!(matches!(next.poll(&cx()), Poll::Ready(Ok(_))));
}

#[test]
fn leaked_in_every_state() {
    let pool = Pool::new();
    core::mem::forget(pool.submit(1));
    pool.slot().expire(&pool.wakers, 999);
    assert_eq!(pool.slot().look(), Seen::Ready(1), "it still has time");
    pool.slot().expire(&pool.wakers, 1000);

    core::mem::forget(pool.submit(2));
    assert!(pool.lend(2).sent());
    pool.slot().time_out(&pool.wakers, 2);

    core::mem::forget(pool.submit(3));
    assert!(pool.lend(3).sent());
    pool.answer(3, &[1]);
    assert_eq!(pool.slot().poll_timeout(), Some(2000));
    pool.slot().expire(&pool.wakers, 2000);
    pool.assert_free(4);
}

#[test]
fn a_call_the_loop_ended_is_told_once() {
    let pool = Pool::new();
    let ended = Ended::Disconnected(DisconnectCause::Line);
    for is_sent in [false, true] {
        let call = pool.submit(1);
        if is_sent {
            assert!(pool.lend(1).sent());
        }
        let (count, waker) = counted();
        assert!(call.poll(&Context::from_waker(&waker)).is_pending());
        pool.slot().end(&pool.wakers, ended, 2000);
        assert_eq!(count.0.load(Ordering::Relaxed), 1);
        assert!(matches!(
            call.poll(&cx()),
            Poll::Ready(Err(Failure::Disconnected(_)))
        ));
        assert_eq!(call.deadline(), None);
        let other = pool.submit(2);
        drop(call);
        assert!(other.is_ready(), "the old call touches nothing of it");
    }
}

#[test]
fn a_loop_that_goes_away_ends_the_call() {
    let pool = Pool::new();
    let call = pool.submit(1);
    drop(pool.lend(1));
    assert!(matches!(
        call.poll(&cx()),
        Poll::Ready(Err(Failure::Disconnected(DisconnectCause::Client)))
    ));
    pool.assert_free(2);
}

#[test]
fn a_device_that_asks_for_time() {
    let pool = Pool::new();
    let call = pool.submit(1);
    assert!(pool.lend(1).sent());
    pool.slot().extend(1, 5000);
    assert_eq!(call.deadline(), Some(5000));
}

#[test]
fn tasks_that_wait_for_a_slot() {
    let wakers = Wakers::new();
    let tasks: Vec<_> = (0..=PARKED_MAX).map(|_| counted()).collect();
    for (at, (_, waker)) in tasks.iter().enumerate() {
        let cx = Context::from_waker(waker);
        assert_eq!(wakers.park(&cx), at < PARKED_MAX);
    }
    // the same task takes no second place
    assert!(wakers.park(&Context::from_waker(&tasks[0].1)));
    wakers.wake_parked();
    for (at, (count, _)) in tasks.iter().enumerate() {
        let woken = count.0.load(Ordering::Relaxed);
        assert_eq!(woken, u32::from(at < PARKED_MAX));
    }
}

/// An optimized build can have two vtables for one task: it is polled often here and leaves room for the others.
#[test]
fn a_task_with_two_vtables_waits_in_one_place() {
    let wakers = Wakers::new();
    let count = core::cell::Cell::new(0);
    let task = first_waker(&count);
    for _ in 0..=PARKED_MAX {
        assert!(wakers.park(&Context::from_waker(&task)));
    }
    let others: Vec<_> = (1..PARKED_MAX).map(|_| counted()).collect();
    for (_, waker) in &others {
        assert!(wakers.park(&Context::from_waker(waker)));
    }
    wakers.wake_parked();
    assert_eq!(count.get(), 1);
}

/// The call and the loop on two threads, the call given up at any moment.
#[test]
fn two_threads() {
    const CALLS: u32 = if cfg!(miri) { 40 } else { 2_000 };
    let pool = Pool::new();
    let is_done = core::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !is_done.load(Ordering::Relaxed) {
                if let Seen::Ready(turn) = pool.slot().look()
                    && let Some(request) = pool.slot().lend(&pool.wakers, turn)
                {
                    assert_eq!(request.bytes()[request.range.clone()], [turn as u8; 3]);
                    if request.sent()
                        && let Some(mut loaned) = pool.slot().lend_for_answer(&pool.wakers, turn)
                    {
                        loaned.bytes_mut().fill(!(turn as u8));
                        loaned.end(Ended::Answered, 8, u64::MAX);
                    }
                }
                core::hint::spin_loop();
            }
        });
        for turn in 1..=CALLS {
            let mut claimed = loop {
                match pool.slot().claim(&pool.wakers, turn) {
                    Some(claimed) => break claimed,
                    None => core::hint::spin_loop(),
                }
            };
            claimed.bytes_mut()[2..5].fill(turn as u8);
            let call = claimed.submit(&(2..5), u64::MAX);
            // every third one is given up after some polls
            for _ in 0..if turn % 3 == 0 { turn % 5 } else { u32::MAX } {
                if let Poll::Ready(ended) = call.poll(&cx()) {
                    let Ok((slot, _)) = ended else {
                        panic!("answered");
                    };
                    assert_eq!(slot.bytes(), [!(turn as u8); 8]);
                    break;
                }
                core::hint::spin_loop();
            }
        }
        is_done.store(true, Ordering::Relaxed);
    });
}
