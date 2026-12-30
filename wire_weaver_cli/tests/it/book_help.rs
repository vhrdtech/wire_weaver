//! The book's command line reference (`docs/cli_reference.md`, `docs/reference/cli/`): every command's help as `ww` prints it, and the
//! table of commands, so a changed flag or command fails a test until the book is written again.

use clap::{ColorChoice, Command};
use wire_weaver_cli::cli::root_command;
use wire_weaver_cli::registry;

/// Where each command this crate registers is documented, as a link from `docs/cli_reference.md`.
const PAGES: &[(&str, &str)] = &[
    ("list", "reference/cli/devices.md#ww-list"),
    ("usb-loopback", "reference/cli/usb_loopback.md"),
    ("api", "reference/cli/api.md"),
    ("bus", "reference/cli/bus.md"),
    ("introspect", "reference/cli/devices.md#ww-introspect"),
    ("call", "reference/cli/devices.md#ww-call"),
    ("explain", "reference/cli/explain.md"),
    ("lifecycle", "reference/cli/devices.md#ww-lifecycle"),
    ("arm", "reference/cli/devices.md#ww-arm"),
    ("hold", "reference/cli/devices.md#ww-hold"),
    ("observe", "reference/cli/watching.md#ww-observe"),
    ("stream", "reference/cli/watching.md#ww-stream"),
    ("sync", "reference/cli/sync.md"),
    ("hub", "reference/cli/hub.md"),
    ("info", "reference/cli/info.md"),
    ("elf", "reference/cli/files.md#ww-elf"),
    ("config", "reference/cli/files.md#ww-config"),
    ("settings", "reference/cli/files.md#ww-settings"),
    ("udev", "reference/cli/files.md#ww-udev"),
];

/// Columns the help is wrapped at.
const HELP_WIDTH: usize = 120;

/// `cmd` and its subcommands as the book shows them: no colour, a fixed width, and no values of the environment
/// variables, which would depend on the PC the test runs on.
fn plain(cmd: Command) -> Command {
    cmd.color(ColorChoice::Never)
        .term_width(HELP_WIDTH)
        .mut_args(|a| a.hide_env_values(true))
        .mut_subcommands(plain)
}

/// What `ww <path> --help` prints, trailing spaces cut.
fn help(path: &[&str]) -> String {
    let args = ["ww"].iter().chain(path).chain(&["--help"]);
    let error = plain(root_command())
        .try_get_matches_from(args)
        .expect_err("help ends the parse");
    assert_eq!(error.kind(), clap::error::ErrorKind::DisplayHelp);
    let text = error.render().to_string();
    let mut out = String::new();
    for line in text.lines() {
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// The paths of `cmd` and of every subcommand its help lists, `cmd` first.
fn paths(cmd: &Command, parent: &[&str]) -> Vec<Vec<String>> {
    let mut path: Vec<String> = parent.iter().map(|&p| p.to_owned()).collect();
    path.push(cmd.get_name().to_owned());
    let mut all = vec![path.clone()];
    let path: Vec<&str> = path.iter().map(String::as_str).collect();
    for sub in cmd.get_subcommands() {
        if sub.get_name() != "help" && !sub.is_hide_set() {
            all.extend(paths(sub, &path));
        }
    }
    all
}

#[test]
fn book_output_cli_commands() {
    let root = root_command();
    let mut table = String::from("| Command | What it does |\n|---|---|\n");
    for def in registry::commands() {
        let (_, page) = PAGES
            .iter()
            .find(|(name, _)| *name == def.name)
            .unwrap_or_else(|| {
                panic!(
                    "`ww {}` has no page: write its section in docs/reference/cli/ and add it to PAGES",
                    def.name
                )
            });
        let about = root
            .find_subcommand(def.name)
            .and_then(Command::get_about)
            .unwrap_or_else(|| panic!("`ww {}` has no about text", def.name))
            .to_string();
        let about = about.replace('|', "\\|");
        // an anchor per command, so that a link to `cli_reference.md#ww-api` keeps working
        table.push_str(&format!(
            "| <span id=\"ww-{name}\"></span>[`ww {name}`]({page}) | {about} |\n",
            name = def.name
        ));
    }
    book_outputs::check("cli/commands.txt", &table);
    assert_eq!(
        PAGES.len(),
        registry::commands().len(),
        "PAGES names a command that is not registered"
    );
}

#[test]
fn book_output_cli_help() {
    book_outputs::check("cli/ww.txt", &help(&[]));
    let root = root_command();
    for def in registry::commands() {
        let command = root
            .find_subcommand(def.name)
            .unwrap_or_else(|| panic!("`ww {}` is not on the command line", def.name));
        for path in paths(command, &[]) {
            let words: Vec<&str> = path.iter().map(String::as_str).collect();
            let name = words.join("_").replace('-', "_");
            book_outputs::check(&format!("cli/{name}.txt"), &help(&words));
        }
    }
}
