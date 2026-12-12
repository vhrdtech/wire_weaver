//! What the command line of a device shows while it connects: a spinner, a list to choose from when several devices
//! match, and with `-v` the time of each phase.
//!
//! [ConnectUi::run] calls the program's own connect function. `wire_weaver_client` never prints or asks: it returns
//! [AmbiguousDeviceChoice](wire_weaver_client::Error::AmbiguousDeviceChoice), and this crate turns that into a list
//! at a terminal, or into [SeveralDevices] with the flag that chooses one.
//!
//! ```no_run
//! # async fn connect(_chosen: Option<&wire_weaver_client::DeviceInfo>) -> anyhow::Result<()> { Ok(()) }
//! # async fn f(verbose: bool) -> anyhow::Result<()> {
//! use ww_connect_cli::ConnectUi;
//!
//! let mut ui = ConnectUi::new("-d", "BLINKY_DEVICE");
//! if verbose {
//!     ui = ui.show_phases()?;
//! }
//! let device = ui.run(async |chosen| connect(chosen.as_ref()).await).await?;
//! # Ok(()) }
//! ```
//!
//! The connect function gets the chosen device and narrows its config to it with
//! [ClientConfig::only](wire_weaver_client::ClientConfig::only).

mod phases;
mod picker;
mod ui;

pub use phases::{PHASE_SPANS, Phase, PhaseTimes};
pub use ui::{Cancelled, ConnectUi, SeveralDevices};
