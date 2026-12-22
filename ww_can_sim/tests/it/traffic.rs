use std::time::Duration;

use ww_can_sim::{
    BitRate, Bus, BusConfig, FD_LEN_MAX, Filter, Frame, FrameError, Id, NodeConfig, SendError,
};

use crate::{attach, classic_bus, extended, frame, observer, payloads, sent, standard};

const fn micros(micros: u64) -> Duration {
    Duration::from_micros(micros)
}

#[tokio::test(start_paused = true)]
async fn frames_follow_each_other_after_their_bits_and_the_intermission() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), attach(&bus));
    // 124 bits with the stuff bits of a frame of zeros
    for _ in 0..2 {
        sender.send(frame(0, &[0; 8])).await.unwrap();
    }
    assert_eq!(receiver.recv().await.at, micros(124));
    assert_eq!(receiver.recv().await.at, micros(124 + 3 + 124));
    assert_eq!(
        bus.now(),
        micros(124 + 3 + 124),
        "the clock is at the last frame"
    );
}

#[tokio::test(start_paused = true)]
async fn an_answer_goes_out_the_moment_the_bus_is_free() {
    let bus = classic_bus();
    let (host, device) = (attach(&bus), attach(&bus));
    tokio::spawn(async move {
        loop {
            let request = device.recv().await;
            device.send(request.frame).await.unwrap();
        }
    });
    host.send(frame(0x123, &[1, 2, 3])).await.unwrap();
    assert_eq!(host.recv().await.at, micros(72 + 3 + 72));
}

#[tokio::test(start_paused = true)]
async fn the_lowest_identifier_wins() {
    let bus = classic_bus();
    let (a, b, c) = (attach(&bus), attach(&bus), attach(&bus));
    let observer = observer(&bus);
    // with the same first 11 bits a standard frame goes before an extended one
    let extended_frame = Frame::classic(extended(0x100 << 18), &[2]).unwrap();
    a.try_send(frame(0x101, &[3])).unwrap();
    b.try_send(extended_frame).unwrap();
    c.try_send(frame(0x100, &[1])).unwrap();
    bus.wait_idle().await;
    assert_eq!(payloads(&observer), [[1], [2], [3]]);
    assert_eq!(
        (a.stats().arbitration_lost, b.stats().arbitration_lost),
        (2, 1)
    );
}

#[tokio::test(start_paused = true)]
async fn a_more_urgent_frame_waits_for_the_one_on_the_wire() {
    let bus = classic_bus();
    let (slow, urgent) = (attach(&bus), attach(&bus));
    slow.send(frame(0x700, &[1; 8])).await.unwrap();
    slow.send(frame(0x700, &[2; 8])).await.unwrap();
    bus.sleep(micros(1)).await;
    urgent.send(frame(0, &[0; 8])).await.unwrap();
    bus.wait_idle().await;
    assert_eq!(
        sent(&bus),
        [(slow.key(), 1), (urgent.key(), 0), (slow.key(), 2)]
    );
}

#[tokio::test(start_paused = true)]
async fn sleep_is_exact_on_a_busy_and_on_an_idle_bus() {
    let bus = classic_bus();
    bus.sleep(Duration::from_nanos(1_500_001)).await;
    assert_eq!(bus.now(), Duration::from_nanos(1_500_001));
    let (sender, _receiver) = (attach(&bus), attach(&bus));
    sender.send(frame(0x123, &[1; 8])).await.unwrap();
    bus.sleep(Duration::from_nanos(10_250)).await;
    assert_eq!(bus.now(), Duration::from_nanos(1_510_251));
    // a wait given up leaves nothing behind that moves the clock
    let given_up = tokio::time::timeout(Duration::from_millis(1), bus.sleep(micros(1 << 40)));
    given_up.await.unwrap_err();
    let before = bus.now();
    for _ in 0..1000 {
        tokio::task::yield_now().await;
    }
    assert_eq!(bus.now(), before);
}

#[tokio::test(start_paused = true)]
async fn timers_of_other_tasks_fire_on_time_under_traffic() {
    let bus = classic_bus();
    // nobody acknowledges, so the bus is never idle
    let lone = attach(&bus);
    lone.send(frame(0x123, &[1])).await.unwrap();
    for tick in 1..=20 {
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(bus.now(), Duration::from_millis(tick));
    }
    assert!(lone.stats().tx_errors > 100);
}

#[tokio::test(start_paused = true)]
async fn fd_frames_take_their_payload_at_the_data_rate() {
    let time_of = async |rate_switch| {
        let bus = Bus::new(BusConfig::fd(BitRate::M1, BitRate::M8));
        let (sender, receiver) = (attach(&bus), attach(&bus));
        let payload: [u8; FD_LEN_MAX] = std::array::from_fn(|i| i as u8);
        let frame = Frame::fd(standard(0x123), &payload, rate_switch).unwrap();
        sender.send(frame).await.unwrap();
        let received = receiver.recv().await;
        assert_eq!(received.frame, frame);
        received.at
    };
    let (slow, fast) = (time_of(false).await, time_of(true).await);
    assert!(slow > micros(570) && slow < micros(700), "{slow:?}");
    assert!(fast > micros(95) && fast < micros(120), "{fast:?}");
}

