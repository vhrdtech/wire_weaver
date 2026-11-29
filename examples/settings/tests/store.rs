//! The settings store underneath the example, for the book's chapters on it: what `load` reports, a factory reset
//! that keeps the factory group, the bytes of a record, how many records fit a page of real flash parts, and a
//! figure of a store's pages after it went around them, with a write cut by a power loss at the end.

use std::fmt::Write as _;

use book_outputs::svg::Svg;
use embassy_futures::block_on;
use settings::factory::{read_factory, write_factory};
use settings::{Debounce, Device, Flash, PAGES, RANGE};
use settings_api::{FactorySettings, MeterOffset, MeterWindow, Sensor, UserSettings};
use ww_settings::dump::{self, ItemState};
use ww_settings::fake_flash::FakeFlash;
use ww_settings::shrink_wrap::ArrayString;
use ww_settings::{Key, Settings, SettingsGroup, Store};

/// What a production station writes into the factory group of one board.
fn factory_data() -> FactorySettings {
    FactorySettings {
        serial: ArrayString::try_from("SD-2611-00042").expect("fits 16 bytes"),
        sensor: Sensor::Probe,
        offset: MeterOffset::new(-1_250),
    }
}

/// The user settings with `meter_window` set to `ms`.
fn user_with_window(ms: u16) -> UserSettings {
    UserSettings {
        meter_window: MeterWindow::bounded(ms),
        ..UserSettings::default()
    }
}

/// What `load` reports on an empty flash and after a write, in the format the board's firmware logs it.
#[test]
fn book_output_settings_load() {
    let printed = block_on(async {
        let mut out = String::new();
        let mut store: Store<Flash, 256> =
            Store::new(Flash::new(0, PAGES), RANGE).expect("RANGE is 2 pages");
        let mut user: Settings<UserSettings, 64> = Settings::new(Key::USER, Debounce::default());
        let report = user.load(&mut store).await.expect("loads");
        assert!(!report.found);
        writeln!(out, "empty flash: {report:?}").expect("writes to a String");

        user.set(0, |s| *s = user_with_window(250));
        user.persist(&mut store).await.expect("writes");
        let mut user: Settings<UserSettings, 64> = Settings::new(Key::USER, Debounce::default());
        let report = user.load(&mut store).await.expect("loads");
        assert_eq!(report.stats.fields, 1);
        writeln!(out, "after a write: {report:?}").expect("writes to a String");
        out
    });
    book_outputs::check("settings/load.txt", &printed);
}

/// A factory reset puts every user setting back to its default and leaves the factory group as production wrote it.
#[test]
fn book_output_settings_factory_reset() {
    let printed = block_on(async {
        let mut out = String::new();
        let mut store: Store<Flash, 256> =
            Store::new(Flash::new(0, PAGES), RANGE).expect("RANGE is 2 pages");
        write_factory(&mut store, factory_data())
            .await
            .expect("writes");
        let mut user: Settings<UserSettings, 64> = Settings::new(Key::USER, Debounce::default());
        user.load(&mut store).await.expect("loads");
        user.set(0, |s| *s = user_with_window(250));
        user.persist(&mut store).await.expect("writes");
        writeln!(
            out,
            "production wrote the factory group, the user set meter_window"
        )
        .expect("writes to a String");

        let mut device = Device::new(store.into_flash(), Debounce::default()).await;
        writeln!(out, "boot: meter_window {} ms", device.meter_window.get())
            .expect("writes to a String");
        device.factory_reset().await;
        writeln!(
            out,
            "factory reset: meter_window {} ms",
            device.meter_window.get()
        )
        .expect("writes to a String");

        let mut store: Store<Flash, 256> =
            Store::new(device.into_flash(), RANGE).expect("RANGE is 2 pages");
        let mut user: Settings<UserSettings, 64> = Settings::new(Key::USER, Debounce::default());
        let report = user.load(&mut store).await.expect("loads");
        assert_eq!(*user.get(), UserSettings::default());
        writeln!(
            out,
            "next boot: user group found {}, {} fields stored",
            report.found, report.stats.fields
        )
        .expect("writes to a String");
        let (factory, report) = read_factory(&mut store).await.expect("loads");
        assert_eq!(factory, factory_data());
        writeln!(
            out,
            "next boot: factory group {} fields stored, serial {}, sensor {:?}, offset {} µV",
            report.stats.fields,
            factory.serial.as_str(),
            factory.sensor,
            factory.offset.get()
        )
        .expect("writes to a String");
        out
    });
    book_outputs::check("settings/factory_reset.txt", &printed);
}

