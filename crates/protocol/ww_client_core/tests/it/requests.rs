//! The request table, with the PC's maps and with firmware's arrays.

use crate::pair::MS;
use std::collections::HashSet;
#[cfg(feature = "std")]
use ww_client_core::Maps;
use ww_client_core::{Answer, Arrays, Expired, LATE_ANSWER, Queued, Requests, SeqNumbers, Storage};

const TIMEOUT: u32 = 500 * MS;
const LATE: u32 = LATE_ANSWER.get() * MS;
/// The numbers a table of firmware remembers.
const REMEMBERED: u32 = 8;

/// A table, its numbers and the time.
struct Bench<S: Storage<u64, char>> {
    now: u64,
    numbers: SeqNumbers,
    max: u32,
    table: Requests<u64, char, S>,
}

impl<S: Storage<u64, char, Waiting: Default, Late: Default>> Bench<S> {
    fn new(max: u32) -> Self {
        Self {
            now: 5_000_000,
            numbers: SeqNumbers::new(),
            max,
            table: Requests::default(),
        }
    }

    fn wait(&mut self, micros: u32) {
        self.now += u64::from(micros);
    }

    fn send(&mut self, timeout: u32, waiter: char) -> u32 {
        let seq = self.table.next_seq(self.now, &mut self.numbers, self.max);
        let seq = seq.expect("a number is free");
        assert_eq!(
            self.table.insert(self.now, seq, timeout, waiter),
            Ok(None),
            "{seq} was in use"
        );
        seq
    }

    /// What times out and which numbers are free again at this time, each in order.
    fn poll(&mut self) -> (Vec<Expired<char>>, Vec<u32>) {
        let mut expired: Vec<_> = std::iter::from_fn(|| self.table.expire(self.now)).collect();
        expired.sort_by_key(|e| e.seq);
        let mut released: Vec<_> = std::iter::from_fn(|| self.table.release(self.now)).collect();
        released.sort_unstable();
        (expired, released)
    }
}

fn answers_go_to_who_waits<S: Storage<u64, char, Waiting: Default, Late: Default>>() {
    let mut b = Bench::<S>::new(u32::MAX);
    assert_eq!((b.send(TIMEOUT, 'a'), b.send(TIMEOUT, 'b')), (1, 2));
    assert_eq!(b.table.answer(2), Answer::For('b'));
    assert_eq!(b.table.answer(1), Answer::For('a'));
    assert_eq!(b.table.unwaited(), 0);
    // answered twice, and one that was never asked
    assert_eq!(b.table.answer(1), Answer::Unknown);
    assert_eq!(b.table.answer(77), Answer::Unknown);
    assert_eq!(b.table.unwaited(), 2);
    assert_eq!(b.table.poll_timeout(), None);
}

fn a_late_answer_is_dropped<S: Storage<u64, char, Waiting: Default, Late: Default>>() {
    let mut b = Bench::<S>::new(u32::MAX);
    let sent = b.now;
    let seq = b.send(TIMEOUT, 'a');
    assert_eq!(b.table.poll_timeout(), Some(sent + u64::from(TIMEOUT)));
    b.wait(TIMEOUT - MS);
    assert_eq!(b.poll(), (vec![], vec![]));
    b.wait(MS);
    let expired = Expired {
        seq,
        waiter: 'a',
        is_free: false,
    };
    assert_eq!(b.poll(), (vec![expired], vec![]));
    assert!(b.table.is_used(seq));
    assert_eq!(b.table.answer(seq), Answer::Late);
    assert_eq!(b.table.unwaited(), 1);
    // its answer came, no other one will
    assert!(!b.table.is_used(seq));
}

fn a_number_is_held_back_ten_seconds<S: Storage<u64, char, Waiting: Default, Late: Default>>() {
    let mut b = Bench::<S>::new(2);
    let sent = b.now;
    assert_eq!(b.send(TIMEOUT, 'a'), 1);
    b.wait(TIMEOUT);
    b.poll();
    assert_eq!(b.table.poll_timeout(), Some(sent + u64::from(LATE)));
    assert_eq!(b.send(20_000 * MS, 'b'), 2);
    assert_eq!(b.table.next_seq(b.now, &mut b.numbers, b.max), None);
    b.wait(LATE - TIMEOUT);
    assert_eq!(b.poll(), (vec![], vec![1]));
    assert_eq!(b.send(TIMEOUT, 'c'), 1);
    // polled only then, or timed out later than that: the number is free at once
    let free = |seq, waiter| Expired {
        seq,
        waiter,
        is_free: true,
    };
    b.wait(LATE);
    assert_eq!(b.poll(), (vec![free(1, 'c')], vec![]));
    b.wait(TIMEOUT);
    assert_eq!(b.poll(), (vec![free(2, 'b')], vec![]));
    assert!(!b.table.is_used(2));
}

