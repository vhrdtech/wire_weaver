use std::time::Duration;

use ww_can_sim::{BitRate, Bus, ErrorState, Event, Fault, Field, Frame};

use crate::{attach, classic_bus, errors, frame, observer, payloads, sent};

#[tokio::test(start_paused = true)]
async fn an_error_frame_makes_the_sender_repeat() {
    for field in [Field::Control, Field::Data, Field::Crc, Field::Eof] {
        let bus = classic_bus();
        let (sender, receiver) = (attach(&bus), observer(&bus));
        bus.inject(Fault::Error(field));
        sender.send(frame(0x123, &[1])).await.unwrap();
        bus.wait_idle().await;
        assert_eq!(payloads(&receiver), [[1]], "{field:?}");
        assert_eq!(bus.log()[0].event, Event::Error { field });
        assert_eq!(sender.error_counters(), (7, 0), "8 for the error, 1 off");
        assert_eq!(receiver.error_counters(), (0, 0), "1 for the error, 1 off");
        assert_eq!(
            (sender.stats().tx_errors, receiver.stats().rx_errors),
            (1, 1)
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_error_frame_takes_its_time() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), attach(&bus));
    bus.inject(Fault::Error(Field::Control));
    sender.send(frame(0x555, &[1, 2, 3])).await.unwrap();
    let at = receiver.recv().await.at;
    let log = bus.candump();
    let lines: Vec<&str> = log.lines().collect();
    // SOF, 11 identifier bits, RTR, IDE, r0, 4 DLC bits, and a stuff bit after the five zeros in them
    assert_eq!(
        lines[0],
        "(0000000000.000020) can0 20000088#0000000B00000000"
    );
    // error flags 12, delimiter 8, intermission 3
    let start = bus.log()[0].at + BitRate::M1.bits(12 + 8 + 3);
    let clean = {
        let bus = classic_bus();
        let (sender, receiver) = (attach(&bus), attach(&bus));
        sender.send(frame(0x555, &[1, 2, 3])).await.unwrap();
        receiver.recv().await.at
    };
    assert_eq!(at, start + clean);
}

#[tokio::test(start_paused = true)]
async fn an_error_in_the_last_bit_delivers_twice() {
    let bus = classic_bus();
    let (sender, receiver, missed) = (attach(&bus), observer(&bus), observer(&bus));
    bus.inject(Fault::LastEofBit {
        missed_by: vec![missed.key()],
    });
    sender.send(frame(0x123, &[1])).await.unwrap();
    sender.send(frame(0x123, &[2])).await.unwrap();
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), [[1], [1], [2]]);
    assert_eq!(payloads(&missed), [[1], [2]]);
    assert_eq!(sender.stats().sent, 2, "the sender knows of two frames");
    assert_eq!(sent(&bus).len(), 3, "the log has each one on the wire");
}

#[tokio::test(start_paused = true)]
async fn an_error_active_receiver_destroys_the_frame_for_all() {
    let bus = classic_bus();
    let (sender, good, bad) = (attach(&bus), observer(&bus), observer(&bus));
    bus.inject(Fault::ReceiverError(bad.key()));
    sender.send(frame(0x123, &[1])).await.unwrap();
    bus.wait_idle().await;
    assert_eq!(payloads(&good), [[1]]);
    assert_eq!(payloads(&bad), [[1]]);
    assert_eq!(errors(&bus), 1);
    assert_eq!(
        bad.error_counters().1,
        8,
        "the one that reports it pays more"
    );
}

#[tokio::test(start_paused = true)]
async fn an_error_passive_receiver_misses_the_frame_alone() {
    let bus = classic_bus();
    let (sender, good, bad) = (attach(&bus), observer(&bus), observer(&bus));
    let faulty = bad.key();
    bus.set_faults(move |_| Some(Fault::ReceiverError(faulty)));
    // the errors of the first frame make the node error passive, and then the frame gets through
    sender.send(frame(0x123, &[1])).await.unwrap();
    bus.wait_idle().await;
    assert_eq!(bad.error_state(), ErrorState::Passive);
    assert_eq!(payloads(&good), [[1]]);
    assert_eq!(payloads(&bad), Vec::<Vec<u8>>::new());

    bus.clear_faults();
    sender.send(frame(0x123, &[2])).await.unwrap();
    bus.wait_idle().await;
    assert_eq!(payloads(&bad), [[2]]);
    assert_eq!(bad.error_state(), ErrorState::Active);
}

