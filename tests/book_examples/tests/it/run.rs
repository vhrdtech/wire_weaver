//! The run commands of the catalogue name what exists.

use std::collections::BTreeSet;
use std::path::Path;

use crate::catalogue::{self, CATALOGUE};
use crate::root;

/// A package of `examples/` or `examples_mcu/`, as far as `cargo run` looks at it.
struct Package {
    features: BTreeSet<String>,
    bins: BTreeSet<String>,
    examples: BTreeSet<String>,
    /// `cargo run` without `--bin` finds its binary
    runs_alone: bool,
}

fn table(path: &Path) -> toml::Table {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    toml::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn package_name(manifest: &toml::Table) -> &str {
    manifest["package"]["name"]
        .as_str()
        .expect("a package has a name")
}

/// The targets of one kind: those the manifest declares, and the files of `files` no declaration claims.
fn targets(dir: &Path, manifest: &toml::Table, kind: &str, files: &str) -> BTreeSet<String> {
    let declared = manifest.get(kind).and_then(toml::Value::as_array);
    let mut names = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    for target in declared.into_iter().flatten() {
        names.extend(
            target
                .get("name")
                .and_then(toml::Value::as_str)
                .map(str::to_owned),
        );
        claimed.extend(
            target
                .get("path")
                .and_then(toml::Value::as_str)
                .map(|path| dir.join(path)),
        );
    }
    for entry in std::fs::read_dir(dir.join(files)).into_iter().flatten() {
        let path = entry.expect("the entry reads").path();
        if path.extension().is_some_and(|e| e == "rs") && !claimed.contains(&path) {
            names.extend(
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned()),
            );
        }
    }
    names
}

fn package(dir: &Path) -> Package {
    let manifest = table(&dir.join("Cargo.toml"));
    let mut bins = targets(dir, &manifest, "bin", "src/bin");
    let main = dir.join("src/main.rs").is_file();
    if main {
        bins.insert(package_name(&manifest).to_owned());
    }
    let default_run = manifest["package"].get("default-run").is_some();
    Package {
        features: manifest
            .get("features")
            .and_then(toml::Value::as_table)
            .map(|features| features.keys().cloned().collect())
            .unwrap_or_default(),
        runs_alone: default_run || bins.len() == 1,
        examples: targets(dir, &manifest, "example", "examples"),
        bins,
    }
}

/// The package of `examples/` with this name.
fn example_package(name: &str) -> Option<Package> {
    std::fs::read_dir(root().join("examples"))
        .expect("examples/ lists")
        .map(|entry| entry.expect("the entry reads").path())
        .filter(|dir| dir.join("Cargo.toml").is_file())
        .find(|dir| package_name(&table(&dir.join("Cargo.toml"))) == name)
        .map(|dir| package(&dir))
}

/// Whether the justfile of `dir` has this recipe.
fn has_recipe(dir: &Path, recipe: &str) -> bool {
    let justfile = std::fs::read_to_string(dir.join("justfile")).unwrap_or_default();
    justfile.lines().any(|line| {
        line.strip_prefix('@')
            .unwrap_or(line)
            .strip_prefix(recipe)
            .is_some_and(|rest| {
                (rest.starts_with(':') && !rest.starts_with(":="))
                    || rest.starts_with(' ') && rest.contains(':')
            })
    })
}

/// What a `cargo` command names.
#[derive(Default)]
struct Cargo<'a> {
    runs: bool,
    tests: bool,
    package: Option<&'a str>,
    bin: Option<&'a str>,
    example: Option<&'a str>,
    features: Option<&'a str>,
}

/// Reads the words of `cargo run` and `cargo nextest run`, up to a `--`.
fn parse_cargo<'a>(args: &[&'a str]) -> Result<Cargo<'a>, String> {
    let mut words = args.iter().copied().take_while(|word| *word != "--");
    let mut cargo = Cargo::default();
    while let Some(word) = words.next() {
        match word {
            "run" => cargo.runs = true,
            "nextest" => cargo.tests = true,
            "--release" => {}
            "-p" => cargo.package = words.next(),
            "--bin" => cargo.bin = words.next(),
            "--example" => cargo.example = words.next(),
            "--features" => cargo.features = words.next(),
            other => return Err(format!("the check knows no `{other}`")),
        }
    }
    if cargo.runs {
        Ok(cargo)
    } else {
        Err("only `cargo run` and `cargo nextest run` are checked".to_owned())
    }
}

/// Fails when the command names a target or feature the package lacks.
fn check_targets(cargo: &Cargo<'_>, package: &Package) -> Result<(), String> {
    let mut features = cargo.features.iter().flat_map(|list| list.split(','));
    if let Some(feature) = features.find(|feature| !package.features.contains(*feature)) {
        return Err(format!("no feature {feature}"));
    }
    if let Some(bin) = cargo.bin.filter(|bin| !package.bins.contains(*bin)) {
        return Err(format!("no binary {bin}"));
    }
    if let Some(example) = cargo
        .example
        .filter(|name| !package.examples.contains(*name))
    {
        return Err(format!("no example {example}"));
    }
    let unnamed = cargo.bin.is_none() && cargo.example.is_none() && !cargo.tests;
    if unnamed && !package.runs_alone {
        return Err(
            "`cargo run` finds no single binary: name one with --bin or --example".to_owned(),
        );
    }
    Ok(())
}

/// Checks `cargo` in `dir`, which is the root unless the command changes into another.
fn check_cargo(dir: Option<&str>, args: &[&str]) -> Result<(), String> {
    let cargo = parse_cargo(args)?;
    let package = match (cargo.package, dir) {
        (Some(name), None) => {
            example_package(name).ok_or(format!("no package {name} in examples/"))?
        }
        (None, Some(dir)) => package(&root().join(dir)),
        _ => return Err("name the package with -p, or change into its directory".to_owned()),
    };
    check_targets(&cargo, &package)
}

fn check(command: &str) -> Result<(), String> {
    let (dir, command) = match command
        .strip_prefix("cd ")
        .and_then(|rest| rest.split_once(" && "))
    {
        Some((dir, rest)) => (Some(dir), rest),
        None => (None, command),
    };
    let words: Vec<&str> = command.split_whitespace().collect();
    match words.as_slice() {
        ["cargo", args @ ..] => check_cargo(dir, args),
        ["just", recipe, ..] => {
            let justfile_dir = dir.map_or_else(root, |dir| root().join(dir));
            has_recipe(&justfile_dir, recipe)
                .then_some(())
                .ok_or(format!("no recipe {recipe}"))
        }
        _ => Err("a command is `cargo ...` or `just ...`".to_owned()),
    }
}

#[test]
fn every_run_command_names_what_exists() {
    // the commands of another repository are checked by that repository's own tests
    let failures: Vec<String> = catalogue::load()
        .iter()
        .filter(|example| example.is_own())
        .flat_map(|example| example.run.iter())
        .filter_map(|command| {
            check(command)
                .err()
                .map(|why| format!("`{command}`: {why}"))
        })
        .collect();
    assert!(failures.is_empty(), "{CATALOGUE}:\n{}", failures.join("\n"));
}

#[test]
fn a_command_with_a_wrong_name_is_refused() {
    for command in [
        "cargo run -p blinky --example blinky_simm",
        "cargo run -p blinky",
        "cargo run -p blinkyy --example blinky_sim",
        "cargo run -p blinky --features usbb --example blinky_sim",
        "cd examples_mcu/rp2 && cargo run --bin rp2_blink",
        "just test-blinky",
        "make blinky",
    ] {
        assert!(check(command).is_err(), "{command} passed");
    }
}
