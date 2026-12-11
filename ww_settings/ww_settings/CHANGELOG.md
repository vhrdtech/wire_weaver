# ww_settings changelog

## Unreleased

### 📚 Documentation

- A README, crate-level docs, and a comment on every cargo feature.

### ⚠️ Breaking

- `Settings::load` and `persist` refuse a group whose crate is on w0 or declares no wire version: `Error::WireLine` (EVO-99).
- `SettingsGroup` has new consts `CRATE` and `WIRE`: a hand-written impl adds them (EVO-99).
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `Store` takes its CRC-32C from `ww_crc`: bitwise without `std` unless the firmware turns on `ww_crc/table-256` (the 1 KiB table it had) or `table-slice16`; same bytes (TR-31).

### 🚀 Features

- `WireLineError` names a refused group's crate, version and wire version; `WireVersion` is re-exported (EVO-99).
- First version (STD-32): a power-cut safe settings store for devices (`docs/api/settings.md`).
    - `#[derive(Settings)]` (from `ww_settings_derive`) on a plain struct, `#[setting(slot = N, default = <expr>)]`
      per field, `#[settings(retired(..))]` for removed fields: implements `Default` and `SettingsGroup` (slot table
      with names, the crate's `Version`).
    - `record`: one record per group, `| format | writer version | newest version | OptionAnyVec of byte blobs |`,
      only the fields not at their default; `encode` keeps the slots of a newer firmware, the bytes of a field it
      didn't change, and bytes it can't decode while the field is at its default; `decode` reports what it found.
    - `Settings<G, N>`: `load` (`LoadReport`), `get`, `set(now_ms, ..)` with write-on-change, `Debounce`
      (`due_at`, `persist_if_due`), `persist` for writes that must be done before answering, `reset_to_defaults`,
      read-only mode for a record of an unknown format.
    - `Store<F, B, K>` over an `embedded-storage-async` `NorFlash`, one record per `Key` (`USER`, `FACTORY`): an
      own log format (per-key seq and crc32 in every item, page headers with a page seq), current records copied off
      a page before it is erased, never a word written twice, loads never write, `maintain()` / `erase_pending()` to
      erase ahead, `Full` / `TooManyKeys` without touching what is stored.
    - `fake_flash::FakeFlash` (feature `fake-flash`): NOR flash in RAM with power cuts at any word written or byte
      erased, three erase orders, ECC words, a hard error on a second write.
- `dump` feature (TOOL-12): a host decoder of a `Store` flash dump. `dump::analyze(image, base, word_size,
  page_size)` reports the current record of every key (run through a real `Store` over the bytes, via
  `fake_flash::FakeFlash`, so it is exactly what a device would read) plus a raw, word-by-word walk of every page
  and item slot (`Valid` / `Cut` / `Garbage` / `Erased`) for forensics, including pages `Store` itself never looks
  at (an invalid header). `dump::decode_group` decodes a current record's bytes into a concrete `SettingsGroup` for
  a caller that knows the type. `ww settings dump` in `wire_weaver_cli` is the CLI front end.
- `mapped::MappedFlash<WORD, PAGE>` (STD-101): a read-only `NorFlash` over memory-mapped flash (RP2350 XIP, STM32
  internal flash), volatile reads, writes and erases refused (`MappedError::ReadOnly`): a store read first thing in
  `main`, before any flash driver or HAL is up.
- `dump::run_on_image(word, page, base, image, job)` with `dump::StoreJob` (STD-101): any work on a real `Store` over a
  dump, the word and page size given at run time; `Edited` answers the job's output, the bytes after it and every
  erase and write the job asked for, in order, to replay on the device (through a boot ROM). `analyze` runs on it.
- `fake_flash::FakeFlash::record_ops` / `take_ops` and `FlashOp` (`Erase`, `Write`): the operations a `FakeFlash`
  was asked to do, in order.

### 📚 Documentation

- Docs: product names written WireWeaver and ShrinkWrap in prose.
