//! A call dropped or leaked at each point where it can wait.

use std::time::Duration;

use board_peers_api::Reading;
use wire_weaver::prelude::*;
use ww_device::client::Peer;

use crate::line::{Called, Slots, connect};
use board_sim::tasks::{SimClock, Task};

#[derive(Copy, Clone, Debug, PartialEq)]
enum How {
    Drop,
    Leak,
}

/// Polls `call` and the world in turn, `steps` polls in all; time passes when both wait. Says whether the call was done
/// before.
fn step<T>(called: &mut Called<'_>, call: &mut Task<'_, T>, steps: usize) -> bool {
    let mut left = steps;
    while left > 0 && call.result.is_none() {
        let polled = [call.step(), left > 1 && called.world.step()];
        left = left.saturating_sub(polled.into_iter().filter(|&is| is).count());
        if polled == [false; 2] {
            if left == 1 && called.world.step() {
                break;
            }
            assert!(called.world.clock.step(u64::MAX), "it waits for good");
        }
    }
    call.result.is_some()
}

/// Gives a call up after each number of polls, until one is done by then. The only slot has to be free afterwards,
/// and the next call has to get its own answer.
fn give_up_at_each_step(how: How) {
    let mut steps = 0;
    loop {
        let clock = SimClock::default();
        let peer: Slots<1> = Peer::with_clock(clock.clone());
        let mut called = connect(&peer, &clock);
        let other = called.other;
        let text = String::from("first");
        let mut first = Task::new(other.greet(MaxLen::new_unchecked(&text)).call());
        let is_done = step(&mut called, &mut first, steps);
        match how {
            How::Drop => drop(first),
            How::Leak if is_done => drop(first),
            How::Leak => {
                first.forget();
                // nobody says that it was given up: its slot is free once its time is over, or its answer's
                called.world.pass(Duration::from_millis(11_100));
            }
        }
        drop(text);

        let next = other.greet(MaxLen::new_unchecked("next")).call();
        let reply = called.world.run(next);
        let reply = reply.unwrap_or_else(|e| panic!("{how:?} after {steps} polls: {e:?}"));
        assert_eq!(*reply.get().unwrap(), "next from 7", "after {steps} polls");
        drop(reply);
        called.world.pass(Duration::from_millis(20));
        let free = other.measure(Reading::new(3)).try_call();
        assert_eq!(called.world.run(free), Ok(Reading::new(3)));
        if is_done {
            assert!(steps > 8, "it waited at several points: {steps}");
            return;
        }
        steps += 1;
    }
}

#[test]
fn a_call_dropped_at_each_await_point() {
    give_up_at_each_step(How::Drop);
}

#[test]
fn a_call_leaked_at_each_await_point() {
    give_up_at_each_step(How::Leak);
}

#[test]
fn a_call_dropped_before_it_was_sent_never_is() {
    let clock = SimClock::default();
    let peer: Slots<2> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let mut call = Task::new(called.other.later(Reading::new(1)).call());
    call.step();
    drop(call);
    called.world.pass(Duration::from_millis(50));
    assert!(called.later.try_take().is_none());
}

#[test]
fn the_answer_to_a_dropped_call_reaches_no_other() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let mut calls = [Task::new(called.other.later(Reading::new(1)).call())];
    called.world.settle_with(&mut calls);
    let first = called.later.try_take().expect("sent");
    drop(calls);
    let mut calls = [Task::new(called.other.later(Reading::new(2)).call())];
    called.world.settle_with(&mut calls);
    let second = called.later.try_take().expect("the slot is free at once");
    called.answers.push(first);
    called.world.settle_with(&mut calls);
    assert!(calls[0].result.is_none(), "that answer isn't its own");
    called.answers.push(second);
    let [call] = calls;
    assert_eq!(called.world.finish(call), Ok(Reading::new(2)));
}
