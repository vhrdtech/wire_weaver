---
level: nomicon
---

# The repositories

The layers of [the previous page](layers.md) live in several repositories. Each sibling repository has its own
tests and API [[snapshots]], and its own book or feature tracker. A page of this book stays in the repository that owns
its subject; `just book-assemble` copies the pages of the siblings into `docs/`, as [For writers](../reference/for_writers.md)
describes.

## Where each layer lives

| Repository | Holds |
|------------|-------|
| [shrink_wrap](https://github.com/romixlab/shrink_wrap) | The wire format: `shrink_wrap` (serializer, deserializer, the bit-packed buffer types) and `shrink_wrap_derive` (`#[derive_shrink_wrap]`), with its size bench and fuzz targets. Its pages form the [SerDes](../serdes/shrink_wrap.md) section of this book. |
| [exact_units](https://github.com/romixlab/exact_units) | Typed numbers: unit markers, dimensions, `Fixed<U, P, T, B>`, scales, bounds, points, indices, rounding and customary units. It has its own book at [exact.vhrd.tech](https://exact.vhrd.tech/). |
| [ww_base](https://github.com/vhrdtech/ww_base) | The types every API uses: `ww_si` (re-exports `exact_units` with unit groups as features), `ww_numeric`, `ww_version`, `ww_global` (the registry of global trait ids), `ww_error`, `ww_date_time`, `ww_keyed`, `ww_usb_id` (USB device identity) and `ww_crc`. |
| [ww_tape](https://github.com/vhrdtech/ww_tape) | The tape format for recording typed data over time: `ww_tape`, `ww_tape_codecs`, `ww_tape_fs`, `ww_tape_mux` and `ww_tape_summary`, with benches and fuzz targets. It depends on nothing of the framework. Its book is at [tape.vhrd.tech](https://tape.vhrd.tech/); [Tapes](../tapes.md) says where tapes meet WireWeaver. |
| [ww_stdlib](https://github.com/vhrdtech/ww_stdlib) | The standard library: API traits and types for unrelated projects (`ww_gpio`, `ww_i2c`, `ww_spi`, `ww_uart`, `ww_can_bus`, `ww_dfu`, `ww_log`, `ww_board_info`, ...), the I2C and SPI slave engine `ww_bus_slave`, and `ww_std_cli`, the `ww` commands of its devices. |
| [ww_tools](https://github.com/vhrdtech/ww_tools) | What users install: the `ww` binary, the `wire_weaver` Python wheel, the API snapshot set both embed, the tap decoder `ww_tap_decoder` and `ww_tape_bundle`, which names tape tracks from an API bundle. |

## Changing two repositories together

Some changes span this repository and a layer above it, such as a new codegen option and the [[standard library]]
crate that uses it. Make such a change in both repositories at once. Put a `[patch]` to the other checkout into the worktree's
`.cargo/config.toml`, and never commit it. The crate walker that reads dependency sources reads that file too, so
codegen sees the patched crate.

The base crates and the [[wire format]] are taken by git. A break on their side shows up fast: the next
`cargo update -p ww_si` moves the commit in `Cargo.lock`, and the tests of this repository run against it.

[The next page](crates.md) lists the crates of this repository, layers 4 and 5.
