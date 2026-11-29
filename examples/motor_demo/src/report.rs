//! What `motor_demo observe` prints: the granted modes, a table of the levels and a table of the properties.

use std::collections::BTreeMap;
use std::io::{self, Write};

use console::style;

use crate::args::{mode_str, si};
use crate::host::Session;
use crate::stats::Stats;

/// The span a table covers.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    /// Real seconds since observing started, the `t` column
    pub elapsed_s: f64,
    /// Real seconds the counts were taken over
    pub counted_s: f64,
    /// Simulated seconds per real second
    pub time_scale: f32,
}

/// Per level: how many properties in which mode, and the budget granted.
pub fn granted(out: &mut impl Write, session: &Session, time_scale: f32) -> io::Result<()> {
    writeln!(
        out,
        "{} sim time ×{time_scale}; periods and budgets below are device (simulated) time, rates real time",
        style("Observing").bold()
    )?;
    for (level, g) in &session.granted {
        let mut by_mode: BTreeMap<String, usize> = BTreeMap::new();
        for m in g.modes.values() {
            *by_mode.entry(mode_str(m)).or_default() += 1;
        }
        let modes: Vec<_> = by_mode.iter().map(|(m, n)| format!("{n}× {m}")).collect();
        let refused = if g.refused > 0 {
            style(format!(", {} refused", g.refused)).red().to_string()
        } else {
            String::new()
        };
        writeln!(
            out,
            "  {:<10} {}, budget {}B/s{refused}",
            level.name(),
            modes.join(", "),
            si(f64::from(g.budget)),
        )?;
    }
    Ok(())
}

/// One row per level: updates, values and bytes per second, how much of the budget that is, and missed sends. With
/// `compare`, also what the same values take as one `StreamData` event each.
pub fn levels(
    out: &mut impl Write,
    stats: &Stats,
    session: &Session,
    span: Span,
    compare: bool,
) -> io::Result<()> {
    let secs = span.counted_s.max(1e-3);
    let mut header = format!(
        "{:>7}  {:<10} {:>9} {:>9} {:>11} {:>5} {:>9}",
        "t", "level", "updates/s", "values/s", "bytes/s", "use", "missed/s"
    );
    if compare {
        header += &format!(" {:>13} {:>7}", "StreamData/s", "saving");
    }
    writeln!(out, "{}", style(header).dim())?;
    for (level, g) in &session.granted {
        let Some(l) = stats.levels.get(level) else {
            continue;
        };
        let bytes = l.bytes as f64 / secs;
        // the granted budget in real time
        let budget = f64::from(g.budget) * f64::from(span.time_scale);
        let used = bytes / budget.max(1.0) * 100.0;
        let used = if used > 95.0 {
            style(format!("{used:>4.0}%")).yellow()
        } else {
            style(format!("{used:>4.0}%")).green()
        };
        let missed = l.missed as f64 / secs;
        let missed = if missed > 0.0 {
            style(format!("{missed:>9.0}")).red()
        } else {
            style(format!("{missed:>9.0}"))
        };
        let mut line = format!(
            "{:>6.1}s  {:<10} {:>9.0} {:>9.0} {:>9}B/s {} {}",
            span.elapsed_s,
            level.name(),
            l.updates as f64 / secs,
            l.values() as f64 / secs,
            si(bytes),
            used,
            missed,
        );
        if compare {
            let sd = l.stream_data_bytes() as f64 / secs;
            let saving = 100.0 * (1.0 - l.bytes as f64 / (l.stream_data_bytes() as f64).max(1.0));
            line += &format!(" {:>11}B/s {saving:>6.0}%", si(sd));
        }
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// One row per observed property: its mode, how often it arrived and its last value.
pub fn properties(
    out: &mut impl Write,
    stats: &Stats,
    session: &Session,
    span: Span,
) -> io::Result<()> {
    let secs = span.counted_s.max(1e-3);
    let header = format!(
        "  {:<30} {:>14} {:>9} {:>11}  {}",
        "property", "mode", "rate Hz", "device Hz", "last value"
    );
    writeln!(out, "{}", style(header).dim())?;
    for (level, g) in &session.granted {
        let Some(l) = stats.levels.get(level) else {
            continue;
        };
        for p in level.props() {
            let Some(mode) = g.modes.get(&p.index) else {
                continue;
            };
            let s = l.props.get(&p.index).cloned().unwrap_or_default();
            let rate = s.count as f64 / secs;
            writeln!(
                out,
                "  {:<30} {:>14} {:>9.1} {:>11.1}  {} {}",
                p.path(),
                mode_str(mode),
                rate,
                rate / f64::from(span.time_scale),
                s.last,
                style(p.unit).dim()
            )?;
        }
    }
    Ok(())
}
