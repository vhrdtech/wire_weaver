//! What the book's chapter on observing at rate shows: three levels of the motor demo observed at their own rates,
//! each update as the host receives it, and the figure of those updates over time.

use std::fmt::Write as _;
use std::time::Duration;

use book_outputs::svg::Svg;
use motor_demo::client::api_client::motor_demo_api_motor_demo::{
    motor_demo_api_control::ControlObserve, motor_demo_api_foc::FocObserve,
    motor_demo_api_telemetry::TelemetryObserve,
};
use motor_demo::device::Options;
use motor_demo::stats::{
    Carried, Level, control_present, foc_present, property_update_len, telemetry_present,
};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::observe::{Observed, on_change, periodic, samples};
use ww_client_server::observe::ObserveMode;
use ww_si::Micros;
use ww_si::Second;
use ww_si::ww_numeric::NumericValue;

use crate::{in_process, with_device};

/// One update as the host received it.
struct Update {
    level: Level,
    /// Device time, µs.
    t_us: u64,
    /// The properties it carried, by name and value.
    values: Vec<(String, String)>,
    /// Bytes of the whole `PropertyUpdate` event.
    bytes: usize,
    missed: u32,
}

fn t_us(t: Option<&Second>) -> u64 {
    match t.map(|t| t.value) {
        Some(NumericValue::U64(us)) => us,
        Some(NumericValue::U32(us)) => u64::from(us),
        other => panic!("the demo stamps updates in µs, not {other:?}"),
    }
}

fn update<U>(
    level: Level,
    o: &Observed<U>,
    carried: impl FnOnce(&U, Option<&[Second]>) -> Carried,
) -> Update {
    let c = carried(&o.value, o.sample_times.as_deref());
    let values = c
        .present
        .iter()
        .map(|p| {
            let prop = level
                .props()
                .find(|n| n.index == p.index)
                .expect("a property of the level");
            let value = if prop.unit.is_empty() {
                p.value.clone()
            } else {
                format!("{} {}", p.value, prop.unit)
            };
            (prop.name.to_owned(), value)
        })
        .collect();
    Update {
        level,
        t_us: t_us(o.t.as_ref()),
        values,
        bytes: property_update_len(level, o.t.as_ref(), None, o.missed, &c.data),
        missed: o.missed,
    }
}

/// Device time the book's window starts at: the controller has calibrated and the motor turns.
const FROM_US: u64 = 600_000;
/// Length of the window the log shows.
const LOG_US: u64 = 11_000;
/// Length of the window the figure shows.
const WINDOW_US: u64 = 40_000;
/// Length of the window the rates are counted over.
const COUNT_US: u64 = 1_000_000;

#[tokio::test(start_paused = true)]
async fn book_output_tiers() {
    with_device(
        in_process("motor_demo/book_tiers"),
        Options::default(),
        |client| async move {
            // --8<-- [start:subscribe]
            let ms = Duration::from_millis(1);
            let mut foc = client
                .foc()
                .observe(FocObserve::default().i_q(periodic(ms)).phase(periodic(ms)))
                .budget(40_000)
                .subscribe()
                .await
                .expect("observes foc");
            let mut control = client
                .control()
                .observe(
                    ControlObserve::default()
                        .speed(periodic(10 * ms))
                        .speed_target(on_change(ms)),
                )
                .subscribe()
                .await
                .expect("observes control");
            let mut telemetry = client
                .telemetry()
                .observe(TelemetryObserve::default().time(on_change(ms)).fault(on_change(ms)))
                .subscribe()
                .await
                .expect("observes telemetry");
            // --8<-- [end:subscribe]

            let mut out = String::new();
            // --8<-- [start:granted]
            for (level, granted) in [
                ("foc", foc.granted().map(|g| g.budget)),
                ("control", control.granted().map(|g| g.budget)),
            ] {
                let budget = granted.expect("the device answered");
                writeln!(out, "{level}: {budget} B/s granted").expect("writes");
            }
            // --8<-- [end:granted]

            let mut updates = vec![];
            // Updates of the three levels come in any order: each level is read until it passed the count's end.
            let mut ended = [false; 3];
            while ended.contains(&false) {
                // --8<-- [start:recv]
                let u = tokio::select! {
                    o = foc.recv() => update(Level::Foc, &o.expect("an update"), foc_present),
                    o = control.recv() => update(Level::Control, &o.expect("an update"), control_present),
                    o = telemetry.recv() => update(Level::Telemetry, &o.expect("an update"), telemetry_present),
                };
                // --8<-- [end:recv]
                if u.t_us >= FROM_US + COUNT_US {
                    ended[rank(u.level)] = true;
                } else if u.t_us >= FROM_US {
                    updates.push(u);
                }
            }
            updates.sort_by_key(|u| (u.t_us, rank(u.level)));
            write_log(&mut out, &updates);
            book_outputs::check("motor_demo/tiers.txt", &out);
            book_outputs::check("motor_demo/observe_tiers.svg", &figure(&updates));
        },
    )
    .await;
}

/// The level's place in the order of updates sent at the same time.
fn rank(level: Level) -> usize {
    level as usize
}

