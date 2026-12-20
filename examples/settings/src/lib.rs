//! Two settings kept across a reboot by `ww_settings`, on a simulated flash, over the real client/server codepath
//! (the book's chapter "Settings that survive a reboot"): [Device] holds `meter_window` / `led_on_at_boot` as plain
//! fields, written directly by the generated `value_on_changed` property setters; `changed_<name>` tells
//! [struct@Settings] about the change, and [serve]'s periodic tick writes it once the [Debounce] is over. The example
//! `settings_reboot` and `tests/reboot.rs` connect a [Client], set both, wait past the debounce, stop the device,
//! and reopen it from the same flash image. Time is tokio's, so a test runs it on the paused clock.

use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use tokio::time::Instant;

use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use wire_weaver::ww_version::FullVersion;
use wire_weaver_client::in_process::{DeviceRx, DeviceTx, TokioClock};
use wire_weaver_client::{ClientConfig, Commander, WwClient};
pub use ww_settings::Debounce;
use ww_settings::fake_flash::FakeFlash;
use ww_settings::{Key, Settings, Store};

use settings_api::{MeterWindow, UserSettings};

/// Flash word matches the STM32G0 the `nucleo_g0b1re` settings bin uses (8 bytes, ECC); page size is this demo's
/// own, not a real part's.
pub type Flash = FakeFlash<8, 4096>;
/// 2 pages: the minimum a [Store] accepts.
pub const PAGES: usize = 2;
pub const RANGE: core::ops::Range<u32> = 0..(PAGES * 4096) as u32;
/// Longest message either side sends or receives.
const MAX_MESSAGE_LEN: usize = 256;

pub mod factory;

// --8<-- [start:device]
/// Server side: a plain field per `value_on_changed` property, backed by a [struct@Settings] group written to a
/// [Store].
pub struct Device {
    /// Averaging window of a sensor reading.
    pub meter_window: MeterWindow,
    /// Whether the user LED lights up at boot.
    pub led_on_at_boot: bool,
    settings: Settings<UserSettings, 64>,
    store: Store<Flash, 256>,
    started: Instant,
}
// --8<-- [end:device]

impl Device {
    /// Loads `UserSettings` from `flash`'s [Key::USER] record, every field at its default when there is none.
    // --8<-- [start:load]
    pub async fn new(flash: Flash, debounce: Debounce) -> Self {
        let mut store = Store::new(flash, RANGE).expect("RANGE is page aligned, at least 2 pages");
        let mut settings: Settings<UserSettings, 64> = Settings::new(Key::USER, debounce);
        settings
            .load(&mut store)
            .await
            .expect("fake flash read does not fail");
        let value = settings.get().clone();
        Device {
            meter_window: value.meter_window,
            led_on_at_boot: value.led_on_at_boot,
            settings,
            store,
            started: Instant::now(),
        }
    }
    // --8<-- [end:load]

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Write the current value if its [Debounce] is over since the last change; [serve] calls this on every tick.
    pub async fn persist_if_due(&mut self) {
        let now = self.now_ms();
        self.settings
            .persist_if_due(&mut self.store, now)
            .await
            .expect("fake flash write does not fail");
    }

    // --8<-- [start:changed]
    async fn changed_meter_window(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        let value = self.meter_window;
        let now = self.now_ms();
        self.settings.set(now, |s| s.meter_window = value);
    }

    async fn changed_led_on_at_boot(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        let value = self.led_on_at_boot;
        let now = self.now_ms();
        self.settings.set(now, |s| s.led_on_at_boot = value);
    }
    // --8<-- [end:changed]

    // --8<-- [start:factory_reset]
    /// Every user setting back to its default, written before this returns: a factory reset. The factory group
    /// ([settings_api::FactorySettings], [Key::FACTORY]) is not touched.
    pub async fn factory_reset(&mut self) {
        let now = self.now_ms();
        self.settings.reset_to_defaults(now);
        self.settings
            .persist(&mut self.store)
            .await
            .expect("fake flash write does not fail");
        let value = self.settings.get().clone();
        self.meter_window = value.meter_window;
        self.led_on_at_boot = value.led_on_at_boot;
    }
    // --8<-- [end:factory_reset]

    /// The flash, to reopen with [Device::new] after a simulated reboot.
    pub fn into_flash(self) -> Flash {
        self.store.into_flash()
    }
}

// --8<-- [start:codegen]
mod api_impl {
    wire_weaver::ww_codegen!(
        settings_api :: SettingsDemo for super::Device,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "meter_window=value_on_changed, led_on_at_boot=value_on_changed",
    );
}
// --8<-- [end:codegen]

struct Backend {
    device: Device,
    version: FullVersion<'static>,
}

impl WireWeaverAsyncApiBackend for Backend {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.device
            .process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        self.version
    }
}

/// Run `device` under the path it was registered at ([wire_weaver_client::in_process::device]), persisting once a
/// change's debounce is over, until `stop` resolves. `ww_device` futures are not `Send`: run this on its own
/// thread with a current-thread runtime, as the [wire_weaver_client::in_process] module doc shows.
pub async fn serve(
    device: Device,
    tx: DeviceTx,
    rx: DeviceRx,
    stop: impl Future<Output = ()>,
) -> Device {
    let mut stop = pin!(stop);
    let mut scratch = [0u8; MAX_MESSAGE_LEN];
    let mut event_scratch = [0u8; MAX_MESSAGE_LEN];
    let config = ww_device::LinkConfig::new(
        settings_api::SETTINGS_DEMO_FULL_GID,
        settings_api::SETTINGS_DEMO_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut server = ww_device::Server::new(
        config,
        tx,
        rx,
        TokioClock::new(),
        &mut scratch,
        &mut event_scratch,
    );
    let mut backend = Backend {
        device,
        version: settings_api::SETTINGS_DEMO_FULL_GID,
    };
    // --8<-- [start:serve]
    let mut tick = tokio::time::interval(Duration::from_millis(5));
    loop {
        tokio::select! {
            ready = server.wait() => {
                server.handle(ready, &mut backend).await;
            }
            // also while no host is connected: a change made just before it left must still reach the flash
            _ = tick.tick() => backend.device.persist_if_due().await,
            () = &mut stop => break,
        }
    }
    // --8<-- [end:serve]
    backend.device
}

/// Host side: the generated `read_meter_window` / `write_led_on_at_boot` / ... live on this through
/// [wire_weaver::ww_codegen!] below.
pub struct Client {
    cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        settings_api :: SettingsDemo for super::Client,
        client = "std_client",
    );
}