/// The bytes of a group's record, as a row of hex.
fn record_hex<G: SettingsGroup>(value: &G) -> (usize, String) {
    let mut out = [0u8; 64];
    let mut scratch = [0u8; 64];
    let (bytes, _) = ww_settings::record::encode(value, None, &mut out, &mut scratch)
        .expect("a record of the example fits 64 bytes");
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    (bytes.len(), hex.join(" "))
}

/// The records of the user group with nothing set, one field set and both set.
#[test]
fn book_output_settings_record() {
    let mut printed = String::new();
    let rows = [
        ("nothing set", UserSettings::default()),
        ("meter_window 250 ms", user_with_window(250)),
        (
            "meter_window 250 ms, led_on_at_boot",
            UserSettings {
                led_on_at_boot: true,
                ..user_with_window(250)
            },
        ),
    ];
    for (what, value) in &rows {
        let (len, hex) = record_hex(value);
        writeln!(printed, "{what}: {len} bytes\n  {hex}").expect("writes to a String");
    }
    book_outputs::check("settings/record.txt", &printed);
}

/// Bytes of a record of `len` in a page of `FakeFlash<W, P>`, and how many such records fit one page.
fn fit<const W: usize, const P: usize>(len: usize) -> String {
    let footprint = Store::<FakeFlash<W, P>, 256>::footprint(len);
    let per_page = Store::<FakeFlash<W, P>, 256>::page_capacity() / footprint;
    format!("{footprint} / {per_page}")
}

/// How many records of the example's groups fit a page of four kinds of flash, as a Markdown table.
#[test]
fn book_output_settings_sizes() {
    let mut printed = String::from(
        "| Record | Bytes | STM32G0, 8 / 2 KiB | STM32F4, 4 / 16 KiB | STM32H7, 32 / 128 KiB | SPI NOR, 1 / 4 KiB |\n\
         |---|---|---|---|---|---|\n",
    );
    let full = FactorySettings {
        serial: ArrayString::try_from("SD-2611-00042-XY").expect("fits 16 bytes"),
        ..factory_data()
    };
    let rows = [
        ("user, nothing set", record_hex(&UserSettings::default()).0),
        (
            "user, `led_on_at_boot` set",
            record_hex(&UserSettings {
                led_on_at_boot: true,
                ..UserSettings::default()
            })
            .0,
        ),
        (
            "user, both set",
            record_hex(&UserSettings {
                led_on_at_boot: true,
                ..user_with_window(250)
            })
            .0,
        ),
        ("factory, 16-character serial", record_hex(&full).0),
    ];
    for (what, len) in rows {
        writeln!(
            printed,
            "| {what} | {len} | {} | {} | {} | {} |",
            fit::<8, 2048>(len),
            fit::<4, 16_384>(len),
            fit::<32, 131_072>(len),
            fit::<1, 4096>(len)
        )
        .expect("writes to a String");
    }
    book_outputs::check("settings/sizes.txt", &printed);
}

/// Flash of the figure: STM32G0 words and pages, three of them.
type G0 = FakeFlash<8, 2048>;
const FIGURE_PAGES: usize = 3;
const FIGURE_BASE: u32 = 0x0807_a000;

/// A store that went around its three pages: the factory group written once, the user group many times, the last
/// write cut by a power loss. Returns the flash image.
fn figure_image() -> Vec<u8> {
    block_on(async {
        let range = FIGURE_BASE..FIGURE_BASE + (FIGURE_PAGES * 2048) as u32;
        let mut store: Store<G0, 256> =
            Store::new(G0::new(FIGURE_BASE, FIGURE_PAGES), range.clone()).expect("3 pages");
        write_factory(&mut store, factory_data())
            .await
            .expect("writes");
        let mut user: Settings<UserSettings, 64> = Settings::new(Key::USER, Debounce::default());
        user.load(&mut store).await.expect("loads");
        let mut ms = 100;
        // until the store has moved onto its third page and written a few records there
        loop {
            ms += 10;
            user.set(0, |s| *s = user_with_window(ms));
            user.persist(&mut store).await.expect("writes");
            let image = store.flash().image().to_vec();
            let dump = dump::analyze(&image, FIGURE_BASE, 8, 2048).expect("decodes");
            let on_last = dump
                .items
                .iter()
                .filter(|i| i.page == FIGURE_PAGES - 1 && i.state == ItemState::Valid)
                .count();
            if on_last >= 6 {
                break;
            }
        }
        // the next write is cut a few words in
        user.set(0, |s| *s = user_with_window(ms + 10));
        store.flash().cut_after(2);
        assert!(user.persist(&mut store).await.is_err(), "the cut stops it");
        let mut flash = store.into_flash();
        flash.power_on();
        let image = flash.image().to_vec();

        // the cut write lost only itself: the previous record is current
        let mut store: Store<G0, 256> =
            Store::new(G0::from_image(FIGURE_BASE, &image), range).expect("3 pages");
        let mut user: Settings<UserSettings, 64> = Settings::new(Key::USER, Debounce::default());
        user.load(&mut store).await.expect("loads");
        assert_eq!(user.get().meter_window.get(), ms);
        let (factory, _) = read_factory(&mut store).await.expect("loads");
        assert_eq!(factory, factory_data());
        image
    })
}

