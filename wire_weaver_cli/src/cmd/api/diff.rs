//! `ww api diff`: every change since a crate's newest snapshot, doc comments included.

use super::check::compared;
use anyhow::{Result, anyhow};
use console::style;
use std::fmt::Write;
use std::path::PathBuf;
use wire_weaver_evolution::snapshot_files::triplet;
use wire_weaver_evolution::{self as evolution, Change, Comparison, Difference};

pub(crate) fn diff(path: PathBuf, against: Option<PathBuf>) -> Result<()> {
    print!("{}", render(path, against)?);
    Ok(())
}

/// The text `ww api diff` prints for the crate or snapshot at `path`, compared with `against` or its newest older
/// snapshot. Colours follow [console::colors_enabled]. For a program or a test that shows the same text, such as a
/// book's transcript.
pub fn render(path: PathBuf, against: Option<PathBuf>) -> Result<String> {
    let mut out = String::new();
    // one per API root of a crate with several (EVO-39)
    for (root, versions) in compared(&mut out, path, against)? {
        if let Some(root) = root {
            writeln!(out, "{}", style(root).bold())?;
        }
        write_diff(&mut out, &versions)?;
    }
    Ok(out)
}

fn write_diff(out: &mut String, versions: &Comparison) -> Result<()> {
    let differences = evolution::diff(&versions.old, &versions.new).map_err(|e| anyhow!(e))?;
    let report = &versions.report;
    writeln!(
        out,
        "{} {} ({}) -> {} ({})",
        report.new.crate_id,
        triplet(&report.old.version),
        versions.old_path.display(),
        triplet(&report.new.version),
        versions.new_label,
    )?;
    for difference in &differences {
        write_difference(out, difference)?;
    }
    // API-85: declarations are attributes, not part of the listed definitions
    let declaration = |text: &str| text.contains("#[lifecycle(") || text.contains("#[safe(");
    for finding in report.breaking.iter().filter(|f| declaration(&f.message)) {
        writeln!(out, "  {} {}", style("breaking:").red(), finding.message)?;
    }
    for change in report.compatible.iter().filter(|c| declaration(c)) {
        writeln!(out, "  {} {change}", style("~").yellow())?;
    }
    let verdict = match report.change {
        Change::Breaking => style(report.change).red(),
        Change::None => style(report.change).green(),
        _ => style(report.change).yellow(),
    };
    if report.change == Change::None {
        writeln!(out, "{verdict}")?;
    } else if report.check_version().is_ok() {
        writeln!(out, "{verdict}, version is bumped enough")?;
    } else {
        // `ww api check` tells why, a diff is only informational
        let minimal = style(format!("{} or later", triplet(&report.minimal_version()))).red();
        writeln!(
            out,
            "{verdict}, version has to be {minimal} (run `ww api check` for details)"
        )?;
    }
    Ok(())
}

fn write_difference(out: &mut String, difference: &Difference) -> std::fmt::Result {
    match difference {
        Difference::Added { path, definition } => {
            writeln!(out, "  {} {path}: {definition}", style("+").green())
        }
        Difference::Removed { path, definition } => {
            writeln!(out, "  {} {path}: {definition}", style("-").red())
        }
        Difference::Changed {
            path,
            what,
            old,
            new,
        } => writeln!(
            out,
            "  {} {path}: {what} {} -> {}",
            style("~").yellow(),
            style(old).red(),
            style(new).green()
        ),
        Difference::Docs { path, old, new } => {
            writeln!(out, "  {} {path}: docs", style("~").yellow())?;
            let doc = |line: &str| format!("/// {line}").trim_end().to_string();
            for line in diff_lines(old, new) {
                match line {
                    Line::Same(l) => writeln!(out, "      {}", style(doc(l)).dim())?,
                    Line::Removed(l) => {
                        writeln!(out, "    {} {}", style("-").red(), style(doc(l)).red())?
                    }
                    Line::Added(l) => {
                        writeln!(out, "    {} {}", style("+").green(), style(doc(l)).green())?
                    }
                }
            }
            Ok(())
        }
    }
}

enum Line<'a> {
    Same(&'a str),
    Removed(&'a str),
    Added(&'a str),
}

/// Line diff by the longest common subsequence, doc comments are short.
fn diff_lines<'a>(old: &'a [String], new: &'a [String]) -> Vec<Line<'a>> {
    // lcs[i][j]: longest common subsequence of old[i..] and new[j..]
    let mut lcs = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lcs[i][j] = if old[i] == new[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut lines = vec![];
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            lines.push(Line::Same(&old[i]));
            (i, j) = (i + 1, j + 1);
        } else if j == new.len() || (i < old.len() && lcs[i + 1][j] >= lcs[i][j + 1]) {
            lines.push(Line::Removed(&old[i]));
            i += 1;
        } else {
            lines.push(Line::Added(&new[j]));
            j += 1;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docs_line_diff() {
        let old = ["a", "b", "c"].map(String::from);
        let new = ["a", "x", "c", "d"].map(String::from);
        let rendered: Vec<String> = diff_lines(&old, &new)
            .into_iter()
            .map(|l| match l {
                Line::Same(l) => format!(" {l}"),
                Line::Removed(l) => format!("-{l}"),
                Line::Added(l) => format!("+{l}"),
            })
            .collect();
        assert_eq!(rendered, [" a", "-b", "+x", " c", "+d"]);
    }
}
