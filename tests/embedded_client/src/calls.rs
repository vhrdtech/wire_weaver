//! What a call sends, returns and fails with.

use std::time::Duration;

use embedded_client_api::{BLOCK_LEN_MAX, Brightness, InputId, LimitError, MeasureError, Voltage};
use tests_common::blocking_line::Reply;
use wire_weaver::prelude::*;
use ww_client_server::ErrorKindDiscriminants;
use ww_device::client::CallError;
use ww_device::client::blocking::{Buffers, Clock};
use ww_si::{Bytes, Millis};

use crate::board::{Memory, connect, embedded, token, world};

#[test]
fn a_call_returns_what_the_device_answers() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    main.ping().blocking_call().unwrap();
    let name = MaxLen::new("boot").unwrap();
    assert_eq!(*main.greet(name).blocking_call().unwrap(), "hello boot");
    assert_eq!(
        main.measure(InputId(0)).blocking_call(),
        Ok(Voltage::new(1234))
    );
    assert_eq!(main.self_test().blocking_call(), Ok(true));
}

#[test]
fn properties_are_read_written_and_committed() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    assert_eq!(*main.read_label().blocking_call().unwrap(), "main");
    let label = MaxLen::new("pump").unwrap();
    main.write_label(label).blocking_call().unwrap();
    assert_eq!(*main.read_label().blocking_call().unwrap(), "pump");

    assert_eq!(
        main.read_uptime().blocking_call(),
        Ok(Millis::new(86_400_000))
    );
    main.write_brightness(Brightness::bounded(9))
        .blocking_call()
        .unwrap();
    assert_eq!(world.device().backend.brightness, Brightness::bounded(9));

    main.write_ramp(Millis::new(20)).blocking_call().unwrap();
    assert_eq!(world.device().backend.ramp, Millis::new(0), "staged");
    main.commit_staged().blocking_call().unwrap();
    assert_eq!(world.device().backend.ramp, Millis::new(20));
}

#[test]
fn sub_levels_and_arrays_are_reached_through_their_own_clients() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    main.channel(1)
        .write_output(Voltage::new(1800))
        .blocking_call()
        .unwrap();
    assert_eq!(
        main.channel(0).read_output().blocking_call(),
        Ok(Voltage::new(0))
    );
    assert_eq!(
        main.channel(1).read_output().blocking_call(),
        Ok(Voltage::new(1800))
    );

    let armed = main.channel(1).alarm().arm(Voltage::new(2000));
    assert_eq!(armed.blocking_call(), Ok(Voltage::new(0)));
    let armed = main.channel(1).alarm().arm(Voltage::new(2100));
    assert_eq!(armed.blocking_call(), Ok(Voltage::new(2000)));

    // the answer borrows the client, not the sub-level's client that is gone
    let name = main.channel(1).name().blocking_call().unwrap();
    assert_eq!(*name, "OUT B");

    main.channel_valid_indices().blocking_call().unwrap();
}

#[test]
fn messages_longer_than_a_packet_go_both_ways() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    let block: Vec<u8> = (0..BLOCK_LEN_MAX).map(|i| i as u8).collect();
    let data = MaxLen::new(RefVec::new_bytes(&block)).unwrap();
    assert_eq!(
        main.store(Bytes::new(0x0800_0000), data).blocking_call(),
        Ok(Bytes::new(200))
    );
    let loaded = main.load().blocking_call().unwrap();
    assert_eq!(loaded.offset, Bytes::new(0x0800_0000));
    assert_eq!(loaded.data.as_slice(), block);
}

#[test]
fn errors_are_the_methods_own_or_common_ones() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    assert_eq!(
        main.measure(InputId(7)).blocking_call(),
        Err(CallError::Api(MeasureError::NoInput))
    );
    let in_use = CommonError::InUse {
        by: Detail::text("ADC1"),
    };
    assert_eq!(
        main.measure(InputId(1)).blocking_call(),
        Err(CallError::Common(in_use))
    );
    assert_eq!(
        main.calibrate().blocking_call(),
        Err(CallError::Common(CommonError::Busy))
    );
    assert_eq!(
        main.write_limit(Voltage::new(6000)).blocking_call(),
        Err(CallError::Api(LimitError::TooHigh))
    );
    assert_eq!(main.read_limit().blocking_call(), Ok(Voltage::new(3300)));
}

#[test]
fn a_request_the_generated_code_refuses_says_why() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);

    let refused = main.channel(5).read_output().blocking_call();
    assert!(
        matches!(&refused, Err(CallError::Refused(r)) if r.is(ErrorKindDiscriminants::BadIndex)),
        "{refused:?}"
    );
}

#[test]
fn a_request_longer_than_the_buffers_is_not_sent() {
    let (world, mut memory) = (world(), Buffers::<128>::new());
    let mut main = embedded::MainMcu::connect(
        world.line(),
        world.clone(),
        embedded::link_config(token),
        &mut memory,
    )
    .unwrap();

    let block = [7; BLOCK_LEN_MAX];
    let data = || MaxLen::new(RefVec::new_bytes(&block)).unwrap();
    assert_eq!(
        main.store(Bytes::new(0), data()).blocking_call(),
        Err(CallError::TooLong {
            len: None,
            max: Bytes::new(128)
        })
    );
    assert!(world.device().requests.is_empty());
    assert_eq!(main.ping().blocking_call(), Ok(()));
}

#[test]
fn a_call_ends_at_its_timeout_and_the_late_answer_is_dropped() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    world.set_replies([Reply::After(Duration::from_millis(70))]);

    let start = world.now();
    let measured = main
        .measure(InputId(0))
        .with_timeout(Millis::new(50))
        .blocking_call();
    assert_eq!(measured, Err(CallError::Timeout));
    let took = world.now().as_micros() - start.as_micros();
    assert!((50_000..51_000).contains(&took), "{took} us");

    // the late answer arrives while the next call waits, and is not taken for its own
    world.pass(Duration::from_millis(19));
    world.set_replies([Reply::After(Duration::from_millis(10))]);
    let name = MaxLen::new("again").unwrap();
    assert_eq!(*main.greet(name).blocking_call().unwrap(), "hello again");
    assert_eq!(main.link().unwaited(), 1);
}

#[test]
fn a_call_waits_for_a_second_unless_told_otherwise() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    world.set_replies([Reply::After(Duration::from_millis(990)), Reply::Never]);

    assert_eq!(main.ping().blocking_call(), Ok(()));
    let start = world.now();
    assert_eq!(main.ping().blocking_call(), Err(CallError::Timeout));
    let took = world.now().as_micros() - start.as_micros();
    assert!((1_000_000..1_001_000).contains(&took), "{took} us");
}

#[test]
fn a_queued_request_waits_longer_than_the_timeout() {
    let (world, mut memory) = (world(), Memory::new());
    let mut main = connect(&world, &mut memory);
    world.set_replies([Reply::Queued(Duration::from_millis(300))]);

    let measured = main
        .measure(InputId(0))
        .with_timeout(Millis::new(50))
        .blocking_call();
    assert_eq!(measured, Ok(Voltage::new(1234)));
}
