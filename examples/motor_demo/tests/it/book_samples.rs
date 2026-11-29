//! What the book's chapter on every sample shows: two values of the 1 kHz `control` level observed in `Samples`
//! mode, every sample arriving in batches, and the figure of samples taken against updates sent.

use std::fmt::Write as _;
use std::time::Duration;

use book_outputs::svg::Svg;
use motor_demo::client::api_client::motor_demo_api_motor_demo::motor_demo_api_control::ControlObserve;
use motor_demo::device::Options;
use motor_demo::stats::{Level, control_present, property_update_len};
use wire_weaver_client::observe::samples;
use ww_si::Second;
use ww_si::ww_numeric::NumericValue;

use crate::{in_process, with_device};

fn us(t: Option<Second>) -> u64 {
    match t.map(|t| t.value) {
        Some(NumericValue::U64(us)) => us,
        Some(NumericValue::U32(us)) => u64::from(us),
        other => panic!("the demo stamps samples in µs, not {other:?}"),
    }
}

/// One update: the device times of its samples, and its bytes.
struct Batch {
    times_us: Vec<u64>,
    bytes: usize,
}

/// Device time the book's window starts at: the controller has calibrated and the motor turns.
const FROM_US: u64 = 600_000;
/// Length of the window the figure shows.
const WINDOW_US: u64 = 60_000;

#[tokio::test(start_paused = true)]
async fn book_output_samples() {
    with_device(
        in_process("motor_demo/book_samples"),
        Options::default(),
        |client| async move {
            // --8<-- [start:subscribe]
            let max_age = Duration::from_millis(20);
            let mut control = client
                .control()
                .observe(
                    ControlObserve::default()
                        .speed(samples(max_age))
                        .torque(samples(max_age)),
                )
                .subscribe()
                .await
                .expect("observes control");
            // --8<-- [end:subscribe]
            let mut out = String::new();
            let mut batches = vec![];
            let mut printed = false;
            loop {
                // --8<-- [start:recv]
                let o = control.recv().await.expect("an update");
                let times = o.sample_times.as_deref();
                let speed = match o.value.speed.clone() {
                    Some(batched) => batched
                        .into_samples(o.t, times)
                        .expect("one time per sample"),
                    None => vec![],
                };
                // --8<-- [end:recv]
                let Some((_, Some(last))) = speed.last() else {
                    continue;
                };
                let last = us(Some(*last));
                if last < FROM_US {
                    continue;
                }
                if last >= FROM_US + WINDOW_US {
                    break;
                }
                let c = control_present(&o.value, times);
                let bytes =
                    property_update_len(Level::Control, o.t.as_ref(), times, o.missed, &c.data);
                if !printed {
                    printed = true;
                    writeln!(
                        out,
                        "one update: {} samples of speed, {} B",
                        speed.len(),
                        bytes
                    )
                    .expect("writes");
                    for (value, t) in speed.iter().take(4) {
                        writeln!(out, "  {:>8.3} ms  {value}", us(*t) as f64 / 1e3)
                            .expect("writes");
                    }
                    writeln!(out, "  ...").expect("writes");
                }
                batches.push(Batch {
                    times_us: speed.iter().map(|(_, t)| us(*t)).collect(),
                    bytes,
                });
            }
            let samples: usize = batches.iter().map(|b| b.times_us.len()).sum();
            let bytes: usize = batches.iter().map(|b| b.bytes).sum();
            writeln!(
                out,
                "{} ms: {} updates, {samples} samples of each value, {bytes} B",
                WINDOW_US / 1_000,
                batches.len(),
            )
            .expect("writes");
            book_outputs::check("motor_demo/samples.txt", &out);
            book_outputs::check("motor_demo/batched.svg", &figure(&batches));
        },
    )
    .await;
}

/// Samples taken in the top lane, one dot each, and the updates that carried them in the bottom lane: a bar at the
/// time of its last sample, as high as its bytes, joined to the samples it carried.
fn figure(batches: &[Batch]) -> String {
    const LEFT: f64 = 150.0;
    const RIGHT: f64 = 700.0;
    const SAMPLES_Y: f64 = 70.0;
    const UPDATES_Y: f64 = 190.0;
    const BAR_MAX: f64 = 60.0;
    let x =
        |t_us: u64| LEFT + t_us.saturating_sub(FROM_US) as f64 / WINDOW_US as f64 * (RIGHT - LEFT);
    let first = batches
        .iter()
        .flat_map(|b| b.times_us.first())
        .min()
        .copied()
        .unwrap_or(FROM_US);
    let max_bytes = batches.iter().map(|b| b.bytes).max().unwrap_or(1) as f64;
    let mut svg = Svg::new(
        740.0,
        250.0,
        "Every sample of the speed, taken once a millisecond, in the top lane, and the updates that carried them in \
         the bottom lane. The samples of 20 ms go out together in one update, so the host receives one update for \
         about twenty samples.",
    );
    svg.text((20.0, SAMPLES_Y + 4.0), "start", "strong", "Samples taken");
    svg.text((20.0, UPDATES_Y + 4.0), "start", "strong", "Updates sent");
    svg.line((LEFT, SAMPLES_Y), (RIGHT, SAMPLES_Y), "thin dash");
    svg.line((LEFT, UPDATES_Y), (RIGHT, UPDATES_Y), "thin");
    for (i, b) in batches.iter().enumerate() {
        let class = if i % 2 == 0 { "blue" } else { "amber" };
        for t in b.times_us.iter().filter(|t| **t >= first) {
            svg.circle((x(*t), SAMPLES_Y), 2.5, class);
        }
        let (Some(start), Some(end)) = (b.times_us.first(), b.times_us.last()) else {
            continue;
        };
        let h = b.bytes as f64 / max_bytes * BAR_MAX;
        svg.path(
            &format!(
                "M{:.1} {:.1} L{:.1} {:.1} L{:.1} {:.1}",
                x(*start.max(&first)),
                SAMPLES_Y + 8.0,
                x(*end),
                SAMPLES_Y + 8.0,
                x(*end),
                UPDATES_Y - h - 4.0
            ),
            "thin",
        );
        svg.rect((x(*end) - 4.0, UPDATES_Y - h), (8.0, h), 1.0, class);
        svg.text(
            (x(*end), UPDATES_Y + 18.0),
            "middle",
            "soft small",
            &format!("{} B", b.bytes),
        );
    }
    for ms in (0..=60).step_by(20) {
        let t = FROM_US + ms * 1_000;
        svg.text((x(t), 238.0), "middle", "soft small", &format!("{ms} ms"));
    }
    svg.finish()
}
