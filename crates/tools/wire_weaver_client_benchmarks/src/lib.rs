//! Benchmarks of `wire_weaver_client`: where the time of a connect goes, step by step, for one client or many in
//! parallel, over simulated USB in this process or a real device.
//!
//! [step_times] gives a `tracing` layer that times the spans a connect opens ([wire_weaver_client::connect_spans]);
//! [sim] runs blinky devices in this process; the `connect_bench` binary drives both and prints a table per round.

pub mod sim;

use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::registry::LookupSpan;
use ww_connect_cli::{PHASE_SPANS, Phase, PhaseTimes};

/// The steps a connect closed, in the order they closed.
pub struct StepLog {
    done: Receiver<(&'static str, Duration)>,
}

/// The layer that records how long each connect step's span lived, and the log it records into.
pub fn step_times<S>() -> (impl Layer<S> + Send + Sync, StepLog)
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let (done, log) = mpsc::channel();
    let layer = PhaseTimes::new(move |phase| {
        if let Phase::Ended(step, time) = phase {
            // the log is gone only when the bench is ending: nothing reads the step then
            _ = done.send((step, time));
        }
    });
    (layer, StepLog { done: log })
}

impl StepLog {
    /// The steps closed since the last call, by name, in the order they closed.
    pub fn take(&self) -> Vec<(&'static str, Duration)> {
        self.done.try_iter().collect()
    }
}

/// Statistics of one step over a round's connects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    /// How many times the step ran
    pub count: usize,
    pub median: Duration,
    pub max: Duration,
    /// Sum over every run: more than the round's wall time when connects overlapped
    pub sum: Duration,
}

/// The [Stats] of `step` in `times`, `None` when it never ran.
pub fn stats(times: &[(&'static str, Duration)], step: &str) -> Option<Stats> {
    let mut of_step: Vec<Duration> = times
        .iter()
        .filter(|(name, _)| *name == step)
        .map(|(_, d)| *d)
        .collect();
    of_step.sort_unstable();
    let median = *of_step.get(of_step.len() / 2)?;
    Some(Stats {
        count: of_step.len(),
        median,
        max: *of_step.last()?,
        sum: of_step.iter().sum(),
    })
}

/// A table of every step that ran in `times`: count, median, max and sum in ms.
pub fn table(times: &[(&'static str, Duration)]) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let mut out = format!(
        "{:<22} {:>5} {:>10} {:>10} {:>10}\n",
        "step", "n", "median ms", "max ms", "sum ms"
    );
    for step in PHASE_SPANS {
        if let Some(s) = stats(times, step) {
            out += &format!(
                "{step:<22} {:>5} {:>10.2} {:>10.2} {:>10.1}\n",
                s.count,
                ms(s.median),
                ms(s.max),
                ms(s.sum)
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver_client::connect_spans as spans;

    #[test]
    fn stats_of_a_step() {
        let ms = Duration::from_millis;
        let times = [
            (spans::LINK, ms(3)),
            (spans::CONNECT, ms(10)),
            (spans::LINK, ms(1)),
            (spans::LINK, ms(2)),
        ];
        assert_eq!(
            stats(&times, spans::LINK),
            Some(Stats {
                count: 3,
                median: ms(2),
                max: ms(3),
                sum: ms(6)
            })
        );
        assert_eq!(stats(&times, spans::OPEN), None);
    }
}
