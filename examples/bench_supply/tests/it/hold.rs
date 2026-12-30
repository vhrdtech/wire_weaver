//! A hold on a channel of the bench supply (SRV-118): what its output does when the program that holds it hangs, goes
//! away, ends its hold or leaves the output on. On tokio's paused clock.

use std::time::Duration;

use bench_supply::BenchSupply;
use tokio::time::{sleep, timeout};
use wire_weaver_client::Error;
use ww_client_server::hold::HoldEnd;

use crate::{hold_example, with_holds_device as with_device};

/// The author's hold time of a channel.
const HOLD_TIME: Duration = Duration::from_secs(2);

async fn is_on(device: &BenchSupply) -> bool {
    device.channel(0).read_output_on().read().await.unwrap()
}

/// Waits until channel 0 is off. The limit is on the paused clock and shorter than the hold time.
async fn goes_off(device: &BenchSupply) {
    let off = async {
        while is_on(device).await {
            sleep(Duration::from_millis(1)).await;
        }
    };
    timeout(HOLD_TIME / 2, off).await.expect("switched off");
}

#[tokio::test(start_paused = true)]
async fn a_fed_hold_keeps_the_output_on() {
    with_device("bench_supply/hold_fed", |b| async move {
        let _hold = hold_example::switch_on(&b).await.unwrap();
        for _ in 0..5 {
            sleep(HOLD_TIME).await;
            assert!(is_on(&b).await);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_hangs_loses_the_output() {
    with_device("bench_supply/hold_hangs", |b| async move {
        let channel = b.channel(0);
        let voltage = bench_supply_api::Voltage::bounded(5_000);
        let current = bench_supply_api::Current::bounded(1_000);
        channel.write_voltage_limit(voltage).write().await.unwrap();
        channel.write_current_limit(current).write().await.unwrap();
        // nobody feeds it: the program hangs from here on
        let hold = channel.hold("hangs").take().await.unwrap();
        channel.set_output(true).call().await.unwrap();
        sleep(HOLD_TIME / 2).await;
        assert!(is_on(&b).await, "within the hold time");
        sleep(HOLD_TIME).await;
        assert!(!is_on(&b).await);
        // only the declared value is written, the limits stay
        assert_eq!(channel.read_voltage_limit().read().await.unwrap(), voltage);

        let refused = channel.write_output_on(true).write().await;
        assert!(matches!(refused, Err(Error::HoldLost(_))), "{refused:?}");
        assert!(!is_on(&b).await, "nothing turns on again by itself");
        drop(hold);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hold_dropped_is_a_host_lost() {
    with_device("bench_supply/hold_dropped", |b| async move {
        let hold = hold_example::switch_on(&b).await.unwrap();
        drop(hold);
        goes_off(&b).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hold_closed_switches_off() {
    with_device("bench_supply/hold_closed", |b| async move {
        let hold = hold_example::switch_on(&b).await.unwrap();
        hold.end(HoldEnd::Closed).send().await.unwrap();
        goes_off(&b).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_hold_left_keeps_the_output_on() {
    with_device("bench_supply/hold_left", |b| async move {
        let hold = hold_example::switch_on(&b).await.unwrap();
        hold.end(HoldEnd::Leave).send().await.unwrap();
        sleep(HOLD_TIME * 5).await;
        assert!(is_on(&b).await);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_without_a_hold_leaves_the_output_on() {
    with_device("bench_supply/hold_none", |b| async move {
        let hold = hold_example::switch_on(&b).await.unwrap();
        hold.end(HoldEnd::Closed).send().await.unwrap();
        goes_off(&b).await;
        b.channel(0).write_output_on(true).write().await.unwrap();
        sleep(HOLD_TIME * 5).await;
        assert!(is_on(&b).await);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_other_channel_is_not_touched() {
    with_device("bench_supply/hold_other", |b| async move {
        let other = b.channel(1);
        let voltage = bench_supply_api::Voltage::bounded(1_000);
        let current = bench_supply_api::Current::bounded(1_000);
        other.write_voltage_limit(voltage).write().await.unwrap();
        other.write_current_limit(current).write().await.unwrap();
        other.set_output(true).call().await.unwrap();
        let hold = hold_example::switch_on(&b).await.unwrap();
        drop(hold);
        goes_off(&b).await;
        assert!(other.read_output_on().read().await.unwrap());
    })
    .await;
}

/// The loop of the example outlives several hold times, and says what it measures.
#[tokio::test(start_paused = true)]
async fn a_program_feeds_from_its_own_loop() {
    with_device("bench_supply/hold_soak", |b| async move {
        let mut out = Vec::new();
        hold_example::soak(&b, 12, &mut out).await.unwrap();
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 12);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_output_property_refuses_as_the_call_does() {
    with_device("bench_supply/output_property", |b| async move {
        let refused = b.channel(0).write_output_on(true).write().await;
        let refused = refused.expect_err("no voltage set");
        assert!(refused.common().is_some(), "{refused:?}");
        assert!(!is_on(&b).await);
    })
    .await;
}
