//! What the book's pages about choosing a device show: the `ww config show` listing and the errors `ww` prints for a
//! selection it can't use, from the code `ww` runs.

use clap::builder::Resettable;
use wire_weaver_cli::device::Selection;

use super::book::{SIM_URL, with_dyn_device};

/// The selection of `ww ARGS..`, with the `WW_*` variables of this process left out, so that the output is the same
/// on every machine.
fn selection(args: &[&str]) -> anyhow::Result<Selection> {
    let command = wire_weaver_cli::cli::root_command().mut_args(|a| a.env(Resettable::Reset));
    let matches =
        command.try_get_matches_from(std::iter::once("ww").chain(args.iter().copied()))?;
    Selection::resolve(&matches, false)
}

/// Checks the transcript `docs/generated/thermometer/NAME` of `ww ARGS..` failing with a selection error.
fn check_refused(name: &str, args: &[&str]) {
    let err = selection(args).err().expect("the selection is refused");
    book_outputs::check(
        &format!("thermometer/{name}"),
        &format!("$ ww {}\nError: {err}\n", args.join(" ")),
    );
}

#[test]
fn book_output_config_show() {
    let args = [
        "--config",
        "book/ww.toml",
        "--serial",
        "2100",
        "config",
        "show",
    ];
    let selection = selection(&args).expect("a selection");
    book_outputs::check(
        "thermometer/config_show.txt",
        &format!(
            "$ ww {}\n{}",
            args.join(" "),
            wire_weaver_cli::cmd::config::render(&selection)
        ),
    );
}

#[test]
fn book_output_usb_filter_with_websocket() {
    check_refused(
        "usb_filter_with_websocket.txt",
        &["--websocket", SIM_URL, "--serial", "2100", "info"],
    );
}

#[test]
fn book_output_probe_without_rtt() {
    check_refused("probe_without_rtt.txt", &["--probe", "066D", "info"]);
}

#[tokio::test(start_paused = true)]
async fn book_output_wrong_api() {
    with_dyn_device("thermometer/book_wrong_api", |dev| async move {
        let args = ["--websocket", SIM_URL, "--api", "blinky_api", "info"];
        let selection = selection(&args).expect("a selection");
        let err = selection
            .check_connected(&dev.device_api_info().user_api_version)
            .expect_err("the thermometer is not a blinky");
        book_outputs::check(
            "thermometer/wrong_api.txt",
            &format!("$ ww {}\nError: {err}\n", args.join(" ")),
        );
    })
    .await;
}

/// `book/probe.toml`, the file the book shows for a board behind a debug probe, is one `ww` accepts.
#[test]
fn the_probe_file_selects_a_probe() {
    let selection =
        selection(&["--config", "book/probe.toml", "config", "show"]).expect("accepted");
    assert_eq!(selection.rtt(), Some("STM32G0B1RETx"));
}
