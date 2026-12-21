//! `settings_api::SettingsDemo` over RTT (next to defmt logging on another RTT channel, same layout as
//! `ww_rtt.rs`), `meter_window` / `led_on_at_boot` kept in the last 4 pages of bank 2 (`memory.x`) through
//! `ww_settings`. `led_on_at_boot` also drives the board's user LED live, so a change is visible without a
//! reboot.
//!
//! Run with `just run nucleo settings`, then stop `probe-rs run` (Ctrl+C, the firmware keeps running) and connect
//! `examples/settings`'s `Client` over RTT (`Client::config(|c| c.rtt("STM32G0B1RETx", None)).connect()`).
//!
//! The store reads the flash through `ww_ecc_flash::EccSafeFlash` (SRV-19): on this part's ECC flash a power cut
//! while a word is written leaves a word whose double ECC error raises an NMI when read. The NMI handler below hands
//! it to `ww_ecc_flash::on_nmi`, and the word reads as zeros, which the store skips like any cut write.
#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

use cortex_m_rt::exception;
use defmt::{error, info};
use embassy_stm32::flash::{Bank2Region, Blocking};
use embassy_stm32::{
    Config,
    flash::Flash,
    gpio::{Level, Output, Speed},
};
use rtt_target::{ChannelMode::NoBlockSkip, rtt_init};
use settings_api::UserSettings;
use static_cell::StaticCell;
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use ww_device::rtt::{RttBuffers, RttConfig, rtt_server};
use ww_device::{EmbassyClock, LinkConfig};
use ww_ecc_flash::EccSafeFlash;
use ww_settings::{Debounce, Key, Persisted, Settings, Store};

/// Maximum WireWeaver message length, RTT channels below must be able to hold a whole message
/// plus its framing (see `ww_device::rtt`), and should be at least that size for `NoBlockSkip`.
const MAX_MESSAGE_LEN: usize = 1024;
static RTT_BUFFERS: StaticCell<RttBuffers<MAX_MESSAGE_LEN>> = StaticCell::new();

/// 4 pages (2K each) at the end of bank 2 reserved in `memory.x`.
const PAGES: u32 = 4;
const PAGE_SIZE: u32 = 2048;

struct ServerState {
    led: Output<'static>,
    meter_window: settings_api::MeterWindow,
    led_on_at_boot: bool,
    settings: Settings<UserSettings, 64>,
    store: Store<EccSafeFlash<Bank2Region<'static, Blocking>>, 256>,
}

impl WireWeaverAsyncApiBackend for ServerState {
    type Medium = ();
    type Lock = wire_weaver::NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        settings_api::SETTINGS_DEMO_FULL_GID
    }
}

mod server_impl {
    wire_weaver::ww_codegen!(
        settings_api :: SettingsDemo for super::ServerState,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "meter_window=value_on_changed, led_on_at_boot=value_on_changed",
        introspect = "no_docs",
    );
}

impl ServerState {
    /// `now_ms` is a free-running millisecond clock (`embassy_time::Instant::now()`), good enough for the
    /// [Debounce] window.
    fn now_ms(&self) -> u64 {
        embassy_time::Instant::now().as_millis()
    }

    async fn changed_meter_window(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        let value = self.meter_window;
        info!("meter_window changed: {} ms", value.get());
        let now = self.now_ms();
        self.settings.set(now, |s| s.meter_window = value);
    }

    async fn changed_led_on_at_boot(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        let value = self.led_on_at_boot;
        info!("led_on_at_boot changed: {}", value);
        if value {
            self.led.set_high();
        } else {
            self.led.set_low();
        }
        let now = self.now_ms();
        self.settings.set(now, |s| s.led_on_at_boot = value);
    }

