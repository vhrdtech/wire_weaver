//! A list at the terminal with one row chosen by the arrow keys.

use std::io;

use console::{Key, Term, style, truncate_str};

/// The row the marker is on.
struct Picker {
    rows: Vec<String>,
    selected: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Chosen(usize),
    Cancelled,
}

impl Picker {
    /// Moves the marker, or ends with the answer.
    fn press(&mut self, key: &Key) -> Option<Answer> {
        let last = self.rows.len().saturating_sub(1);
        match key {
            Key::ArrowUp | Key::Char('k') => {
                self.selected = self.selected.checked_sub(1).unwrap_or(last);
            }
            Key::ArrowDown | Key::Char('j') => {
                self.selected = if self.selected == last {
                    0
                } else {
                    self.selected + 1
                };
            }
            Key::Home => self.selected = 0,
            Key::End => self.selected = last,
            Key::Enter => return Some(Answer::Chosen(self.selected)),
            Key::Escape | Key::CtrlC => return Some(Answer::Cancelled),
            _ => {}
        }
        None
    }

    /// One line per row, none wider than `width`, so that the terminal does not wrap it.
    fn lines(&self, width: usize) -> Vec<String> {
        let row = |(index, row): (usize, &String)| {
            let chosen = index == self.selected;
            let line = format!("{} {row}", if chosen { '>' } else { ' ' });
            let line = truncate_str(&line, width, "…").into_owned();
            if chosen {
                style(line).bold().to_string()
            } else {
                line
            }
        };
        self.rows.iter().enumerate().map(row).collect()
    }
}

/// Shows `rows` under `title` and waits for the chosen one; `None` when the person cancels with Esc or Ctrl+C.
/// Nothing of the list stays on the terminal.
pub(crate) fn choose(title: &str, rows: Vec<String>) -> io::Result<Option<usize>> {
    let term = Term::stdout();
    let mut picker = Picker { rows, selected: 0 };
    let width = usize::from(term.size().1);
    term.write_line(&truncate_str(title, width, "…"))?;
    let answer = loop {
        let lines = picker.lines(width);
        for line in &lines {
            term.write_line(line)?;
        }
        let key = term.read_key_raw();
        term.clear_last_lines(lines.len())?;
        if let Some(answer) = picker.press(&key?) {
            break answer;
        }
    };
    term.clear_last_lines(1)?;
    Ok(match answer {
        Answer::Chosen(index) => Some(index),
        Answer::Cancelled => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picker() -> Picker {
        Picker {
            rows: ["A1  left", "B2  right", "C3  spare"]
                .map(Into::into)
                .into(),
            selected: 0,
        }
    }

    #[test]
    fn arrows_move_and_wrap_around() {
        let mut p = picker();
        let mut selected = vec![];
        for key in [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::ArrowDown,
            Key::End,
            Key::Home,
        ] {
            assert_eq!(p.press(&key), None);
            selected.push(p.selected);
        }
        assert_eq!(selected, [2, 0, 1, 2, 0]);
    }

    #[test]
    fn enter_chooses_the_marked_row() {
        let mut p = picker();
        p.press(&Key::ArrowDown);
        assert_eq!(p.press(&Key::Enter), Some(Answer::Chosen(1)));
    }

    #[test]
    fn escape_and_ctrl_c_cancel() {
        assert_eq!(picker().press(&Key::Escape), Some(Answer::Cancelled));
        assert_eq!(picker().press(&Key::CtrlC), Some(Answer::Cancelled));
    }

    #[test]
    fn lines_mark_one_row_and_fit_the_terminal() {
        let lines: Vec<String> = picker()
            .lines(8)
            .iter()
            .map(|l| console::strip_ansi_codes(l).into_owned())
            .collect();
        assert_eq!(lines, ["> A1  l…", "  B2  r…", "  C3  s…"]);
    }
}
