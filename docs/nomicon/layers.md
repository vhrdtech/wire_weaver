---
level: nomicon
---

# The layers

WireWeaver is split over several repositories and many crates. A **layer** is a group of crates with the same place
in the stack. The stack runs from the [[wire format]] at the bottom to the shipped tools at the top. The split
follows one rule: a crate depends only on its own layer and the layers below it.

This page names the layers and shows how the rule is checked. Read it before you add a crate, move code between
crates, or look for the place where a piece of the framework lives.

## Eight layers

The stack has eight numbered layers:

| Layer | Name             | Holds                                                                          | Repository |
|-------|------------------|--------------------------------------------------------------------------------|------------|
| 0     | Wire format      | `shrink_wrap` and its derive macro                                             | [shrink_wrap](https://github.com/romixlab/shrink_wrap) |
| 1     | Units            | `exact_units`: units, `Fixed`, points, indices                                 | [exact_units](https://github.com/romixlab/exact_units) |
| 2     | Base types       | `ww_si`, `ww_numeric`, `ww_version`, `ww_global`, `ww_error`, `ww_date_time`, `ww_keyed`, `ww_usb_id`, `ww_crc` | [ww_base](https://github.com/vhrdtech/ww_base) |
| 3     | Storage          | the tape format: `ww_tape` and its codecs                                      | [ww_tape](https://github.com/vhrdtech/ww_tape) |
| 4     | API description  | the API model, the derive and codegen macros, snapshots, the evolution checker | this repository |
| 5     | Runtime and host | servers, clients, links, transports, the hub, Python, tests and examples       | this repository |
| 6     | Standard library | reusable API traits: GPIO, I2C, SPI, UART, CAN, DFU, logs and more             | [ww_stdlib](https://github.com/vhrdtech/ww_stdlib) |
| 7     | Shipped tools    | the `ww` binary and the `wire_weaver` Python wheel                             | [ww_tools](https://github.com/vhrdtech/ww_tools) |

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/layers.svg"
<figcaption>The layers, bottom to top. An arrow is a dependency: a crate uses only crates of its own layer and of the
layers below it.</figcaption>
</figure>

## How layers are taken

Layers 0 to 3 come by git, without a version pin in `Cargo.toml`. `Cargo.lock` records the commit, and
`cargo update -p shrink_wrap` (or `exact_units`, `ww_si`) moves it forward. Layers 6 and 7 build on this repository,
so nothing here depends on them. A framework test that needs a GPIO-like trait uses a stand-in from
`tests/skipped_dep_api` instead of `ww_gpio`.

## The layer map

[`layers.toml`] maps every crate of this repository
to its layer. Two checks read it:

- `tests/layers_lint` fails a crate that depends on a layer above its own. It also fails an [[API crate]] whose
  dependencies reach the runtime.
- spirit_level fails a crate that the map does not list, and a crate whose folder is not that of its layer.

This repository holds many crates in layers 4 and 5, so the map divides layer 5 further. Each part has a folder in
`crates/`, and a crate may depend on its own part and on those above it in this table:

| Folder            | Holds                                                                            |
|-------------------|----------------------------------------------------------------------------------|
| `crates/model`    | Layer 4: the API model, the macros, code generation, and the evolution checker   |
| `crates/protocol` | What both sides of a link share: requests, links, framing, streams, and buses    |
| `crates/device`   | The device side: the server in firmware, settings, and the C runtime             |
| `crates/host`     | The PC side: the client, the server on a PC, the hub, and clock synchronization   |
| `crates/tools`    | Programs and helpers: the command line, Python, the viewer, and benchmarks       |

For example, `ww_hub` in `crates/host` may use `ww_device` from `crates/device`, but `ww_device` can't use `ww_hub`.
The crates outside `crates/`, such as tests and examples, are in the map's layer `runtime`. The tests of any crate
may use them.

How each layer is versioned, and why a change at the bottom travels through everything above it, is explained in
[Crate layers](../evolution/crate_layers.md).

[The next page](repositories.md) says which repository holds each layer.
