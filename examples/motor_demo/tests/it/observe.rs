//! The demo device observed through the generated client: each tier at its own rate, the budget, simulated time
//! faster and slower than real time, every sample in batches, UDP.
//!
//! Rates and budgets are per second of device (simulated) time, which is what periods and budgets are in.

use std::time::Duration;

use motor_demo::client::MotorDemo;
use motor_demo::device::{self, Medium, Options};
use motor_demo::stats::{Level, Stats, find};
use motor_demo_api::{ControlMode, InjectFault, Leg};
use wire_weaver_client::observe::{on_change, periodic, samples};
use ww_si::{Ampere, Index};

use crate::{count, in_process, observe_window, request, subscribe, whole_level, with_device};

const MS: Duration = Duration::from_millis(1);

/// Values of `name` per second of device time, over a window of `seconds`.
fn rate(stats: &Stats, name: &str, seconds: f64) -> f64 {
    let p = find(name).expect("a property");
    let count = stats.levels[&p.level]
        .props
        .get(&p.index)
        .map_or(0, |s| s.count);
    count as f64 / seconds
}

#[tokio::test(start_paused = true)]
async fn each_tier_at_its_rate() {
    with_device(
        in_process("motor_demo/tiers"),
        Options::default(),
        |client| async move {
            let requests = [
                request(&["i_d", "i_q", "phase"], periodic(MS), Some(100_000)),
                whole_level(Level::Control, periodic(10 * MS), Some(100_000)),
                // both change 50 times a second, and are sent each time
                request(&["time", "tachometer_abs"], on_change(MS), None),
            ];
            let (session, stats) = observe_window(&client, &requests, 500, 1_500, 1.0).await;
            assert_eq!(session.granted[&Level::Foc].budget, 100_000);
            assert_eq!(
                session.granted[&Level::Telemetry].budget,
                device::LIMITS.default_budget
            );
            for (name, hz) in [
                ("i_q", 1_000.0),
                ("phase", 1_000.0),
                ("speed_electrical", 100.0),
                ("torque", 100.0),
                ("time", 50.0),
            ] {
                let r = rate(&stats, name, 1.0);
                assert!((r - hz).abs() <= 0.02 * hz, "{name}: {r} Hz, expected {hz}");
            }
            assert_eq!(rate(&stats, "i_a", 1.0), 0.0);
            assert_eq!(stats.levels[&Level::Foc].missed, 0);
            // 18 values in one update instead of 18 events
            let control = &stats.levels[&Level::Control];
            assert!(
                (control.bytes as f64) < 0.75 * control.stream_data_bytes() as f64,
                "{control:?}"
            );
        },
    )
    .await;
}

/// A budget below what the asked rates take: the device sends what fits and counts the rest as missed.
#[tokio::test(start_paused = true)]
async fn budget_limits_the_rate() {
    with_device(
        in_process("motor_demo/budget"),
        Options::default(),
        |client| async move {
            let requests = [whole_level(Level::Foc, periodic(MS), Some(20_000))];
            let (_session, stats) = observe_window(&client, &requests, 500, 1_500, 1.0).await;
            let foc = &stats.levels[&Level::Foc];
            // 21 values every millisecond would be about 150 kB/s
            assert!((18_000..=22_000).contains(&foc.bytes), "{} B/s", foc.bytes);
            assert!(foc.missed > 0, "{foc:?}");
        },
    )
    .await;
}

/// Simulated time ten times slower: periods are in device time, so the 25 kHz tier can be watched at every PWM
/// period.
#[tokio::test(start_paused = true)]
async fn slow_motion() {
    let opts = Options {
        time_scale: 0.1,
        ..Options::default()
    };
    with_device(in_process("motor_demo/slow"), opts, |client| async move {
        let every_period = periodic(Duration::from_micros(40));
        let requests = [request(&["i_q", "i_d"], every_period, Some(1_000_000))];
        let (_session, stats) = observe_window(&client, &requests, 200, 300, 0.1).await;
        let r = rate(&stats, "i_q", 0.1);
        assert!((r - 25_000.0).abs() <= 500.0, "{r} Hz");
    })
    .await;
}

