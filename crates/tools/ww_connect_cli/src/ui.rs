//! Runs a connect with a spinner and asks which device when several match.

use std::io::{self, IsTerminal};
use std::time::Duration;

use anyhow::{Context, Result};
use console::{Term, style};
use indicatif::{ProgressBar, ProgressStyle};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use wire_weaver_client::{DeviceInfo, Error, choice_lines, connect_spans};

use crate::phases::{Phase, PhaseTimes, title};
use crate::picker;

/// How often the spinner turns.
const SPINNER_TICK: Duration = Duration::from_millis(80);

const CONNECTING: &str = "connecting";

/// Several devices match and nobody can be asked: the devices, and how to choose one.
#[derive(Debug, thiserror::Error)]
#[error("{devices}\nchoose one with {flag} SERIAL or {env}=SERIAL")]
pub struct SeveralDevices {
    /// The client's error, which lists the devices.
    devices: String,
    flag: &'static str,
    env: &'static str,
}

/// The person left the list without choosing a device.
#[derive(Debug, thiserror::Error)]
#[error("cancelled, no device chosen")]
pub struct Cancelled;

/// What a command line shows while it connects, on stderr; the list to choose from goes to stdout.
pub struct ConnectUi {
    flag: &'static str,
    env: &'static str,
    /// Hidden by itself when stderr is not a terminal.
    spinner: ProgressBar,
}

impl ConnectUi {
    /// `flag` and `env` are the program's own ways to name a device by its serial number, `-d` and `BLINKY_DEVICE`.
    pub fn new(flag: &'static str, env: &'static str) -> Self {
        let spinner = ProgressBar::new_spinner().with_message(CONNECTING);
        spinner.set_style(ProgressStyle::with_template("{spinner} {msg}").expect("valid template"));
        Self { flag, env, spinner }
    }

    /// Prints each phase of a connect with its time, for a program's `-v`.
    ///
    /// Installs a global `tracing` subscriber, and fails when the program has one already: such a program adds
    /// [PhaseTimes] to its own.
    pub fn show_phases(self) -> Result<Self> {
        let spinner = self.spinner.clone();
        let layer = PhaseTimes::new(move |phase| report(&spinner, phase))
            .with_filter(filter_fn(|meta| meta.is_span()));
        tracing_subscriber::registry()
            .with(layer)
            .try_init()
            .context("showing the phases of a connect")?;
        Ok(self)
    }

    /// Connects with `connect`, which gets `None` at first. When several devices match and stdin and stdout are a
    /// terminal, the person chooses one and `connect` runs again with it.
    ///
    /// Fails with [SeveralDevices] without a terminal, with [Cancelled] after Esc or Ctrl+C, and else with the
    /// error of `connect`.
    pub async fn run<T>(
        &self,
        connect: impl AsyncFnMut(Option<DeviceInfo>) -> Result<T>,
    ) -> Result<T> {
        let at_terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
        self.run_with(connect, at_terminal.then_some(ask)).await
    }

    /// [Self::run] with the way to ask for a device, `None` when nobody can be asked.
    async fn run_with<T, Asked>(
        &self,
        mut connect: impl AsyncFnMut(Option<DeviceInfo>) -> Result<T>,
        ask: Option<impl FnOnce(Vec<DeviceInfo>) -> Asked>,
    ) -> Result<T>
    where
        Asked: Future<Output = Result<Option<DeviceInfo>>>,
    {
        let error = match self.spin(connect(None)).await {
            Ok(connected) => return Ok(connected),
            Err(error) => error,
        };
        let Some(several) = several_devices(&error) else {
            return Err(error);
        };
        let Some(ask) = ask else {
            return Err(SeveralDevices {
                devices: several.to_string(),
                flag: self.flag,
                env: self.env,
            }
            .into());
        };
        let Error::AmbiguousDeviceChoice(devices) = several else {
            return Err(error);
        };
        let chosen = ask(devices.clone()).await?.ok_or(Cancelled)?;
        self.spin(connect(Some(chosen))).await
    }

    /// Turns the spinner until `connecting` ends.
    async fn spin<T>(&self, connecting: impl Future<Output = T>) -> T {
        self.spinner.reset();
        self.spinner.set_message(CONNECTING);
        self.spinner.enable_steady_tick(SPINNER_TICK);
        let result = connecting.await;
        self.spinner.disable_steady_tick();
        self.spinner.finish_and_clear();
        result
    }
}

/// The client's error that holds the matching devices, wherever it sits in the chain of `error`.
fn several_devices(error: &anyhow::Error) -> Option<&Error> {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<Error>())
        .find(|cause| matches!(cause, Error::AmbiguousDeviceChoice(_)))
}

/// Asks at the terminal which of `devices` is meant; `None` when the person cancels.
async fn ask(devices: Vec<DeviceInfo>) -> Result<Option<DeviceInfo>> {
    let rows = choice_lines(&devices);
    let title = format!(
        "{} devices match, choose one (up and down, Enter; Esc cancels)",
        devices.len()
    );
    // reading a key blocks, and the runtime may have one thread
    let chosen = tokio::task::spawn_blocking(move || picker::choose(&title, rows))
        .await
        .context("the list of devices panicked")?
        .context("reading the keyboard")?;
    Ok(chosen.and_then(|index| devices.into_iter().nth(index)))
}