/// Fill class of an item in the figure.
fn item_class(state: ItemState, key: Option<u8>, current: bool) -> &'static str {
    match (state, key, current) {
        (ItemState::Valid, Some(0), true) => "blue",
        (ItemState::Valid, Some(0), false) => "tint-blue",
        (ItemState::Valid, _, true) => "amber",
        (ItemState::Valid, _, false) => "tint-amber",
        (ItemState::Erased, _, _) => "hollow",
        _ => "purple",
    }
}

/// The figure of the store's three pages after [figure_image].
#[test]
fn book_output_settings_pages() {
    const LEFT: f64 = 70.0;
    const SCALE: f64 = 0.3;
    const ROW: f64 = 62.0;
    const BAR: f64 = 24.0;
    let image = figure_image();
    let dump = dump::analyze(&image, FIGURE_BASE, 8, 2048).expect("decodes");
    assert!(
        dump.store_mismatch.is_empty(),
        "the dump agrees with a Store"
    );
    let width = LEFT + 2048.0 * SCALE + 20.0;
    let height = 30.0 + FIGURE_PAGES as f64 * ROW + 40.0;
    let mut svg = Svg::new(
        width,
        height,
        "A settings store's three flash pages of 2 KiB, each a row of the items in it. Page 0 holds only old \
         records: the factory group's first record and old user records. Page 1 is full of old user records. Page \
         2 is the current page: it starts with a copy of the factory record, moved off page 0 so that page 0 can be \
         erased, then the newest user records, the current one last, then a short write cut by a power loss, then \
         erased space.",
    );
    svg.text(
        (LEFT, 18.0),
        "start",
        "small soft",
        "one row per 2 KiB page, one box per item; a box is as wide as the item's bytes",
    );
    for page in &dump.pages {
        let y = 30.0 + page.index as f64 * ROW;
        svg.text(
            (LEFT - 10.0, y + 16.0),
            "end",
            "small",
            &format!("page {}", page.index),
        );
        svg.rect((LEFT, y), (2048.0 * SCALE, BAR), 0.0, "hollow dash");
        let page_items: Vec<_> = dump.items.iter().filter(|i| i.page == page.index).collect();
        // the page header: the bytes before the first item
        let first = page_items.first().map_or(page.addr, |i| i.addr);
        if first > page.addr {
            svg.rect(
                (LEFT, y),
                (f64::from(first - page.addr) * SCALE, BAR),
                0.0,
                "ink",
            );
        }
        let mut cut_at = None;
        for item in &page_items {
            if item.state == ItemState::Erased {
                continue;
            }
            let x = LEFT + f64::from(item.addr - page.addr) * SCALE;
            // a gap of one unit between neighbours
            let w = item.size as f64 * SCALE - 1.0;
            svg.rect(
                (x, y),
                (w, BAR),
                0.0,
                item_class(item.state, item.key, item.is_current),
            );
            if item.state != ItemState::Valid {
                cut_at = Some(x + w);
            }
        }
        let current = page_items.iter().filter(|i| i.is_current).count();
        let note = match (page.is_current, current) {
            (true, _) => format!("page_seq {}: the current page", page.page_seq.unwrap_or(0)),
            (false, 0) => format!(
                "page_seq {}: no current record, erased before it is used again",
                page.page_seq.unwrap_or(0)
            ),
            (false, n) => format!(
                "page_seq {}: {n} current record(s)",
                page.page_seq.unwrap_or(0)
            ),
        };
        svg.text((LEFT, y + BAR + 16.0), "start", "small soft", &note);
        if let Some(x) = cut_at {
            svg.text(
                (x + 8.0, y + 16.0),
                "start",
                "small",
                "← a write cut by a power loss",
            );
        }
    }
    let y = 30.0 + FIGURE_PAGES as f64 * ROW + 8.0;
    let legend = [
        ("ink", "page header"),
        ("blue", "user, current"),
        ("tint-blue", "user, old"),
        ("amber", "factory, current"),
        ("tint-amber", "factory, old"),
        ("purple", "cut write"),
    ];
    let mut x = LEFT;
    for (class, label) in legend {
        svg.rect((x, y), (14.0, 14.0), 0.0, class);
        svg.text((x + 20.0, y + 12.0), "start", "small", label);
        x += 24.0 + label.len() as f64 * 6.0 + 12.0;
    }
    book_outputs::check("settings/pages.svg", &svg.finish());
}
