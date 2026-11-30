//! The catalogue and the completeness of its directories.

use std::collections::BTreeSet;

use serde::Deserialize;

use crate::{read, root};

/// Where the catalogue is.
pub const CATALOGUE: &str = "docs/examples/catalogue.toml";

/// The repository of an entry that names none.
pub const OWN_REPOSITORY: &str = "wire_weaver";

/// The pages that show entries.
pub const PAGES: [&str; 3] = ["basic", "advanced", "boards"];

/// The catalogue file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalogue {
    example: Vec<Example>,
}

/// One example of the catalogue; its keys are described at the top of the file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub page: String,
    pub title: String,
    pub shows: String,
    pub dirs: Vec<String>,
    #[serde(default = "own_repository")]
    pub repository: String,
    pub run: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub chapters: Vec<Chapter>,
}

/// A chapter the test cannot read, as it lives in another repository.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chapter {
    pub page: String,
    pub title: String,
}

fn own_repository() -> String {
    OWN_REPOSITORY.to_owned()
}

impl Example {
    pub fn is_own(&self) -> bool {
        self.repository == OWN_REPOSITORY
    }
}

/// The entries of the catalogue, in its order.
pub fn load() -> Vec<Example> {
    let catalogue: Catalogue = toml::from_str(&read(CATALOGUE)).expect("the catalogue parses");
    catalogue.example
}

/// The directories of `parent` that hold a package.
fn packages_in(parent: &str) -> BTreeSet<String> {
    std::fs::read_dir(root().join(parent))
        .expect("the examples directory lists")
        .map(|entry| entry.expect("the entry reads"))
        .filter(|entry| entry.path().join("Cargo.toml").is_file())
        .map(|entry| format!("{parent}/{}", entry.file_name().to_string_lossy()))
        .collect()
}

#[test]
fn every_example_directory_is_in_one_entry() {
    let on_disk: BTreeSet<String> = packages_in("examples")
        .into_iter()
        .chain(packages_in("examples_mcu"))
        .collect();
    let mut listed = BTreeSet::new();
    for example in load().iter().filter(|example| example.is_own()) {
        for dir in &example.dirs {
            assert!(
                listed.insert(dir.clone()),
                "{CATALOGUE}: {dir} is in two entries"
            );
        }
    }
    let missing: Vec<_> = on_disk.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "{CATALOGUE} names no entry for {missing:?}"
    );
    let gone: Vec<_> = listed.difference(&on_disk).collect();
    assert!(
        gone.is_empty(),
        "{CATALOGUE} names directories that hold no package: {gone:?}"
    );
}

#[test]
fn every_entry_is_complete() {
    let mut titles = BTreeSet::new();
    for example in load() {
        let title = &example.title;
        assert!(
            titles.insert(title.clone()),
            "{CATALOGUE}: two entries are titled {title}"
        );
        assert!(
            PAGES.contains(&example.page.as_str()),
            "{title}: no page {}",
            example.page
        );
        assert!(
            example.shows.ends_with('.'),
            "{title}: `shows` is a full sentence"
        );
        assert!(!example.dirs.is_empty(), "{title}: no directory");
        assert!(!example.run.is_empty(), "{title}: no run command");
    }
}
