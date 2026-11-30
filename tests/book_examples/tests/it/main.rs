//! The examples catalogue, `docs/examples/catalogue.toml`: the pages of "Examples" in the book's Reference, checked
//! against `docs/generated/examples/`, and the checks that keep the catalogue complete: every directory of
//! `examples/` and `examples_mcu/` is in one entry, and every run command names a package, target, feature or recipe
//! that exists.

mod catalogue;
mod chapters;
mod pages;
mod run;

use std::path::PathBuf;

/// The root of the repository.
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate sits two directories below the root")
        .to_path_buf()
}

/// The text of a file under the root.
fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
}
