//! Calls, their slots and their time.

use board_peers_api::{BoardId, MeasureError, NODE_WIRE_VERSION, Reading};
use wire_weaver::prelude::*;
use ww_device::Clock;
use ww_device::client::{CallError, Peer};
use ww_si::Millis;

use crate::board::small_client::{self, Small};
use crate::board::{Board, Other};
use crate::line::{Slots, both_ways, connect, start_with};
use board_sim::tasks::{SimClock, Task, World};

fn volts(milli: u16) -> Reading {
    Reading::new(milli)
}

#[test]
fn every_kind_of_call() {
    let clock = SimClock::default();
    let peer: Slots<2> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    called.world.run(async {
        assert_eq!(other.whoami().call().await, Ok(BoardId(7)));
        assert_eq!(other.measure(volts(12)).call().await, Ok(volts(12)));
        let too_high = other.measure(volts(6000)).call().await;
        assert_eq!(too_high, Err(CallError::Api(MeasureError::TooHigh)));
        let busy = other.measure(volts(0)).call().await;
        assert_eq!(busy, Err(CallError::Common(CommonError::Busy)));

        let name = String::from("ann");
        let reply = other
            .greet(MaxLen::new_unchecked(&name))
            .call()
            .await
            .unwrap();
        drop(name);
        assert_eq!(*reply.get().unwrap(), "ann from 7");
        drop(reply);

        let block = [0x5a; 100];
        let data = MaxLen::new_unchecked(RefVec::new_bytes(&block));
        let reply = other.echo(data).call().await.unwrap();
        assert_eq!(reply.get().unwrap().as_slice(), &block);
        drop(reply);

        assert_eq!(other.write_limit(volts(1500)).call().await, Ok(()));
        assert_eq!(other.read_limit().call().await, Ok(volts(1500)));
        let name = other.channel(1).name().call().await.unwrap();
        assert_eq!(*name.get().unwrap(), "OUT B");
        assert!(other.self_test().call().await.unwrap());
    });
}

#[test]
fn a_call_can_be_awaited_in_any_task() {
    fn is_send(_: &impl Send) {}
    let peer: Slots<1> = Peer::with_clock(SimClock::default());
    let other = Other::new(&peer);
    is_send(&other.measure(volts(1)).call());
    is_send(&other.greet(MaxLen::new_unchecked("a")).call());
    is_send(&other.connected());
}

#[test]
fn answers_in_another_order_reach_their_calls() {
    let clock = SimClock::default();
    let peer: Slots<4> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    let mut calls: Vec<_> = (1..=4)
        .map(|n| Task::new(other.later(volts(n)).call()))
        .collect();
    called.world.settle_with(&mut calls);
    let mut asked: Vec<_> = std::iter::from_fn(|| called.later.try_take()).collect();
    assert_eq!(asked.len(), 4, "all are in flight at once");
    asked.reverse();
    for (reply_to, at) in asked {
        called.answers.push((reply_to, volts(at.get() * 100)));
    }
    for (n, call) in (1..).zip(calls) {
        assert_eq!(called.world.finish(call), Ok(volts(n * 100)));
    }
}

#[test]
fn a_call_without_a_slot_fails_or_waits() {
    let clock = SimClock::default();
    let peer: Slots<2> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    let mut taken: Vec<_> = (1..=2)
        .map(|n| Task::new(other.later(volts(n)).call()))
        .collect();
    called.world.settle_with(&mut taken);

    let refused = called.world.run(other.whoami().try_call());
    assert_eq!(refused, Err(CallError::NoFreeSlot));
    let short = other.whoami().with_timeout(Millis::new(20));
    assert_eq!(called.world.run(short.call()), Err(CallError::Timeout));

    // more tasks wait than the pool remembers wakers of
    let mut waiting: Vec<_> = (0..6).map(|_| Task::new(other.whoami().call())).collect();
    called.world.settle_with(&mut waiting);
    assert!(waiting.iter().all(|call| call.result.is_none()));
    called.answers.push(called.later.try_take().unwrap());
    let first = taken.remove(0);
    assert_eq!(called.world.finish(first), Ok(volts(1)));
    let results = called.world.finish_all(waiting);
    assert_eq!(results, [const { Ok(BoardId(7)) }; 6]);
}

/// A task that calls again as soon as it is answered leaves the slot to one that waits already.
#[test]
fn a_slot_goes_to_who_waited_for_it() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    let count = [const { std::cell::Cell::new(0) }; 4];
    let mut tasks: Vec<_> = count
        .iter()
        .map(|count| {
            Task::new(async move {
                loop {
                    other.whoami().call().await.expect("in time");
                    count.set(count.get() + 1);
                }
            })
        })
        .collect();
    let until = clock.now().as_micros() + 100_000;
    called.world.settle_with::<()>(&mut tasks);
    while clock.step(until) {
        called.world.settle_with(&mut tasks);
    }
    assert_eq!(count.each_ref().map(|count| count.get()), [25; 4]);
}