/// Faster than real time: the device's clock runs ahead, and a 10 ms period still comes every 10 ms of device time.
#[tokio::test(start_paused = true)]
async fn fast_forward() {
    let opts = Options {
        time_scale: 5.0,
        ..Options::default()
    };
    with_device(in_process("motor_demo/fast"), opts, |client| async move {
        let requests = [request(&["speed_electrical"], periodic(10 * MS), None)];
        let (_session, stats) = observe_window(&client, &requests, 1_000, 2_000, 5.0).await;
        let r = rate(&stats, "speed_electrical", 1.0);
        assert!((r - 100.0).abs() <= 2.0, "{r} Hz");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn over_simulated_udp() {
    let medium = Medium::SimulatedUdp("motor_demo/udp".to_owned());
    with_device(medium, Options::default(), |client| async move {
        let requests = [
            whole_level(Level::Foc, periodic(5 * MS), Some(50_000)),
            whole_level(Level::Control, periodic(10 * MS), Some(50_000)),
        ];
        let (_session, stats) = observe_window(&client, &requests, 500, 1_500, 1.0).await;
        let r = rate(&stats, "v_bus", 1.0);
        assert!((r - 200.0).abs() <= 4.0, "{r} Hz");
        let r = rate(&stats, "speed", 1.0);
        assert!((r - 100.0).abs() <= 2.0, "{r} Hz");
        // the profile runs: the motor turns
        let erpm: f32 = stats.levels[&Level::Control].props[&5]
            .last
            .parse()
            .expect("a number");
        assert!(erpm.abs() > 1_000.0, "{erpm}");
    })
    .await;
}

/// Over a UDP socket, the device in a thread of its own as `motor_demo device` runs it.
#[tokio::test]
async fn over_a_udp_socket() {
    let medium = Medium::Udp("127.0.0.1:0".parse().expect("an address"));
    let dev = device::spawn(&medium, Options::default()).expect("binds");
    let addr = dev.udp_addr.expect("a bound port");
    let client = MotorDemo::config(|c| c.udp_addr(addr.to_string()))
        .connect()
        .await
        .expect("connects");
    let mode = client.control().read_mode().read().await.expect("reads");
    assert!(
        matches!(mode, ControlMode::Off | ControlMode::Speed),
        "{mode:?}"
    );
}

/// A fault injected by a host reaches the controller, and the shaft's readings change with it.
#[tokio::test(start_paused = true)]
async fn a_host_injects_a_fault() {
    with_device(
        in_process("motor_demo/fault"),
        Options::default(),
        |client| async move {
            let session = subscribe(&client, &[request(&["i_a"], periodic(10 * MS), None)])
                .await
                .expect("observes");
            let fault = InjectFault::CurrentOffset {
                phase: Index::<Leg, _, _>::try_new(0).expect("a phase"),
                offset: Ampere::from_f32(30.0),
            };
            client.sim().inject(fault).call().await.expect("injects");
            let stats = count(&session, 500, 600, 1.0).await;
            let i_a: f32 = stats.levels[&Level::Foc].props[&0]
                .last
                .parse()
                .expect("a number");
            assert!(i_a > 5.0, "{i_a}");
        },
    )
    .await;
}

/// `Samples` mode (API-39) on a `+batched` property: every PWM period's sample reaches the host, in batches instead
/// of one update per sample, each sample once and in order.
#[tokio::test(start_paused = true)]
async fn samples_mode_gets_every_sample() {
    with_device(
        in_process("motor_demo/samples"),
        Options::default(),
        |client| async move {
            let session = subscribe(
                &client,
                &[request(&["i_q"], samples(20 * MS), Some(200_000))],
            )
            .await
            .expect("observes");
            tokio::time::sleep(100 * MS).await;
            session.take();
            tokio::time::sleep(500 * MS).await;
            let stats = session.take();
            let foc = &stats.levels[&Level::Foc];
            let i_q = &foc.props[&find("i_q").expect("a property").index];
            assert_eq!(i_q.out_of_order, 0, "a sample out of order: {i_q:?}");
            assert_eq!(foc.missed, 0, "{foc:?}");
            let (first, last) = (
                i_q.first_t.expect("a sample arrived"),
                i_q.last_t.expect("a sample arrived"),
            );
            // one sample per 40 µs PWM period from the first to the last
            assert_eq!(i_q.count, (last - first) / 40 + 1, "{i_q:?}");
            assert!(i_q.count > 10_000, "{i_q:?}");
            // batched: far fewer updates than samples
            assert!(foc.updates * 16 < i_q.count, "{} updates", foc.updates);
        },
    )
    .await;
}