/// The updates of the first [LOG_US], then each level's rate over the whole count.
fn write_log(out: &mut String, updates: &[Update]) {
    writeln!(out).expect("writes");
    for u in updates.iter().filter(|u| u.t_us < FROM_US + LOG_US) {
        let values: Vec<String> = u.values.iter().map(|(n, v)| format!("{n} {v}")).collect();
        writeln!(
            out,
            "{:>8.3} ms  {:<9} {:>3} B  {}",
            u.t_us as f64 / 1e3,
            u.level.name(),
            u.bytes,
            values.join(", ")
        )
        .expect("writes");
    }
    writeln!(out, "...").expect("writes");
    writeln!(out).expect("writes");
    for level in [Level::Foc, Level::Control, Level::Telemetry] {
        let of_level: Vec<&Update> = updates.iter().filter(|u| u.level == level).collect();
        let bytes: usize = of_level.iter().map(|u| u.bytes).sum();
        let missed: u32 = of_level.iter().map(|u| u.missed).sum();
        writeln!(
            out,
            "{:<9} {:>5} updates/s  {:>6} B/s  missed {}",
            level.name(),
            of_level.len(),
            bytes,
            missed
        )
        .expect("writes");
    }
}

/// The updates of the first [WINDOW_US] as bars in one lane per level: a bar at the update's device time, as high as
/// its bytes.
fn figure(updates: &[Update]) -> String {
    const LEFT: f64 = 120.0;
    const RIGHT: f64 = 700.0;
    const LANE: f64 = 90.0;
    const TOP: f64 = 40.0;
    const BAR_W: f64 = 6.0;
    let x = |t_us: u64| LEFT + (t_us - FROM_US) as f64 / WINDOW_US as f64 * (RIGHT - LEFT);
    let window: Vec<&Update> = updates
        .iter()
        .filter(|u| u.t_us < FROM_US + WINDOW_US)
        .collect();
    let max_bytes = window.iter().map(|u| u.bytes).max().unwrap_or(1) as f64;
    let mut svg = Svg::new(
        740.0,
        TOP + 3.0 * LANE + 50.0,
        "Updates of the motor demo's three observed levels over 40 ms of device time, one lane per level. \
         The foc level sends an update every millisecond, the control level every 10 ms, and the telemetry level \
         every 20 ms. Each bar is one update, as high as its bytes.",
    );
    for (i, level) in [Level::Foc, Level::Control, Level::Telemetry]
        .into_iter()
        .enumerate()
    {
        let base = TOP + (i as f64 + 1.0) * LANE - 20.0;
        svg.text((20.0, base - 20.0), "start", "strong", level.name());
        svg.text(
            (20.0, base - 4.0),
            "start",
            "soft small",
            &format!("{} Hz tier", level.tier_hz()),
        );
        svg.line((LEFT, base), (RIGHT, base), "thin");
        for u in window.iter().filter(|u| u.level == level) {
            let h = u.bytes as f64 / max_bytes * (LANE - 30.0);
            svg.rect((x(u.t_us) - BAR_W / 2.0, base - h), (BAR_W, h), 1.0, "blue");
        }
    }
    let axis = TOP + 3.0 * LANE;
    for ms in (0..=40).step_by(10) {
        let t = FROM_US + ms * 1_000;
        svg.line((x(t), axis - 14.0), (x(t), axis - 8.0), "thin");
        svg.text(
            (x(t), axis + 6.0),
            "middle",
            "soft small",
            &format!("{ms} ms"),
        );
    }
    svg.text(
        (RIGHT, axis + 30.0),
        "end",
        "soft small",
        &format!("bar height: bytes of the update, the tallest {max_bytes:.0} B"),
    );
    svg.finish()
}

/// A mode in words, as the book's outputs print it.
fn mode(m: Option<ObserveMode>) -> String {
    let us = |v: Micros<UNib32>| v.get().0;
    match m {
        None => "not observed".to_owned(),
        Some(ObserveMode::Off) => "off".to_owned(),
        Some(ObserveMode::OnChange { min }) => format!("on change, at most every {} µs", us(min)),
        Some(ObserveMode::Periodic { every }) => format!("every {} µs", us(every)),
        Some(other) => format!("{other:?}"),
    }
}

/// What the device grants when a host asks for more than its limits allow.
#[tokio::test(start_paused = true)]
async fn book_output_granted() {
    with_device(
        in_process("motor_demo/book_granted"),
        Options::default(),
        |client| async move {
            let mut out = String::new();
            // --8<-- [start:too_much]
            let us = Duration::from_micros(1);
            let foc = client
                .foc()
                .observe(FocObserve::default().i_q(periodic(10 * us)))
                .budget(10_000_000)
                .subscribe()
                .await
                .expect("observes foc");
            let telemetry = client
                .telemetry()
                .observe(
                    TelemetryObserve::default()
                        .time(on_change(us))
                        .fault(samples(Duration::from_millis(20))),
                )
                .subscribe()
                .await
                .expect("observes telemetry");
            // --8<-- [end:too_much]
            let g = foc.granted().expect("the device answered");
            writeln!(out, "foc: budget {} B/s", g.budget).expect("writes");
            writeln!(out, "  i_q: {}", mode(g.modes.i_q)).expect("writes");
            let g = telemetry.granted().expect("the device answered");
            writeln!(out, "telemetry: budget {} B/s", g.budget).expect("writes");
            writeln!(out, "  time: {}", mode(g.modes.time)).expect("writes");
            writeln!(out, "  fault: {}", mode(g.modes.fault)).expect("writes");
            for r in &g.refused {
                writeln!(out, "  refused: index {} {:?}", r.index.get().0, r.reason)
                    .expect("writes");
            }
            book_outputs::check("motor_demo/granted.txt", &out);
        },
    )
    .await;
}