#[test]
fn frames_have_only_lengths_a_dlc_stands_for() {
    let id = standard(1);
    assert_eq!(
        Frame::classic(id, &[0; 9]),
        Err(FrameError::TooLong { len: 9, max: 8 })
    );
    assert_eq!(
        Frame::fd(id, &[0; 65], false),
        Err(FrameError::TooLong { len: 65, max: 64 })
    );
    assert_eq!(
        Frame::fd(id, &[0; 13], false),
        Err(FrameError::NoDlc { len: 13 })
    );
    assert!(Frame::fd(id, &[0; 12], false).is_ok());
    assert_eq!(Id::standard(0x800), None);
    assert_eq!(Id::extended(0x2000_0000), None);
}

#[tokio::test(start_paused = true)]
async fn a_classic_bus_takes_no_fd_frame() {
    let bus = classic_bus();
    let node = attach(&bus);
    let frame = Frame::fd(standard(1), &[], false).unwrap();
    assert_eq!(node.try_send(frame), Err(SendError::ClassicBus));
    assert_eq!(node.send(frame).await, Err(SendError::ClassicBus));
}

#[tokio::test(start_paused = true)]
async fn filters_choose_what_reaches_the_fifo() {
    let bus = classic_bus();
    let sender = observer(&bus);
    let filtered = bus.attach(NodeConfig {
        filters: vec![
            Filter::new(standard(0x120), 0x7f0),
            Filter::new(extended(5), 0xff),
        ],
        ..NodeConfig::default()
    });
    for frame in [
        frame(0x12f, &[1]),
        frame(0x130, &[2]),
        frame(0x005, &[3]),
        Frame::classic(extended(0x1234_5605), &[4]).unwrap(),
    ] {
        sender.send(frame).await.unwrap();
    }
    bus.wait_idle().await;
    assert_eq!(payloads(&filtered), [[1], [4]]);
    assert_eq!(filtered.stats().rx_lost, 0);
}

#[tokio::test(start_paused = true)]
async fn the_log_reads_like_candump() {
    let bus = Bus::new(BusConfig {
        interface: "vcan7".to_owned(),
        ..BusConfig::fd(BitRate::M1, BitRate::M8)
    });
    let (sender, _receiver) = (attach(&bus), attach(&bus));
    let send = async |frame: Result<Frame, FrameError>| {
        sender.send(frame.unwrap()).await.unwrap();
        sender.flush().await;
    };
    send(Frame::classic(standard(0x12), &[0xab, 1])).await;
    send(Frame::classic(extended(0x1f33_4455), &[0x11, 0x22])).await;
    send(Frame::fd(standard(0x7ff), &[1], false)).await;
    send(Frame::fd(extended(1), &[], true)).await;
    let log = bus.candump();
    let frames: Vec<&str> = log.lines().map(|line| &line[20..]).collect();
    assert_eq!(
        frames,
        [
            "vcan7 012#AB01",
            "vcan7 1F334455#1122",
            "vcan7 7FF##001",
            "vcan7 00000001##1",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_log_keeps_the_newest_entries() {
    let bus = Bus::new(BusConfig {
        log_len_max: 2,
        ..BusConfig::classic(BitRate::M1)
    });
    let (sender, _receiver) = (attach(&bus), observer(&bus));
    for byte in 0..5 {
        sender.send(frame(1, &[byte])).await.unwrap();
    }
    bus.wait_idle().await;
    assert_eq!(sent(&bus), [(sender.key(), 3), (sender.key(), 4)]);
}

#[tokio::test(start_paused = true)]
async fn a_bus_can_follow_another() {
    for _ in 0..2 {
        let bus = classic_bus();
        let (sender, receiver) = (attach(&bus), attach(&bus));
        sender.send(frame(0x123, &[1, 2, 3])).await.unwrap();
        assert_eq!(receiver.recv().await.at, micros(72));
    }
}

#[tokio::test]
#[should_panic(expected = "time is not frozen")]
async fn a_running_clock_is_refused() {
    classic_bus();
}

/// The driver doesn't step through a quiet hour, and tokio's timers in it still end on time.
#[tokio::test(start_paused = true)]
async fn a_quiet_hour_passes_at_once_and_skips_no_timer() {
    let bus = classic_bus();
    let start = tokio::time::Instant::now();
    let timers = async {
        let mut ended = Vec::new();
        for millis in [7, 1_000, 3_599_999] {
            tokio::time::sleep_until(start + Duration::from_millis(millis)).await;
            ended.push(start.elapsed().as_millis());
        }
        ended
    };
    let hour = Duration::from_secs(3600) + Duration::from_nanos(1);
    let ((), ended) = tokio::join!(bus.sleep(hour), timers);
    assert_eq!(bus.now(), hour);
    assert_eq!(ended, [7, 1_000, 3_599_999]);
}
