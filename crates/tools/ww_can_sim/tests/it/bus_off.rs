use std::time::Duration;

use ww_can_sim::{
    BitRate, Bus, BusConfig, ErrorState, Event, Fault, Field, Frame, Id, NodeConfig, Recovery,
};

use crate::{attach, classic_bus, errors, frame, observer, payloads, sent};

/// 128 sequences of 11 recessive bits
const RECOVERY_BITS: u32 = 128 * 11;

#[tokio::test(start_paused = true)]
async fn thirty_two_errors_take_the_sender_off_the_bus_for_a_while() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), observer(&bus));
    for _ in 0..32 {
        bus.inject(Fault::Error(Field::Data));
    }
    sender.send(frame(0x123, &[1])).await.unwrap();
    sender.wait_error_state(ErrorState::Passive).await;
    assert_eq!(errors(&bus), 16);
    sender.wait_error_state(ErrorState::BusOff).await;
    assert_eq!(errors(&bus), 32);
    let off_at = bus.now();

    // the frame waits in its mailbox and goes out after the way back
    assert_eq!(receiver.recv().await.frame.data(), [1]);
    assert_eq!(sender.error_state(), ErrorState::Active);
    let log = bus.log();
    assert_eq!(log[32].event, Event::BusOff(sender.key()));
    assert_eq!(log[33].event, Event::Recovered(sender.key()));
    // the last error frame and its intermission, 23 bits, count as the first sequence
    let idle = BitRate::M1.bits(23 + RECOVERY_BITS - 11);
    assert_eq!(log[33].at, off_at + idle);
    let text = bus.candump();
    assert!(text.contains(" can0 20000040#0000000000000000\n"), "{text}");
    assert!(text.contains(" can0 20000100#0000000000000000\n"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn manual_recovery_waits_for_the_firmware() {
    let bus = classic_bus();
    let sender = bus.attach(NodeConfig {
        recovery: Recovery::Manual,
        ..NodeConfig::default()
    });
    let receiver = observer(&bus);
    sender.force_bus_off();
    sender.try_send(frame(0x123, &[1])).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(sender.error_state(), ErrorState::BusOff);
    assert_eq!(payloads(&receiver), Vec::<Vec<u8>>::new());

    sender.recover();
    let asked_at = bus.now();
    sender.wait_error_state(ErrorState::Active).await;
    assert_eq!(bus.now(), asked_at + BitRate::M1.bits(RECOVERY_BITS));
    assert_eq!(receiver.recv().await.frame.data(), [1]);
}

#[tokio::test(start_paused = true)]
async fn frames_of_others_count_towards_the_way_back() {
    let bus = classic_bus();
    let (off, sender) = (observer(&bus), attach(&bus));
    let _receiver = observer(&bus);
    off.force_bus_off();
    for _ in 0..200 {
        sender.send(frame(0, &[0; 8])).await.unwrap();
    }
    bus.wait_idle().await;
    // one sequence per frame on a bus without a pause
    assert_eq!(payloads(&off).len(), 200 - 128);
}

#[tokio::test(start_paused = true)]
async fn a_lone_node_repeats_without_end_but_stays_on_the_bus() {
    let bus = classic_bus();
    let lone = attach(&bus);
    lone.send(frame(0x123, &[1])).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(lone.error_state(), ErrorState::Passive);
    assert_eq!(lone.error_counters(), (128, 0));
    assert!(
        bus.candump()
            .lines()
            .all(|line| line.ends_with(" can0 200000A0#0000001900000000"))
    );

    // the first other node acknowledges it
    let late = observer(&bus);
    lone.flush().await;
    assert_eq!(payloads(&late), [[1]]);
    assert_eq!(lone.error_state(), ErrorState::Active);
}

#[tokio::test(start_paused = true)]
async fn an_error_passive_node_lets_others_go_first() {
    let bus = classic_bus();
    let (passive, other) = (attach(&bus), observer(&bus));
    for _ in 0..16 {
        bus.inject(Fault::Error(Field::Data));
    }
    passive.try_send(frame(1, &[1])).unwrap();
    passive.wait_error_state(ErrorState::Passive).await;
    other.try_send(frame(2, &[2])).unwrap();
    bus.wait_idle().await;
    // the higher identifier gets the bus, because the other node waits 8 more bits after its own transmission
    assert_eq!(sent(&bus), [(other.key(), 2), (passive.key(), 1)]);
}

/// The interrupt of a driver that takes back what waits, and a frame taken back while on the wire.
#[tokio::test(start_paused = true)]
async fn cancelled_frames_are_not_sent_later() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let host = bus.attach(NodeConfig::default());
    let node = bus.attach(NodeConfig {
        cancel_at_bus_off: true,
        ..NodeConfig::default()
    });
    let frame = |n: u8| Frame::classic(Id::standard(0x10).unwrap(), &[n]).unwrap();
    node.try_send(frame(1)).unwrap();
    node.try_send(frame(2)).unwrap();
    node.force_bus_off();
    assert_eq!((node.waiting(), node.bus_offs()), (0, 1));
    node.wait_error_state(ErrorState::Active).await;

    // on the wire when it is cancelled: the attempt fails, and the frame isn't repeated
    bus.inject(Fault::Error(Field::Data));
    node.try_send(frame(3)).unwrap();
    bus.sleep(Duration::from_micros(20)).await;
    assert_eq!(node.abort_pending(), 0);
    bus.wait_idle().await;
    assert_eq!(node.waiting(), 0);
    node.try_send(frame(4)).unwrap();
    assert_eq!(host.recv().await.frame.data(), [4]);
}

#[tokio::test(start_paused = true)]
async fn a_frame_cancelled_on_the_wire_does_not_survive_a_bus_off() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let host = bus.attach(NodeConfig::default());
    let node = bus.attach(NodeConfig::default());
    let frame = |n: u8| Frame::classic(Id::standard(0x10).unwrap(), &[n]).unwrap();
    node.try_send(frame(1)).unwrap();
    bus.sleep(Duration::from_micros(20)).await;
    assert_eq!(node.abort_pending(), 0);
    node.force_bus_off();
    assert_eq!(node.waiting(), 0);
    node.wait_error_state(ErrorState::Active).await;
    node.try_send(frame(2)).unwrap();
    assert_eq!(host.recv().await.frame.data(), [2]);
}
