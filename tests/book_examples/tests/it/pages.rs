//! The generated pages: an index of all examples, and one list per page of the book.

use std::fmt::Write as _;

use crate::catalogue::{self, Example, PAGES};
use crate::chapters::{self, Page};

/// The anchor the book gives a heading: lower case, every run of other characters one `-`.
fn anchor(title: &str) -> String {
    title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-")
}

/// A Markdown link to a directory of the example's repository.
fn code_link(example: &Example, dir: &str) -> String {
    let branch = if example.is_own() { "master" } else { "main" };
    format!(
        "[`{dir}`](https://github.com/vhrdtech/{}/tree/{branch}/{dir})",
        example.repository
    )
}

/// The section of one example.
fn section(example: &Example, pages: &[Page]) -> String {
    let code: Vec<String> = example
        .dirs
        .iter()
        .map(|dir| code_link(example, dir))
        .collect();
    let used: Vec<String> = chapters::of(example, pages)
        .iter()
        .map(|chapter| format!("[{}](../{})", chapter.title, chapter.page))
        .collect();
    let mut text = format!(
        "## {}\n\n{}\n\nCode: {}.\n\n",
        example.title,
        example.shows,
        code.join(", ")
    );
    let place = if example.is_own() {
        "from the repository root".to_owned()
    } else {
        format!("in a checkout of `{}`", example.repository)
    };
    let _ = write!(
        text,
        "Run it, {place}:\n\n```sh\n{}\n```\n\n",
        example.run.join("\n")
    );
    if used.is_empty() {
        text.push_str("No chapter uses it.\n");
    } else {
        let _ = writeln!(text, "Used in: {}.", used.join(", "));
    }
    text
}

fn page(name: &str, examples: &[Example], pages: &[Page]) -> String {
    examples
        .iter()
        .filter(|example| example.page == name)
        .map(|example| section(example, pages))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The table of all examples.
fn index(examples: &[Example]) -> String {
    let mut text = String::from("| Example | What it shows |\n|---|---|\n");
    for name in PAGES {
        for example in examples.iter().filter(|example| example.page == name) {
            let _ = writeln!(
                text,
                "| [{}]({name}.md#{}) | {} |",
                example.title,
                anchor(&example.title),
                example.shows
            );
        }
    }
    text
}

#[test]
fn book_output_examples() {
    let examples = catalogue::load();
    let pages = chapters::pages();
    let mut outputs = vec![("index".to_owned(), index(&examples))];
    outputs.extend(PAGES.map(|name| (name.to_owned(), page(name, &examples, &pages))));
    for (name, text) in outputs {
        book_outputs::check(&format!("examples/{name}.txt"), &text);
    }
}