fn a_queued_request_times_out_later<S: Storage<u64, char, Waiting: Default, Late: Default>>() {
    let mut b = Bench::<S>::new(u32::MAX);
    let seq = b.send(TIMEOUT, 'a');
    assert_eq!(b.table.queued(seq, 3000 * MS), Queued::For(&mut 'a'));
    b.wait(TIMEOUT + 2999 * MS);
    assert_eq!(b.poll(), (vec![], vec![]));
    b.wait(MS);
    assert_eq!(b.poll().0.len(), 1);
    // late already, its number is held back as much longer
    let free_at = b.table.poll_timeout().expect("a number is held back");
    assert_eq!(b.table.queued(seq, 7000 * MS), Queued::Late);
    assert_eq!(b.table.poll_timeout(), Some(free_at + u64::from(7000 * MS)));
    assert_eq!(b.table.queued(99, MS), Queued::Unknown);
}

fn an_abandoned_request_keeps_its_number<S: Storage<u64, char, Waiting: Default, Late: Default>>() {
    let mut b = Bench::<S>::new(u32::MAX);
    let seq = b.send(TIMEOUT, 'a');
    let long = b.send(2 * LATE, 'b');
    let waited = |r: Option<ww_client_core::Waiting<u64, char>>| r.map(|r| r.waiter);
    assert_eq!(waited(b.table.abandon(b.now, seq)), Some('a'));
    assert_eq!(waited(b.table.abandon(b.now, seq)), None);
    assert_eq!(waited(b.table.abandon(b.now, long)), Some('b'));
    b.wait(LATE);
    assert_eq!(b.poll(), (vec![], vec![seq]));
    // the device may take as long as it was given
    b.wait(LATE);
    assert_eq!(b.poll(), (vec![], vec![long]));
}

fn numbers_of_one_byte_come_first<S: Storage<u64, char, Waiting: Default, Late: Default>>() {
    let mut b = Bench::<S>::new(u32::MAX);
    for round in 0..3 {
        for expected in 1..=127 {
            let seq = b.send(TIMEOUT, 'a');
            assert_eq!(seq, expected, "round {round}");
            assert_eq!(b.table.answer(seq), Answer::For('a'));
        }
    }
    // one in use is skipped
    assert_eq!(b.send(TIMEOUT, 'a'), 1);
    for _ in 2..=127 {
        let seq = b.send(TIMEOUT, 'b');
        b.table.answer(seq);
    }
    assert_eq!(b.send(TIMEOUT, 'c'), 2);
}

fn the_end_of_a_link_gives_everything_back<
    S: Storage<u64, char, Waiting: Default, Late: Default>,
>() {
    let mut b = Bench::<S>::new(u32::MAX);
    let late = b.send(MS, 'l');
    b.send(TIMEOUT, 'a');
    b.send(TIMEOUT, 'b');
    let late_until = b.now + u64::from(LATE);
    b.wait(MS);
    b.poll();
    let mut popped: Vec<_> = std::iter::from_fn(|| b.table.pop())
        .map(|(seq, r)| (seq, r.waiter))
        .collect();
    popped.sort_unstable();
    assert_eq!(popped, [(2, 'a'), (3, 'b')]);
    assert_eq!(b.table.pop_late(), Some((late, late_until)));
    assert_eq!(b.table.pop_late(), None);
    assert_eq!(b.table.poll_timeout(), None);
}

