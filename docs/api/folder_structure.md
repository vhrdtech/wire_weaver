---
level: basic
---

# Folder structure

An API is shared by the device and every host program that talks to it, so it lives in a crate of its own:

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/api_crates.svg"
<figcaption>The API crate is the root that both sides depend on. Applications build on the Rust driver;
<code>ww</code> and the Python module need no crate of the project.</figcaption>
</figure>

- **`my_device_api`**: the [[API trait]] and its data types, nothing else. Used by the firmware and the host, so it must
  build for `no_std`, with an optional `std` feature for [[owned]] types (see `examples/blinky_api`). Its one WireWeaver
  dependency is `ww_api` (the prelude: derive macros, `shrink_wrap`, `ww_error`, `ww_version`), never the
  `wire_weaver` runtime.
- **Firmware**: depends on the [[API crate]] and `wire_weaver`, and implements the [[server]]. WireWeaver generates the
  [[serdes]] and dispatch code, the firmware writes the [[handlers]] (see `examples_mcu/`).
- **Rust driver** (`my_device`): depends on the API crate with `std` and on `wire_weaver_client`. WireWeaver
  generates the [[client]]; a hand-written, higher-level driver can sit on top of it (see `examples/blinky`).
- **Applications**: CLIs, GUIs, test benches and scripts depend on the Rust driver. A typed Python package wraps the
  Rust driver with PyO3 (see `examples/blinky_py`). Quick scripts need no generated code: the
  [Python](../python.md) module and the [`ww` CLI](../basic/command_line.md) build the API at run time from what the
  device sends.

The [wire_weaver_template](https://github.com/vhrdtech/wire_weaver_template) repository has this shape ready to copy.

## The API crate's name and version

The name of the [[API crate]] in `Cargo.toml` identifies the API worldwide: it goes into `ww_version::FullVersion`
and the generated `<ROOT_TRAIT>_FULL_GID`. Publish it to crates.io for an open-source project, or pick a name unique
enough for internal use.

Its `Cargo.toml` holds two versions. The crate version is Cargo's: normal [SemVer rules](https://semver.org) for
the Rust API. The [wire version](../evolution/versions.md#the-wire-version) is what a host and a device decide on when
they connect. Two ends on the same line talk, and another line is told apart before the first call.

```toml
[package]
name = "my_device_api"
version = "0.1.0"

[package.metadata.wire_weaver]
wire = "w0.0"
```

A new API starts on `w0.0`, the [design line](../evolution/versions.md#w0-the-design-line), where breaks are
accepted. On that line `ww api save` keeps a preliminary [[snapshot]] that saving again replaces. The API's first
release moves it to `w1.0`.

What counts as a breaking change for each is in the [evolution rules](../evolution/rules.md); `ww api check` says
which bumps a change needs. More in [Versions and `#[since]`](../evolution/versions.md).

The next chapter, [Python](../python.md), covers the Python module in full.