    /// Write the current value if its debounce is over, then erase the page the next compaction moves to (if it
    /// needs it), so the slow erase happens now and not inside a later write; the main loop's periodic tick calls this.
    // --8<-- [start:persist]
    async fn persist_if_due(&mut self) {
        let now = self.now_ms();
        match self.settings.persist_if_due(&mut self.store, now).await {
            Ok(Some(Persisted::Written(_))) => {
                if let Err(e) = self.store.maintain().await {
                    error!("settings erase ahead failed: {}", e);
                }
            }
            Ok(_) => {}
            Err(e) => error!("settings persist failed: {}", e),
        }
    }
    // --8<-- [end:persist]
}

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    let channels = rtt_init! {
        up: {
            0: {
                size: 1024,
                mode: NoBlockSkip,
                name: "defmt"
            }
            1: {
                size: 2048,
                mode: NoBlockSkip,
                name: "ww_up"
            }
        }
        down: {
            0: {
                size: 2048,
                mode: NoBlockSkip,
                name: "ww_down"
            }
        }
    };
    rtt_target::set_defmt_channel(channels.up.0);
    info!("WireWeaver settings demo on STM32G0B1 starting...");
    nucleo_board::boot(); // logs the reset cause and a crash saved before it

    let p = embassy_stm32::init(Config::default());

    #[cfg(feature = "b129a_cannify")]
    let led = Output::new(p.PB14, Level::Low, Speed::Low);
    #[cfg(feature = "nucleo_g0b1re")]
    let led = Output::new(p.PA5, Level::Low, Speed::Low);

    // --8<-- [start:store]
    let bank2 = Flash::new_blocking(p.FLASH)
        .into_blocking_regions()
        .bank2_region;
    let (base, size) = (bank2.0.base(), bank2.0.size);
    let range = (size - PAGE_SIZE * PAGES)..size;
    // SAFETY: offset 0 of embassy's bank 2 region is the bank's absolute base address
    let flash = unsafe { EccSafeFlash::new(bank2, base) };
    let mut store: Store<_, 256> =
        Store::new(flash, range).expect("range is page aligned, at least 2 pages");
    let mut settings: Settings<UserSettings, 64> = Settings::new(
        Key::USER,
        Debounce {
            quiet_ms: 1_000,
            max_ms: 10_000,
        },
    );
    let report = settings
        .load(&mut store)
        .await
        .expect("flash read does not fail");
    info!("settings loaded: {}", report);
    // --8<-- [end:store]
    let value = settings.get().clone();

    let mut led = led;
    if value.led_on_at_boot {
        led.set_high();
    }
    let mut state = ServerState {
        led,
        meter_window: value.meter_window,
        led_on_at_boot: value.led_on_at_boot,
        settings,
        store,
    };

    let link_config = LinkConfig::new(
        settings_api::SETTINGS_DEMO_FULL_GID,
        settings_api::SETTINGS_DEMO_WIRE_VERSION,
        server_impl::api_hash(),
        server_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut server = rtt_server(
        link_config,
        channels.up.1,
        channels.down.0,
        EmbassyClock,
        RttConfig::default(),
        RTT_BUFFERS.init(RttBuffers::new()),
    );
    info!("init done");
    let mut tick = embassy_time::Ticker::every(embassy_time::Duration::from_millis(50));
    loop {
        match embassy_futures::select::select(server.wait(), tick.next()).await {
            embassy_futures::select::Either::First(ready) => {
                server.handle(ready, &mut state).await;
            }
            // also while no host is connected: a change made just before it left must still reach the flash
            embassy_futures::select::Either::Second(()) => state.persist_if_due().await,
        }
    }
}

// --8<-- [start:nmi]
/// A read through [EccSafeFlash] of a word with an uncorrectable ECC error raises an NMI; `on_nmi` takes it, and
/// the word reads as zeros. Any other NMI is a fault of the application.
#[exception]
unsafe fn NonMaskableInt() {
    if ww_ecc_flash::on_nmi() {
        return;
    }
    panic!("NMI not raised by an EccSafeFlash read");
}
// --8<-- [end:nmi]

#[exception]
unsafe fn DefaultHandler(irqn: i16) {
    nucleo_board::unhandled_irq(irqn);
}

// --8<-- [start:hard_fault]
/// A fault saves a crash record and resets instead of spinning, so the device comes back; the next boot logs it.
#[exception]
unsafe fn HardFault(ef: &cortex_m_rt::ExceptionFrame) -> ! {
    let exc_return = bedrock_crash::exc_return!(); // first: lr still holds EXC_RETURN here
    // SAFETY: the HardFault handler, with cortex-m-rt's frame
    unsafe { nucleo_board::hard_fault(ef, exc_return) }
}
// --8<-- [end:hard_fault]
