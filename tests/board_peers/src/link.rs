//! Links that are lost, come back, or never come up.

use std::time::Duration;

use board_peers_api::{BoardId, Reading};
use wire_weaver::ww_version::WireVersion;
use ww_device::client::{CallError, Peer};

use crate::line::{Slots, connect, start};
use board_sim::tasks::{SimClock, Task};

#[test]
fn a_call_without_a_link_fails_at_once() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = start(&peer, &clock, board_peers_api::NODE_WIRE_VERSION);
    let mut call = Task::new(called.other.whoami().call());
    call.step();
    assert_eq!(call.result, Some(Err(CallError::NotConnected)));
    assert!(!called.other.link().is_connected());
    called.world.run(called.other.connected());
    assert!(called.other.link().is_connected());
}

#[test]
fn a_cut_line_ends_the_calls_and_connects_again() {
    let clock = SimClock::default();
    let peer: Slots<3> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    for round in 1..=3 {
        let mut calls: Vec<_> = (0..3)
            .map(|_| Task::new(other.later(Reading::new(round)).call()))
            .collect();
        called.world.settle_with(&mut calls);
        called.line.set_cut(true);
        called.world.settle_with(&mut calls);
        for call in calls {
            let result = call.result.expect("ends at once");
            assert!(
                matches!(result, Err(CallError::Disconnected(_))),
                "{result:?}"
            );
        }
        let refused = called.world.run(other.whoami().call());
        assert_eq!(refused, Err(CallError::NotConnected));

        called.line.set_cut(false);
        called.world.run(other.connected());
        assert_eq!(called.world.run(other.whoami().call()), Ok(BoardId(7)));
        for _ in 0..3 {
            called.later.try_take().expect("the call before the cut");
        }
        assert!(called.later.try_take().is_none(), "nothing is sent again");
    }
}

#[test]
fn a_silent_board_is_noticed_and_connected_again() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    called.world.pass(Duration::from_millis(60_000));
    assert!(other.link().is_connected(), "an idle link is kept up");

    called.line.set_lost(true);
    called.line.hold();
    called.world.pass(Duration::from_millis(60_000));
    assert!(!other.link().is_connected());
    called.line.set_lost(false);
    called.line.let_go();
    called.world.run(other.connected());
    assert_eq!(called.world.run(other.whoami().call()), Ok(BoardId(7)));
}

#[test]
fn a_board_of_another_wire_line_is_refused() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = start(&peer, &clock, WireVersion::new(2, 0));
    called.world.pass(Duration::from_millis(100));
    let refused = called.world.run(called.other.whoami().call());
    assert!(
        matches!(refused, Err(CallError::Incompatible { .. })),
        "{refused:?}"
    );
    assert!(called.other.link().check().is_err());
}

#[test]
fn an_item_the_board_does_not_have_yet() {
    let clock = SimClock::default();
    let peer: Slots<1> = Peer::with_clock(clock.clone());
    let mut called = start(&peer, &clock, WireVersion::new(1, 0));
    let other = called.other;
    called.world.run(other.connected());
    let refused = called.world.run(other.self_test().call());
    let since = WireVersion::new(1, 1);
    assert_eq!(refused, Err(CallError::NotInRevision { since }));
    assert_eq!(called.world.run(other.whoami().try_call()), Ok(BoardId(7)));
}

#[test]
fn the_calls_end_with_their_loop_and_another_can_take_over() {
    let clock = SimClock::default();
    let peer: Slots<2> = Peer::with_clock(clock.clone());
    let mut called = connect(&peer, &clock);
    let other = called.other;
    let mut calls = [Task::new(other.later(Reading::new(1)).call())];
    called.world.settle_with(&mut calls);
    drop(called);
    calls[0].step();
    assert!(matches!(
        calls[0].result,
        Some(Err(CallError::Disconnected(_)))
    ));
    let mut called = connect(&peer, &clock);
    assert_eq!(called.world.run(other.whoami().call()), Ok(BoardId(7)));
}