/// Every test above, with one storage.
macro_rules! with_storage {
    ($storage:ident: $ty:ty; $($test:ident)*) => {
        mod $storage {
            use super::*;
            $(#[test] fn $test() { super::$test::<$ty>(); })*
        }
    };
}

macro_rules! with_both {
    ($($test:ident)*) => {
        #[cfg(feature = "std")]
        with_storage!(maps: Maps; $($test)*);
        with_storage!(arrays: Arrays<4>; $($test)*);
    };
}

with_both! {
    answers_go_to_who_waits
    a_late_answer_is_dropped
    a_number_is_held_back_ten_seconds
    a_queued_request_times_out_later
    an_abandoned_request_keeps_its_number
    numbers_of_one_byte_come_first
    the_end_of_a_link_gives_everything_back
}

/// Times out `n` requests one after the other.
fn time_out<S: Storage<u64, char, Waiting: Default, Late: Default>>(b: &mut Bench<S>, n: u32) {
    for _ in 0..n {
        b.send(MS, 'x');
        b.wait(MS);
        assert_eq!(b.poll().0.len(), 1);
    }
}

#[test]
fn the_ninth_timeout_moves_firmware_to_longer_numbers() {
    let mut b = Bench::<Arrays<4>>::new(u32::MAX);
    time_out(&mut b, REMEMBERED);
    assert!(!b.table.forgot(b.now));
    assert_eq!(b.send(MS, 'n'), REMEMBERED + 1);
    b.wait(MS);
    b.poll();
    assert!(b.table.forgot(b.now));
    // a late answer to the ninth can't be taken for one of these
    assert_eq!(b.send(TIMEOUT, 'a'), 128);
    assert_eq!(b.table.answer(REMEMBERED + 1), Answer::Unknown);
    assert_eq!(b.table.answer(128), Answer::For('a'));
    assert_eq!(b.send(TIMEOUT, 'b'), 129);
    assert_eq!(b.table.answer(129), Answer::For('b'));
    b.wait(LATE);
    assert_eq!(b.poll().1.len(), REMEMBERED as usize);
    assert!(!b.table.forgot(b.now));
    assert_eq!(b.send(TIMEOUT, 'c'), REMEMBERED + 2);
}

#[cfg(feature = "std")]
#[test]
fn a_pc_remembers_every_timeout() {
    let mut b = Bench::<Maps>::new(u32::MAX);
    time_out(&mut b, 127);
    assert!(!b.table.forgot(b.now));
    // all numbers of one byte are held back
    assert_eq!(b.send(TIMEOUT, 'a'), 128);
    assert_eq!(b.send(TIMEOUT, 'b'), 129);
    // the lowest free one, since it is the shortest
    b.table.answer(128);
    assert_eq!(b.send(TIMEOUT, 'c'), 128);
}

#[test]
fn a_full_table_of_firmware_gives_the_waiter_back() {
    let mut b = Bench::<Arrays<2>>::new(u32::MAX);
    b.send(TIMEOUT, 'a');
    b.send(TIMEOUT, 'b');
    assert_eq!(b.table.insert(b.now, 3, TIMEOUT, 'c'), Err('c'));
    // zero is no number of a request
    assert_eq!(b.table.insert(b.now, 0, TIMEOUT, 'z'), Err('z'));
    assert_eq!(b.table.answer(0), Answer::Unknown);
    // the same number again replaces who waited
    assert_eq!(b.table.insert(b.now, 2, TIMEOUT, 'd'), Ok(Some('b')));
    assert_eq!(b.table.answer(1), Answer::For('a'));
    assert_eq!(b.table.insert(b.now, 3, TIMEOUT, 'c'), Ok(None));
}

#[test]
fn numbers_stay_within_the_limit_of_the_link() {
    let mut numbers = SeqNumbers::new();
    let taken: Vec<_> = (0..5).map(|_| numbers.take(3, |_| false)).collect();
    assert_eq!(taken, [1, 2, 3, 1, 2].map(Some));
    assert_eq!(numbers.take(3, |seq| seq != 1), Some(1));
    assert_eq!(numbers.take(3, |_| true), None);
    assert_eq!(numbers.take_large(3, |_| false), None);

    let mut numbers = SeqNumbers::new();
    let mut used = HashSet::new();
    for expected in 1..=130 {
        assert_eq!(numbers.take(130, |seq| used.contains(&seq)), Some(expected));
        used.insert(expected);
    }
    assert_eq!(numbers.take(130, |seq| used.contains(&seq)), None);
    used.remove(&129);
    assert_eq!(numbers.take(130, |seq| used.contains(&seq)), Some(129));

    let mut numbers = SeqNumbers::starting_at(127);
    assert_eq!(numbers.take(129, |_| false), Some(127));
    assert_eq!(numbers.take(129, |seq| seq < 128), Some(128));
    let large: Vec<_> = (0..3).map(|_| numbers.take_large(129, |_| false)).collect();
    assert_eq!(large, [128, 129, 128].map(Some));
}