/// Shows a started phase beside the spinner, and prints an ended one above it.
fn report(spinner: &ProgressBar, phase: Phase) {
    match phase {
        Phase::Started(span) => {
            if let Some(title) = title(span) {
                spinner.set_message(format!("{CONNECTING}: {title}"));
            }
        }
        Phase::Ended(span, time) => {
            let Some(line) = phase_line(span, time) else {
                return;
            };
            spinner.suspend(|| {
                // a phase that cannot be shown is no reason to fail the connect
                _ = Term::stderr().write_line(&style(line).for_stderr().dim().to_string());
            });
        }
    }
}

/// The line of an ended phase; none for the spans that hold other phases, except the whole connect.
fn phase_line(span: &str, time: Duration) -> Option<String> {
    let title = match span {
        connect_spans::CONNECT => "total",
        _ => title(span)?,
    };
    Some(format!("{title:<18}{:>8.1} ms", time.as_secs_f64() * 1e3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use wire_weaver_client::{UsbDevice, UsbId, UsbPath};

    fn device(serial: &str, port: u8) -> DeviceInfo {
        DeviceInfo {
            location: String::new(),
            manufacturer: String::new(),
            product: "keys".into(),
            serials: vec![serial.into()],
            user_label: String::new(),
            api: None,
            usb: Some(UsbDevice {
                id: UsbId::new(0xc0de, 0xcafe),
                serial: serial.parse().ok(),
                path: UsbPath::new("3", &[port]).ok(),
            }),
        }
    }

    fn several() -> anyhow::Error {
        Error::AmbiguousDeviceChoice(vec![device("A1", 1), device("B2", 2)]).into()
    }

    type Asked = std::future::Ready<Result<Option<DeviceInfo>>>;

    /// What a run returned, and the serials its connect function was called with.
    async fn run(
        answers: Vec<Result<&'static str>>,
        ask: Option<fn(Vec<DeviceInfo>) -> Asked>,
    ) -> (Result<&'static str>, Vec<Option<String>>) {
        let answers = RefCell::new(answers.into_iter());
        let calls = RefCell::new(vec![]);
        let connect = async |chosen: Option<DeviceInfo>| {
            calls.borrow_mut().push(chosen.map(|d| d.serials.concat()));
            answers.borrow_mut().next().expect("one connect more")
        };
        let result = ConnectUi::new("-d", "KEYS_DEVICE")
            .run_with(connect, ask)
            .await;
        (result, calls.into_inner())
    }

    #[tokio::test]
    async fn without_a_terminal_each_device_is_listed_once_with_the_flag() {
        let wrapped = several().context("connecting failed");
        let (result, calls) = run(vec![Err(wrapped)], None).await;
        assert_eq!(
            format!("{:#}", result.unwrap_err()),
            "2 devices match, only one can be used:\n  A1  keys  usb 3-1\n  B2  keys  usb 3-2\n\
             choose one with -d SERIAL or KEYS_DEVICE=SERIAL"
        );
        assert_eq!(calls, [None]);
    }

    #[tokio::test]
    async fn the_chosen_device_is_connected() {
        let second = |devices: Vec<DeviceInfo>| std::future::ready(Ok(devices.into_iter().nth(1)));
        let (result, calls) = run(vec![Err(several()), Ok("up")], Some(second)).await;
        assert_eq!(result.unwrap(), "up");
        assert_eq!(calls, [None, Some("B2".to_owned())]);
    }

    #[tokio::test]
    async fn cancelling_connects_nothing() {
        let (result, calls) =
            run(vec![Err(several())], Some(|_| std::future::ready(Ok(None)))).await;
        assert!(result.unwrap_err().is::<Cancelled>());
        assert_eq!(calls, [None]);
    }

    #[test]
    fn phase_lines_are_aligned_and_show_no_phase_twice() {
        let times = [
            (connect_spans::SCAN, 12_340),
            (connect_spans::SELECT, 12_900),
            (connect_spans::HANDSHAKE, 1_020_000),
            (connect_spans::CONNECT, 1_040_000),
        ];
        let lines: Vec<_> = times
            .iter()
            .filter_map(|(span, us)| phase_line(span, Duration::from_micros(*us)))
            .collect();
        assert_eq!(
            lines,
            [
                "scan devices          12.3 ms",
                "version handshake   1020.0 ms",
                "total               1040.0 ms",
            ]
        );
    }

    #[tokio::test]
    async fn another_error_asks_nothing() {
        let no_ask = |_| unreachable!("only one device was there");
        let (result, _) = run(vec![Err(anyhow::anyhow!("unplugged"))], Some(no_ask)).await;
        assert_eq!(result.unwrap_err().to_string(), "unplugged");
    }
}
