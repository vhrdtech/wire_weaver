//! The link under the calls: packets lost, devices of other versions, disconnects and connecting again.

use std::time::Duration;

use embedded_client_api::{BLOCK_LEN_MAX, BOARD_WIRE_VERSION};
use tests_common::blocking_line::Reply;
use wire_weaver::prelude::*;
use wire_weaver::ww_version::WireVersion;
use ww_device::client::blocking::Clock;
use ww_device::client::{CallError, DisconnectCause};
use ww_device::{DownReason, LinkEvent};
use ww_link::DisconnectReason;
use ww_si::Bytes;

use crate::board::embedded::{MainMcu, link_config};
use crate::board::{Memory, connect, token, world, world_of};

/// Drops the packet number `lost` of those sent from now on, counted from 0.
fn lose(lost: usize) -> impl FnMut(&mut Vec<u8>) -> bool {
    let mut packets = 0..;
    move |_| packets.next() != Some(lost)
}

#[test]
fn a_lost_packet_of_a_request_or_an_answer_costs_only_that_call() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    let block = [0x5a; BLOCK_LEN_MAX];
    let data = || MaxLen::new(RefVec::new_bytes(&block)).unwrap();

    // every packet of the request: the first, one in the middle, the last
    for lost in 0..4 {
        world.device().to_device.set_noise(lose(lost));
        assert_eq!(
            main.store(Bytes::new(0), data()).blocking_call(),
            Err(CallError::Timeout),
            "packet {lost} of the request is lost"
        );
        assert_eq!(
            main.store(Bytes::new(0), data()).blocking_call(),
            Ok(Bytes::new(200)),
            "after packet {lost} of the request before was lost"
        );
    }
    world.device().to_device.set_noise(|_| true);

    for lost in 0..4 {
        world.device().to_host.set_noise(lose(lost));
        assert_eq!(
            main.load().blocking_call(),
            Err(CallError::Timeout),
            "packet {lost} of the answer is lost"
        );
        let loaded = main.load().blocking_call().unwrap();
        assert_eq!(loaded.data.as_slice(), block);
    }
}

#[test]
fn a_device_of_another_wire_line_is_refused_with_both_versions() {
    let theirs = WireVersion::new(2, 0);
    let (world, mut memory) = (world_of(theirs), Memory::new());
    let mut main = MainMcu::new(world.line(), world.clone(), link_config(token), &mut memory);
    let refused = CallError::Incompatible {
        ours: BOARD_WIRE_VERSION,
        theirs: Some(theirs),
    };
    assert_eq!(main.link().reconnect(), Err(refused));
    assert!(!main.link().is_connected());
    assert_eq!(main.ping().blocking_call(), Err(CallError::NotConnected));
    world.pass(Duration::from_millis(1));
    assert!(world.device().requests.is_empty());
    assert!(!world.device().links.contains(&LinkEvent::Up));
}

#[test]
fn an_older_device_of_the_same_line_connects_and_is_not_asked_for_what_it_lacks() {
    let (world, mut memory) = (world_of(WireVersion::new(1, 0)), Memory::new());
    let mut main = connect(&world, &mut memory);

    assert_eq!(
        main.self_test().blocking_call(),
        Err(CallError::NotInRevision {
            since: WireVersion::new(1, 1)
        })
    );
    assert!(world.device().requests.is_empty());
    assert_eq!(main.ping().blocking_call(), Ok(()));
}

#[test]
fn a_newer_device_of_the_same_line_connects() {
    let (world, mut memory) = (world_of(WireVersion::new(1, 7)), Memory::new());
    let mut main = connect(&world, &mut memory);
    assert_eq!(main.self_test().blocking_call(), Ok(true));
}

#[test]
fn a_call_fails_when_the_device_disconnects_and_works_after_connecting_again() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    assert_eq!(main.ping().blocking_call(), Ok(()));

    // it goes out with what the call receives first
    world.device().disconnect(DisconnectReason::RequestByUser);
    let cause = DisconnectCause::Device(DisconnectReason::RequestByUser);
    assert_eq!(
        main.ping().blocking_call(),
        Err(CallError::Disconnected(cause))
    );
    assert_eq!(main.ping().blocking_call(), Err(CallError::NotConnected));
    assert_eq!(world.device().requests.len(), 1, "nothing is sent again");

    main.link().reconnect().unwrap();
    assert_eq!(main.ping().blocking_call(), Ok(()));
}

#[test]
fn the_client_disconnects_and_connects_again() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    main.link().disconnect();
    assert_eq!(main.ping().blocking_call(), Err(CallError::NotConnected));
    world.pass(Duration::from_millis(1));
    assert_eq!(
        world.device().links,
        [
            LinkEvent::Up,
            LinkEvent::Down(DownReason::Disconnect(DisconnectReason::RequestByUser)),
        ]
    );

    for _ in 0..3 {
        main.link().reconnect().unwrap();
        assert_eq!(main.ping().blocking_call(), Ok(()));
    }
}

#[test]
fn a_link_set_up_again_does_not_take_answers_of_the_one_before() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    world.set_replies([Reply::After(Duration::from_millis(1002))]);
    assert_eq!(main.ping().blocking_call(), Err(CallError::Timeout));

    main.link().reconnect().unwrap();
    world.set_replies([Reply::After(Duration::from_millis(10))]);
    let name = MaxLen::new("again").unwrap();
    assert_eq!(*main.greet(name).blocking_call().unwrap(), "hello again");
}

#[test]
fn a_line_that_fails_ends_the_call() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    world.device().to_device.cut(true);
    let line = CallError::Disconnected(DisconnectCause::Line);
    assert_eq!(main.ping().blocking_call(), Err(line));
    assert_eq!(main.ping().blocking_call(), Err(CallError::NotConnected));

    world.device().to_device.cut(false);
    main.link().reconnect().unwrap();
    assert_eq!(main.ping().blocking_call(), Ok(()));
}

#[test]
fn a_device_that_is_off_is_noticed() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    world.device().is_on = false;

    // longer than the peer timeout
    world.pass(Duration::from_secs(11));
    let silent = CallError::Disconnected(DisconnectCause::Silent);
    assert_eq!(main.link().poll(), Err(silent));
    assert_eq!(main.link().poll(), Err(CallError::NotConnected));

    let start = world.now();
    assert_eq!(main.link().reconnect(), Err(CallError::Timeout));
    let took = world.now().as_micros() - start.as_micros();
    assert!((1_000_000..1_002_000).contains(&took), "{took} us");

    world.device().is_on = true;
    main.link().reconnect().unwrap();
    assert_eq!(main.ping().blocking_call(), Ok(()));
}

#[test]
fn polling_keeps_the_link_alive_between_calls() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    for _ in 0..20 {
        world.pass(Duration::from_secs(2));
        main.link().poll().unwrap();
    }
    assert_eq!(main.ping().blocking_call(), Ok(()));
    assert_eq!(world.device().links, [LinkEvent::Up]);
}
