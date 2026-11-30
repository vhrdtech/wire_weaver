//! The chapters of the book, and which of them use an example.

use crate::catalogue::{Chapter, Example};
use crate::{read, root};

/// The parts of the nav that hold chapters; the Reference and the Articles are looked up, not read.
const PARTS: [&str; 4] = ["Introduction", "Basic", "Advanced", "Nomicon"];

/// A page of one of the parts.
pub struct Page {
    /// Its path under `docs/`
    pub path: String,
    /// Its text, `None` for a page `just book-assemble` copies from another repository
    pub text: Option<String>,
}

/// Collects the pages of a nav value, in order.
fn collect(value: &toml::Value, pages: &mut Vec<String>) {
    match value {
        toml::Value::String(path) if path.ends_with(".md") => pages.push(path.clone()),
        toml::Value::Array(entries) => entries.iter().for_each(|entry| collect(entry, pages)),
        toml::Value::Table(entries) => entries.values().for_each(|entry| collect(entry, pages)),
        _ => {}
    }
}

/// Whether `just book-assemble` copies the page from another repository: it lists those in a `.gitignore` beside them.
fn assembled(path: &str) -> bool {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let ignore = root().join("docs").join(dir).join(".gitignore");
    let listed = std::fs::read_to_string(ignore).unwrap_or_default();
    listed
        .lines()
        .any(|line| line.strip_prefix('/') == Some(file))
}

/// The pages of the parts, in the order of the nav.
pub fn pages() -> Vec<Page> {
    let config: toml::Table = toml::from_str(&read("zensical.toml")).expect("zensical.toml parses");
    let nav = config["project"]["nav"]
        .as_array()
        .expect("the nav is a list");
    let mut paths = Vec::new();
    for part in nav.iter().filter_map(toml::Value::as_table) {
        for (name, entries) in part {
            if PARTS.contains(&name.as_str()) {
                collect(entries, &mut paths);
            }
        }
    }
    assert!(!paths.is_empty(), "the nav holds no page of {PARTS:?}");
    paths
        .into_iter()
        .map(|path| {
            let file = root().join("docs").join(&path);
            // a page not in this repository is absent until the book is assembled
            let text = (file.is_file() && !assembled(&path)).then(|| read(&format!("docs/{path}")));
            Page { path, text }
        })
        .collect()
}

/// The first heading of level one, outside the front matter and code blocks.
fn heading(text: &str) -> Option<&str> {
    let body = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(text, |(_, body)| body);
    let mut fenced = false;
    body.lines().find_map(|line| {
        if line.starts_with("```") {
            fenced = !fenced;
        }
        line.strip_prefix("# ").filter(|_| !fenced)
    })
}

/// Whether `text` names the directory `dir`, not a longer one that starts the same.
fn names(text: &str, dir: &str) -> bool {
    text.match_indices(dir).any(|(at, _)| {
        text[at + dir.len()..]
            .chars()
            .next()
            .is_none_or(|next| !next.is_ascii_alphanumeric() && next != '_')
    })
}

fn uses(text: &str, example: &Example) -> bool {
    example.dirs.iter().any(|dir| names(text, dir))
        || example
            .outputs
            .iter()
            .any(|output| text.contains(&format!("docs/generated/{output}/")))
}

/// The chapters that use `example`, in the order of the nav.
pub fn of(example: &Example, pages: &[Page]) -> Vec<Chapter> {
    for chapter in &example.chapters {
        assert!(
            pages.iter().any(|page| page.path == chapter.page),
            "{}: {} is not a chapter of the nav",
            example.title,
            chapter.page
        );
    }
    pages
        .iter()
        .filter_map(|page| {
            if let Some(listed) = example.chapters.iter().find(|c| c.page == page.path) {
                return Some(listed.clone());
            }
            let text = page.text.as_deref().filter(|text| uses(text, example))?;
            let title =
                heading(text).unwrap_or_else(|| panic!("{} has no `# ` heading", page.path));
            Some(Chapter {
                page: page.path.clone(),
                title: title.to_owned(),
            })
        })
        .collect()
}

#[test]
fn a_directory_is_not_named_by_a_longer_one() {
    assert!(names("see `examples/blinky`", "examples/blinky"));
    assert!(names("examples/blinky/src/lib.rs", "examples/blinky"));
    assert!(!names("examples/blinky_api/src/lib.rs", "examples/blinky"));
}

#[test]
fn the_heading_is_outside_front_matter_and_code() {
    let text = "---\nlevel: basic\n---\n\n```sh\n# a comment\n```\n# Title\n";
    assert_eq!(heading(text), Some("Title"));
}