#[tokio::test(start_paused = true)]
async fn one_receiver_can_lose_a_frame() {
    let bus = classic_bus();
    let (sender, good, full) = (attach(&bus), observer(&bus), observer(&bus));
    bus.inject(Fault::Overrun(full.key()));
    sender.send(frame(0x123, &[1])).await.unwrap();
    sender.send(frame(0x123, &[2])).await.unwrap();
    bus.wait_idle().await;
    assert_eq!(payloads(&good), [[1], [2]]);
    assert_eq!(payloads(&full), [[2]]);
    assert_eq!(full.stats().rx_lost, 1);
    assert_eq!(errors(&bus), 0);
}

#[tokio::test(start_paused = true)]
async fn a_hook_sees_every_transmission() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), observer(&bus));
    bus.set_faults(|attempt| {
        let second = attempt.frame.data() == [2];
        (second && attempt.retries < 3).then_some(Fault::Error(Field::Crc))
    });
    for byte in 1..=3 {
        sender.send(frame(0x123, &[byte])).await.unwrap();
    }
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), [[1], [2], [3]]);
    assert_eq!(errors(&bus), 3);
}

#[tokio::test(start_paused = true)]
async fn different_frames_with_one_identifier_destroy_each_other() {
    let bus = classic_bus();
    let (a, b, receiver) = (attach(&bus), attach(&bus), observer(&bus));
    a.try_send(frame(0x123, &[0xf0])).unwrap();
    b.try_send(frame(0x123, &[0xff])).unwrap();
    bus.wait_idle().await;
    // 16 errors make both error passive. From then on the node with the recessive bit gives up without an error
    // frame, and the other one gets through
    assert_eq!(payloads(&receiver), [[0xf0], [0xff]]);
    assert_eq!(errors(&bus), 16);
    let first = bus.log()[0].event;
    assert_eq!(first, Event::Error { field: Field::Data });
}

#[tokio::test(start_paused = true)]
async fn equal_frames_of_two_nodes_are_one_on_the_wire() {
    let bus = classic_bus();
    let (a, b, receiver) = (attach(&bus), attach(&bus), observer(&bus));
    a.try_send(frame(0x123, &[1])).unwrap();
    b.try_send(frame(0x123, &[1])).unwrap();
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), [[1]]);
    assert_eq!((a.stats().sent, b.stats().sent), (1, 1));
}

/// Two busy nodes under random-looking faults
async fn noisy_run() -> (String, Duration) {
    let bus = classic_bus();
    let (a, b, receiver) = (attach(&bus), attach(&bus), observer(&bus));
    let keys = [a.key(), b.key(), receiver.key()];
    let mut state = 1u32;
    bus.set_faults(move |_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        match state >> 28 {
            0 => Some(Fault::Error(Field::Data)),
            1 => Some(Fault::LastEofBit { missed_by: vec![] }),
            2 => Some(Fault::ReceiverError(keys[(state >> 20) as usize % 3])),
            _ => None,
        }
    });
    let send_all = |node: ww_can_sim::Node, id: u16| async move {
        for byte in 0..100 {
            node.send(frame(id, &[byte])).await.unwrap();
        }
        node.flush().await;
    };
    let tasks = [
        tokio::spawn(send_all(a.clone(), 0x100)),
        tokio::spawn(send_all(b.clone(), 0x200)),
    ];
    for task in tasks {
        task.await.unwrap();
    }
    bus.wait_idle().await;
    let mut from_b: Vec<u8> = std::iter::from_fn(|| receiver.try_recv())
        .filter(|r| r.frame.id() == crate::standard(0x200))
        .map(|r| r.frame.data()[0])
        .collect();
    assert!(from_b.len() > 100, "some frames come twice");
    from_b.dedup();
    let all: Vec<u8> = (0..100).collect();
    assert_eq!(
        from_b, all,
        "no frame is lost, and repeated ones follow each other"
    );
    (bus.candump(), bus.now())
}

#[tokio::test(start_paused = true)]
async fn every_run_is_the_same() {
    assert_eq!(noisy_run().await, noisy_run().await);
}

#[tokio::test(start_paused = true)]
#[should_panic(expected = "the bus stopped")]
async fn a_panicking_hook_fails_the_test_instead_of_hanging_it() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), attach(&bus));
    bus.set_faults(|_| panic!("a failed assertion in the hook"));
    sender.send(frame(1, &[])).await.unwrap();
    receiver.recv().await;
}

#[tokio::test(start_paused = true)]
async fn an_error_passive_sender_shows_it_in_fd_frames() {
    let bus = Bus::new(ww_can_sim::BusConfig::fd(BitRate::M1, BitRate::M2));
    let (sender, receiver) = (attach(&bus), attach(&bus));
    for _ in 0..16 {
        bus.inject(Fault::Error(Field::Data));
    }
    let frame = Frame::fd(crate::standard(1), &[1], true).unwrap();
    sender.send(frame).await.unwrap();
    assert!(receiver.recv().await.sender_passive);
    assert!(bus.candump().ends_with(" can0 001##301\n"));
}