#[test]
fn a_borrowed_answer_keeps_its_slot() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    let greet = other.greet(MaxLen::new_unchecked("bob")).call();
    let reply = called.world.run(greet).unwrap();
    let refused = called.world.run(other.whoami().try_call());
    assert_eq!(refused, Err(CallError::NoFreeSlot));
    assert_eq!(*reply.get().unwrap(), "bob from 7");
    drop(reply);
    assert_eq!(called.world.run(other.whoami().try_call()), Ok(BoardId(7)));
}

#[test]
fn a_late_answer_is_dropped() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    called.line.hold();
    let slow = other.measure(volts(1)).with_timeout(Millis::new(50));
    assert_eq!(called.world.run(slow.call()), Err(CallError::Timeout));
    called.line.let_go();
    assert_eq!(
        called.world.run(other.measure(volts(2)).call()),
        Ok(volts(2))
    );
    assert_eq!(called.unwaited.get(), 1);
}

#[test]
fn more_timeouts_than_numbers_held_back() {
    let clock = SimClock::default();
    let peer: Slots<2> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    for n in 1..=20 {
        let call = other.later(volts(n)).with_timeout(Millis::new(5));
        assert_eq!(called.world.run(call.call()), Err(CallError::Timeout));
    }
    while let Some(question) = called.later.try_take() {
        called.answers.push(question);
    }
    for n in 100..300 {
        assert_eq!(
            called.world.run(other.measure(volts(n)).call()),
            Ok(volts(n))
        );
    }
}

#[test]
fn a_call_ends_in_time_when_the_loop_is_stuck() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    // only the call is polled from here on
    let mut alone = World::new(&clock);
    for _ in 0..2 {
        let result = alone.run(called.other.whoami().call());
        assert_eq!(result, Err(CallError::Timeout));
    }
    assert_eq!(
        called.world.run(called.other.whoami().call()),
        Ok(BoardId(7))
    );
}

/// A call to the other board from within a handler.
struct Inside(Other<'static, SimClock>, std::rc::Rc<std::cell::Cell<bool>>);

impl crate::board::AskInside for Inside {
    fn ask(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {
            let call = self.0.measure(volts(1)).with_timeout(Millis::new(100));
            assert_eq!(call.call().await, Err(CallError::Timeout));
            self.1.set(true);
        })
    }
}

#[test]
fn a_call_awaited_in_a_handler_ends_with_a_timeout() {
    let clock = SimClock::default();
    let peers: [&'static Slots<2>; 2] =
        std::array::from_fn(|_| &*Box::leak(Box::new(Peer::with_clock(clock.clone()))));
    let mut world = World::new(&clock);
    let has_asked = std::rc::Rc::new(std::cell::Cell::new(false));
    let mut boards = [Board::new(1), Board::new(2)];
    boards[1].on_whoami = Some(Box::new(Inside(Other::new(peers[1]), has_asked.clone())));
    both_ways(&mut world, peers, boards);
    let [to_second, to_first] = peers.map(Other::new);
    world.run(async {
        to_second.connected().await;
        to_first.connected().await;
        assert_eq!(to_second.whoami().call().await, Ok(BoardId(2)));
        assert!(has_asked.get());
        // both ways work after it, on one line
        assert_eq!(to_first.whoami().call().await, Ok(BoardId(1)));
        assert_eq!(to_second.ask_other(volts(9)).call().await, Ok(volts(9)));
    });
}

#[test]
fn a_call_takes_the_accumulation_window_of_the_answer() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let start = clock.now().as_micros();
    assert_eq!(
        called.world.run(called.other.whoami().call()),
        Ok(BoardId(7))
    );
    assert_eq!(
        clock.now().as_micros() - start,
        1000,
        "a request goes out at once"
    );
}

#[test]
fn what_does_not_fit_a_slot() {
    let clock = SimClock::default();
    let peer: Peer<1, { small_client::SLOT_LEN }, _> = Peer::with_clock(clock.clone());
    let small = Small::new(&peer);
    let mut called = start_with(&peer, small, &clock, NODE_WIRE_VERSION);
    let other = called.other;
    called.world.run(async {
        other.connected().await;
        // an error stays an error, without its text
        let refused = other.measure(volts(4999)).call().await;
        let wrong_state = CommonError::WrongState {
            reason: Detail::text(""),
        };
        assert_eq!(refused, Err(CallError::Common(wrong_state)));

        let data = MaxLen::new_unchecked(RefVec::new_bytes(&[0; 100]));
        let request = other.echo(data).call().await.map(drop);
        assert!(
            matches!(request, Err(CallError::TooLong { .. })),
            "{request:?}"
        );
        let name = MaxLen::new_unchecked("abcdefghijk");
        // not `TooLong`, which says that nothing was sent
        let answer = other.greet(name).call().await.map(drop);
        assert_eq!(answer, Err(CallError::Malformed));
        assert_eq!(other.whoami().call().await, Ok(BoardId(7)));
    });
}
