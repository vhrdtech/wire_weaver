//! A channel of the bench supply armed by a program (SRV-122): what its output does when the program hangs, goes away,
//! disarms or leaves the output on. The counterpart of [hold](crate::hold). On tokio's paused clock.

use std::time::Duration;

use bench_supply::BenchSupply;
use bench_supply_api::{Current, Voltage};
use tokio::time::{sleep, timeout};
use wire_weaver_client::{ArmingLoss, Error};
use ww_arming::{ArmState, End, Ended};

use crate::{arm_example, with_device, with_holds_device};

/// The author's time of a channel.
const ARM_TIME: Duration = Duration::from_secs(2);

async fn is_on(device: &BenchSupply) -> bool {
    device.channel(0).read_output_on().read().await.unwrap()
}

/// Waits until channel 0 is off. The limit is on the paused clock and shorter than the arm time.
async fn goes_off(device: &BenchSupply) {
    let off = async {
        while is_on(device).await {
            sleep(Duration::from_millis(1)).await;
        }
    };
    timeout(ARM_TIME / 2, off).await.expect("switched off");
}

async fn set_limits(device: &BenchSupply) {
    let channel = device.channel(0);
    let voltage = Voltage::bounded(5_000);
    let current = Current::bounded(1_000);
    channel.write_voltage_limit(voltage).write().await.unwrap();
    channel.write_current_limit(current).write().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_pinged_channel_keeps_the_output_on() {
    with_device("bench_supply/arm_pinged", |b| async move {
        let _armed = arm_example::switch_on(&b).await.unwrap();
        for _ in 0..5 {
            sleep(ARM_TIME).await;
            assert!(is_on(&b).await);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_hangs_loses_the_output() {
    with_device("bench_supply/arm_hangs", |b| async move {
        set_limits(&b).await;
        let channel = b.channel(0);
        // nobody pings: the program hangs from here on
        let armed = channel.arm("hangs").send().await.unwrap();
        channel.set_output(true).call().await.unwrap();
        sleep(ARM_TIME / 2).await;
        assert!(is_on(&b).await, "within the arm time");
        sleep(ARM_TIME).await;
        assert!(!is_on(&b).await);
        // only the declared value is written, the limits stay
        let voltage = channel.read_voltage_limit().read().await.unwrap();
        assert_eq!(voltage, Voltage::bounded(5_000));
        let state = channel.arming().read_state().read().await.unwrap();
        assert!(
            matches!(state, ArmState::Ended { end, .. } if end.why == Ended::TimeOver),
            "{state:?}"
        );

        let refused = channel.write_output_on(true).write().await;
        match refused {
            Err(Error::ArmingLost(lost)) => assert!(
                matches!(lost.why(), ArmingLoss::Silent { .. } | ArmingLoss::Ended(_)),
                "{lost:?}"
            ),
            other => panic!("{other:?}"),
        }
        assert!(!is_on(&b).await, "nothing turns on again by itself");
        drop(armed);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_dropped_handle_is_a_program_lost() {
    with_device("bench_supply/arm_dropped", |b| async move {
        let armed = arm_example::switch_on(&b).await.unwrap();
        drop(armed);
        goes_off(&b).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_disarmed_channel_switches_off() {
    with_device("bench_supply/arm_closed", |b| async move {
        let armed = arm_example::switch_on(&b).await.unwrap();
        armed.disarm(End::Closed).send().await.unwrap();
        goes_off(&b).await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_channel_left_keeps_the_output_on() {
    with_device("bench_supply/arm_left", |b| async move {
        let armed = arm_example::switch_on(&b).await.unwrap();
        armed.disarm(End::Leave).send().await.unwrap();
        sleep(ARM_TIME * 5).await;
        assert!(is_on(&b).await);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_does_not_arm_leaves_the_output_on() {
    with_device("bench_supply/arm_none", |b| async move {
        let armed = arm_example::switch_on(&b).await.unwrap();
        armed.disarm(End::Closed).send().await.unwrap();
        goes_off(&b).await;
        b.channel(0).write_output_on(true).write().await.unwrap();
        sleep(ARM_TIME * 5).await;
        assert!(is_on(&b).await);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn arming_one_channel_does_not_touch_the_other() {
    with_device("bench_supply/arm_other", |b| async move {
        let other = b.channel(1);
        // its load of 2 Ω draws 500 mA
        let voltage = Voltage::bounded(1_000);
        other.write_voltage_limit(voltage).write().await.unwrap();
        let current = Current::bounded(1_000);
        other.write_current_limit(current).write().await.unwrap();
        other.set_output(true).call().await.unwrap();
        let armed = arm_example::switch_on(&b).await.unwrap();
        drop(armed);
        goes_off(&b).await;
        assert!(other.read_output_on().read().await.unwrap());
    })
    .await;
}

/// The loop of the example outlives several arm times, and says what it measures.
#[tokio::test(start_paused = true)]
async fn a_program_pings_from_its_own_loop() {
    with_device("bench_supply/arm_soak", |b| async move {
        let mut out = Vec::new();
        arm_example::soak(&b, 12, &mut out).await.unwrap();
        assert_eq!(String::from_utf8(out).unwrap().lines().count(), 12);
        goes_off(&b).await;
    })
    .await;
}

/// A device answers one of the two ways.
#[tokio::test(start_paused = true)]
async fn a_hold_is_refused_by_a_device_that_is_armed() {
    with_device("bench_supply/arm_no_hold", |b| async move {
        let taken = b.channel(0).hold("older").take().await;
        assert!(taken.is_err(), "{taken:?}");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn arming_is_refused_by_a_device_that_serves_holds() {
    with_holds_device("bench_supply/arm_on_holds", |b| async move {
        let armed = b.channel(0).arm("newer").send().await;
        assert!(armed.is_err(), "{armed:?}");
    })
    .await;
}
