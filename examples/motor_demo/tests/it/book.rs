//! What the book shows of the motor demo: the tables `motor_demo observe` prints and what observing costs, each
//! counted over a whole turn of the speed steps (2 s of device time) after the first half second.

use std::fmt::Write as _;
use std::time::Duration;

use motor_demo::device::Options;
use motor_demo::report::{self, Span};
use motor_demo::stats::{Level, LevelStats, property_update_len, stream_data_len};
use wire_weaver_client::observe::{on_change, periodic};
use ww_si::ww_numeric::NumericValue;
use ww_si::{Prefix, Second};

use crate::{in_process, observe_window, request, whole_level, with_device};

const MS: Duration = Duration::from_millis(1);

/// `motor_demo observe --compare` with its default modes.
#[tokio::test(start_paused = true)]
async fn book_output_observe_compare() {
    console::set_colors_enabled(false);
    let medium = in_process("motor_demo/book_compare");
    with_device(medium, Options::default(), |client| async move {
        let requests = [
            whole_level(Level::Foc, periodic(10 * MS), None),
            whole_level(Level::Control, periodic(10 * MS), None),
            whole_level(Level::Telemetry, on_change(MS), None),
        ];
        let (session, stats) = observe_window(&client, &requests, 500, 2_500, 1.0).await;
        let span = Span {
            elapsed_s: 2.5,
            counted_s: 2.0,
            time_scale: 1.0,
        };
        let mut out = Vec::new();
        report::granted(&mut out, &session, 1.0).expect("writes");
        report::levels(&mut out, &stats, &session, span, true).expect("writes");
        let text = String::from_utf8(out).expect("UTF-8");
        book_outputs::check(
            "motor_demo/observe_compare.txt",
            &format!("$ motor_demo observe --compare\n{text}"),
        );
    })
    .await;
}

const HEAD: &str = "| Case | Level | Updates/s | Values/s | Bytes/s | Bytes per update | As StreamData | Saving |\n\
                    |---|---|---|---|---|---|---|---|\n";

/// A row of the measured table, `seconds` the real time the counts cover.
fn row(table: &mut String, case: &str, level: Level, l: &LevelStats, seconds: f64) {
    let per_second = |n: u64| n as f64 / seconds;
    let sd = l.stream_data_bytes();
    writeln!(
        table,
        "| {case} | `{}` | {:.0} | {:.0} | {:.1} kB/s | {:.0} | {:.1} kB/s | {:.0} % |",
        level.name(),
        per_second(l.updates),
        per_second(l.values()),
        per_second(l.bytes) / 1e3,
        l.bytes as f64 / l.updates as f64,
        per_second(sd) / 1e3,
        100.0 * (1.0 - l.bytes as f64 / sd as f64),
    )
    .expect("writes");
}

/// Every property at its tier's rate, and the 25 kHz tier at every PWM period in slow motion.
#[tokio::test(start_paused = true)]
async fn book_output_measured() {
    let mut table = HEAD.to_owned();
    let all = in_process("motor_demo/book_all");
    with_device(all, Options::default(), |client| {
        let table = &mut table;
        async move {
            let budget = Some(200_000);
            let requests = [
                whole_level(Level::Foc, periodic(MS), budget),
                whole_level(Level::Control, periodic(MS), budget),
                whole_level(Level::Telemetry, periodic(20 * MS), budget),
            ];
            let (_session, stats) = observe_window(&client, &requests, 500, 2_500, 1.0).await;
            let case = "all 52: `foc` and `control` every 1 ms, `telemetry` every 20 ms";
            for (level, l) in &stats.levels {
                row(table, case, *level, l, 2.0);
            }
        }
    })
    .await;

    let slow = Options {
        time_scale: 0.01,
        ..Options::default()
    };
    with_device(in_process("motor_demo/book_slow"), slow, |client| {
        let table = &mut table;
        async move {
            let every_period = periodic(Duration::from_micros(40));
            let requests = [whole_level(Level::Foc, every_period, Some(4_000_000))];
            let (_session, stats) = observe_window(&client, &requests, 200, 300, 0.01).await;
            let case = "`foc` every PWM period, `time_scale` 0.01";
            // 0.1 s of device time is 10 s of real time
            row(table, case, Level::Foc, &stats.levels[&Level::Foc], 10.0);
        }
    })
    .await;
    book_outputs::check("motor_demo/measured.md", &table);
}

/// Eight `foc` properties every millisecond within 30 kB/s.
#[tokio::test(start_paused = true)]
async fn book_output_short_of_budget() {
    let medium = in_process("motor_demo/book_budget");
    with_device(medium, Options::default(), |client| async move {
        let eight = [
            "i_a", "i_b", "i_c", "i_alpha", "i_beta", "i_d", "i_q", "v_d",
        ];
        let requests = [request(&eight, periodic(MS), Some(30_000))];
        let (_session, stats) = observe_window(&client, &requests, 500, 2_500, 1.0).await;
        let foc = &stats.levels[&Level::Foc];
        let table = format!(
            "| Updates/s | Values per update | Values/s sent | Bytes/s | As StreamData | Missed/s |\n\
             |---|---|---|---|---|---|\n\
             | {} | {:.1} | {} | {:.1} kB/s | {:.1} kB/s | {} |\n",
            foc.updates / 2,
            foc.values() as f64 / foc.updates as f64,
            foc.values() / 2,
            foc.bytes as f64 / 2e3,
            foc.stream_data_bytes() as f64 / 2e3,
            foc.missed / 2,
        );
        book_outputs::check("motor_demo/budget.md", &table);
    })
    .await;
}

/// The bytes around the values: the head of a `PropertyUpdate` and one value sent alone as `StreamData`.
#[test]
fn book_output_overhead() {
    let t = Second::from_parts(Prefix::Micro, NumericValue::U32(1_000_000));
    // a current in mA as `I32` is 5 bytes
    let table = format!(
        "| Event | Bytes |\n|---|---|\n\
         | head of a `PropertyUpdate` with a timestamp | {} |\n\
         | head of a `PropertyUpdate` without one | {} |\n\
         | one 5-byte value as `StreamData` | {} |\n",
        property_update_len(Level::Foc, Some(&t), None, 0, &[]),
        property_update_len(Level::Foc, None, None, 0, &[]),
        stream_data_len(Level::Foc, 6, 5),
    );
    book_outputs::check("motor_demo/overhead.md", &table);
}
