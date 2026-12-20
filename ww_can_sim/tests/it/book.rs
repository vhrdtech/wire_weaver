//! The examples of `docs/transport/simulated_can.md`

use std::time::Duration;

use ww_can_sim::{Event, Fault};

// --8<-- [start:ping]
use ww_can_sim::{BitRate, Bus, BusConfig, Frame, Id, NodeConfig};

#[tokio::test(start_paused = true)]
async fn a_sensor_answers() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let host = bus.attach(NodeConfig::default());
    let sensor = bus.attach(NodeConfig::default());

    // the firmware under test
    tokio::spawn(async move {
        loop {
            let request = sensor.recv().await;
            sensor.send(request.frame).await.expect("a classic frame");
        }
    });

    let id = Id::standard(0x123).expect("fits 11 bits");
    let ping = Frame::classic(id, &[1, 2, 3]).expect("at most 8 bytes");
    host.send(ping).await.expect("a classic frame");
    assert_eq!(host.recv().await.frame, ping);
    // two frames of 72 bits, and 3 bits between them
    assert_eq!(bus.now(), Duration::from_micros(147));
}
// --8<-- [end:ping]

#[tokio::test(start_paused = true)]
async fn book_output_double_reception() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let host = bus.attach(NodeConfig::default());
    let sensor = bus.attach(NodeConfig::default());
    let id = Id::standard(0x123).expect("fits 11 bits");
    // --8<-- [start:twice]
    bus.inject(Fault::LastEofBit { missed_by: vec![] });
    for byte in [1, 2] {
        let frame = Frame::classic(id, &[byte]).expect("at most 8 bytes");
        host.send(frame).await.expect("a classic frame");
    }
    bus.wait_idle().await;
    let received: Vec<u8> = std::iter::from_fn(|| sensor.try_recv())
        .map(|received| received.frame.data()[0])
        .collect();
    assert_eq!(received, [1, 1, 2]);
    // --8<-- [end:twice]
    let is_error = |event: &Event| matches!(event, Event::Error { .. });
    assert_eq!(bus.log().iter().filter(|e| is_error(&e.event)).count(), 1);
    book_outputs::check("can_sim/twice.log", &bus.candump());
}

#[tokio::test(start_paused = true)]
async fn the_hook_of_the_page() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let host = bus.attach(NodeConfig::default());
    let sensor = bus.attach(NodeConfig::default());
    let id = Id::standard(0x123).expect("fits 11 bits");
    // --8<-- [start:hook]
    let unlucky = sensor.key();
    bus.set_faults(move |attempt| {
        // every 10th transmission, unless it repeats a failed one
        let hit = attempt.number % 10 == 9 && attempt.retries == 0;
        hit.then_some(Fault::ReceiverError(unlucky))
    });
    // --8<-- [end:hook]
    for byte in 0..20 {
        let frame = Frame::classic(id, &[byte]).expect("at most 8 bytes");
        host.send(frame).await.expect("a classic frame");
        assert_eq!(sensor.recv().await.frame, frame);
    }
    assert_eq!(sensor.stats().rx_errors, 2);
}
