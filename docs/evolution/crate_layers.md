---
level: advanced
---

# Changing WireWeaver itself

Your API sits on top of a stack of crates, and every byte it sends is shaped by all of them. This page is for changing
WireWeaver itself or a `ww_stdlib` crate. An application only needs [Versions and `#[since]`](versions.md) and the rules for
[data types](rules.md) and [APIs](rules_api.md) for its own API crate.

Every crate in the stack has its own versioning rules, because a change travels differently depending on where it
is made: a `shrink_wrap` break cascades to every other crate, a framework crate is free to break its Rust API, and
some framework code defines bytes on the wire although it lives in a "free to break" crate.

## The layers

| Layer                 | Crates                                                                                                                                                              | Versioning                                                                  |
|-----------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------|
| 1. Wire format        | `shrink_wrap`, `shrink_wrap_derive`                                                                                                                                 | own version, changes rarely                                                 |
| 2. Shared API & types | `exact_units` (its own repository, the units and `Fixed` under `ww_si`); base types `ww_numeric`, `ww_si`, `ww_date_time`, `ww_version`, `ww_error`, `ww_global`, `ww_keyed`, `ww_crc` ([ww_base](https://github.com/vhrdtech/ww_base), by git); standard library traits (`ww_gpio`, `ww_i2c`, ...; [ww_stdlib](https://github.com/vhrdtech/ww_stdlib), by git); `ww_self` (repo root) | own version per crate, the version is the API identity                      |
| 3. Framework          | API description: `ww_api` (the API crate prelude), `wire_weaver_derive`, `wire_weaver_core`; runtime: `wire_weaver`, `wire_weaver_client`, `wire_weaver_cli`, `ww_device`, `ww_link`, `ww_framer`, `ww_client_server`, `ww_timebase`, ... | shared `[workspace.package] version`, free to break Rust API                |
| 4. User API           | `my_device_api` and friends (see [folder structure](../api/folder_structure.md))                                                                                    | own version, the version is the API identity, checked on every connection |

Everything above layer 1 implements ShrinkWrap's traits. Base type crates depend on `shrink_wrap` directly. Trait
crates and user API crates depend on `ww_api`, which re-exports `shrink_wrap`, `ww_error` and `ww_version` with the
derive macros, and never on the runtime: `tests/layers_lint` fails an API crate (`layers.toml`'s `[api] crates`) whose
normal dependencies reach `wire_weaver` or another runtime crate. Server and client crates depend on `wire_weaver`,
which re-exports `ww_api`. Generated code refers to `shrink_wrap::...` through these re-exports, so a single
`shrink_wrap` version must be shared by the whole dependency graph of an application.

## Checklist before breaking something

1. Is it a wire change or only a Rust change? If unsure, serialize a few values before and after and compare the bytes
   (`to_ww_bytes()`), and run the [evolution checker](checker_tool.md).
2. Which layer is it in? Wire changes in `shrink_wrap`, `ww_framer`, `ww_link`, `ww_client_server` or server/client
   codegen affect every device - avoid them, and if unavoidable, batch them and mark them `Wire format:` in the
   changelog.
3. For `shrink_wrap` (and the base types of ww_base), list the reverse dependencies that need to be re-released.
4. Bump the right position: patch for compatible additions in `shrink_wrap` and API crates before 1.0, minor for
   everything else before 1.0.
5. Write the changelog entry, saying what users must change and whether deployed devices are affected.

## Layer 1: shrink_wrap

`shrink_wrap` is the foundation that every other crate and every user type is built on, so it is kept stable and
changes to it are rare and deliberate.

**Wire format changes** - anything that changes the bytes produced for an existing type (alignment, length
encoding, discriminant or flag layout, the meaning of an existing `derive_shrink_wrap` directive) breaks every
device, every host and every stored blob at once, regardless of any API version. Post 1.0 this is not allowed at all.
Before 1.0 it is allowed only with a strong reason, batched with other such changes, and listed under `### ⚠️
Breaking` in the changelog starting with `Wire format:`, so that it can't be mistaken for a Rust-only break. The
byte-level claims in the [SerDes](../serdes/shrink_wrap.md) pages ([wire format internals](../serdes/wire_format.md),
[showcase](../serdes/showcase.md), ...) must be re-verified in the same change.

**Rust API breaks** (`0.2` -> `0.3`) do not touch the wire, but they still ripple through the whole ecosystem: to
Cargo, `shrink_wrap 0.2` and `0.3` are unrelated crates with unrelated `SerializeShrinkWrap` traits. A type
from a `ww_stdlib` crate still built on 0.2 does not implement 0.3 traits, and can't be used inside a type or an API
built on 0.3. So every `ww_stdlib` crate, the framework and every user API crate has to be re-released together.
Therefore:

* Prefer additive changes (new types, new methods, new directives, new features). They do not break anything and
  are released as a patch version (`0.2.0` -> `0.2.1`), so the rest of the ecosystem picks them up without
  re-releasing. This is the one exception to the "every change bumps minor" rule.
* Collect breaking Rust API changes and release them together, rarely. When it happens, bump all `ww_stdlib` crates
  in the same release cycle.
* `shrink_wrap_derive` is versioned together with `shrink_wrap`, as the generated code is tightly coupled to it.

## Layer 2: ww_stdlib

`ww_stdlib` crates are meant to be shared between unrelated projects, so their types end up inside many
different APIs. Like an API root, each one has a [wire version](versions.md#the-wire-version) of its own, apart from its
crate version, declared in its `Cargo.toml`:

```toml
[package.metadata.wire_weaver]
wire = "w1.2"
```

Codegen reads it with the crate, every bundle and snapshot carries it per crate (`ww_self::ApiBundle::ext_wire`),
and `#[since]` in the crate names its revisions: `ww_board_info`'s `set_reworks` is `#[since = "w1.2"]` of
`ww_board_info`, whatever the wire version of the API that implements `BoardInfo`. A host compares such a marker with
the device's wire version of `ww_board_info`, from its introspection data. The same works for any crate without an API
root whose traits or types cross the wire, and API root crates declare theirs the same way (EVO-31).

* Wire-compatible change (following the [data type](rules.md) and [API](rules_api.md#adding-and-removing-resources) rules) -> bump the
  wire revision (`w1.2` -> `w1.3`) and mark what was added with it; the crate version takes the compatible position
  (patch before 1.0, minor after) when the Rust API is compatible too.
* Wire-incompatible change -> bump the wire line (`w2.0`) and the crate's breaking position. Every crate and user API
  that exposes the changed type or trait over the wire is then wire-incompatible too, and has to bump its own wire
  line when it upgrades. Prefer a new type or trait next to the old one.
* A Rust-only break (e.g. renaming a helper method, changing a `std` convenience impl) bumps the crate's breaking
  position, as Cargo needs, and leaves the wire version alone: the checker and the host compare a dependency's traits
  and types by its wire line (when both sides declare one), so the APIs using the crate keep their wire line. Crates
  that declare no wire version are still compared by crate version (protocol compatible versions). A device without
  introspection data that resolves a global trait path itself still matches the crate version the request carries
  (EVO-29).

`exact_units` is the bottom of this layer: the unit markers, `Dim`, `Magnitude`, `SIExpr` and `Fixed`, which `ww_si`
re-exports. A unit's identity on the wire includes its crate (a distinguished base such as `Sample` is `exact_units` + its marker name), so
moving a marker to another crate is a wire change, and a break in `exact_units` is a break in `ww_si` and everything
built on it.

Base type crates (`exact_units`, `ww_numeric`, `ww_si`, ...) are used by other `ww_stdlib` crates as well, so their breaking
changes cascade the same way `shrink_wrap` ones do, just over a smaller set of crates - check reverse dependencies in
the root `Cargo.toml` before breaking one. They live in their own repositories (exact_units, ww_base) and come by git:
a change lands there first, then `cargo update -p ww_si` takes it here, where `tests/stdlib_evolution` checks their
snapshots in the checkout `Cargo.lock` pins. `ww_version` and `ww_global` are special: `FullVersion`,
`CompactVersion` and `ApiHashPair` are exchanged during link setup, before any version could be checked, so they are
`final_structure` and must not change on the wire at all.

`ww_client_server` is the API model: it defines the request/event encoding that every generated server and client
speaks. Its version is sent to the host in `DeviceInfo::api_model_version`, and a wire break there is a wire break for
every user API, so it is treated with almost the same care as `shrink_wrap` - see [API model](versions.md#the-api-model).

## Layer 3: framework

The framework crates share one version and are free to break their Rust API: bump the minor version once per
release cycle and describe what users must change in the changelog. A user API crate built against `wire_weaver 0.5`
keeps working with a host or firmware built against `wire_weaver 0.6`, as long as both still use the same
`shrink_wrap` major version and the same wire protocol.

The exception is code that defines what goes on the wire:

* `ww_framer` (frame layout, heads, checksums, frame prefixes) and `ww_link` (message kinds, `DeviceInfo`,
  `LinkSetup`, each medium's `Framing`) - changing these breaks every device from every host. Such a break bumps the
  layer's generation in the [frozen hello](../transport/ww_link.md#the-frozen-hello), the line of the crate's wire
  version ([below](#generations-from-the-wire-line)), so peers on both sides of it fail with
  `Error::IncompatibleGeneration`, naming the layer, instead of a setup timeout. Only add new message kinds that old
  peers ignore; never change existing ones. The hello itself (EVO-23, 0.5) was such a break: `GetDeviceInfo` became
  `Hello`. The one before it was TR-15 (0.5): the setup token in `GetDeviceInfo` / `DeviceInfo` / `LinkSetup` /
  `LinkReady`, USB packets without the split-message CRC-16, UDP datagrams with a frame counter and a CRC-32 on every
  message. A device and a host on both sides of it don't connect over USB or UDP; RTT and WebSocket only miss the
  token, which is refused as well, so every firmware and host is rebuilt together.
* Server and client codegen in `wire_weaver_core` - how resources are indexed, how arguments and return values are
  wrapped. Changing it changes the wire for every user API without any user version changing, so it must stay
  byte-identical for the same API definition.
* The settings record format and store layout of `ww_settings` (see
  [settings stored on a device](rules_settings.md)).

These are wire changes even though they live in "free to break" crates, so they follow the layer 1 rules: avoid,
batch, and mark as `Wire format:` in the changelog.

## Layer 4: user API

Your API's versions follow [Versions and `#[since]`](versions.md#which-bump-a-change-needs). Below your traits and
types, the bytes are shaped by the layers above, and three of their versions reach your API:

* **The foundation layers** declare a wire line the same way your API does. Their line is the layer's generation, as
  the next section explains, and peers on different generations fail before anything evolvable is read.
* **Standard library crates** have wire lines of their own. A dependency on a new line of one is a new line of your
  API.
* **Choices of a firmware image** that are not part of its API travel apart, in `ImageFacts`, as
  [Rules for APIs](rules_api.md#choices-of-one-firmware-image) describes.

## Generations from the wire line

Four crates are the foundation every link stands on: `shrink_wrap` (the encoding), `ww_framer` (frames), `ww_link`
(link messages) and `ww_client_server` (the API model). A break in one of them would make the version exchange itself
unreadable, so link setup opens with the [frozen hello](../transport/ww_link.md#the-frozen-hello), plain bytes at
fixed positions with one **generation** byte per layer. Two peers whose generation of a layer differs stop right
there, with `Error::IncompatibleGeneration` naming the layer.

A generation is not a number of its own (EVO-71). Each of the four crates declares a wire version in its `Cargo.toml`
like every other crate whose bytes cross the wire, and its generation is that version's line:

```toml
# ww_link/Cargo.toml
[package.metadata.wire_weaver]
wire = "w1.0"
```

```rust
// ww_link/src/hello.rs
pub const GENERATION: u8 = shrink_wrap::generation_from_manifest!();
```

So a break of the layer is bumped in one place:

* A break bumps the line (`w1.0` -> `w2.0`), and the hello says 2. A compatible addition bumps the revision (`w1.1`),
  which the hello doesn't carry: additions are negotiated after it, in `DeviceInfo` and `LinkSetup`.
* `generation_from_manifest!()` reads the line at compile time: a `const fn` (`shrink_wrap::wire_line`) over
  `include_str!` of the calling crate's manifest. It needs no build script, works in `no_std`, and costs about 0.1 ms
  of compile time per crate. A missing or malformed line is a compile error.
* The evolution checker sees two of the four. `ww_client_server` and `ww_link` (`DeviceInfo`, `LinkSetup`,
  `ClientMeta`) have snapshots checked in `tests/stdlib_evolution`, so a break of a link payload asks for `w2.0`, and
  the hello's generation follows.
* `shrink_wrap`'s encoding and `ww_framer`'s frames have no API model the checker could compare. They stay guarded by
  the [conformance corpus](../serdes/conformance.md) and their own byte tests (`ww_link`'s
  `hello::tests::frozen_payload_bytes` holds the hello's bytes).

All four are on `w1.0` today, generation 1.

## The hub and version skew

The [ww hub](../transport/hub.md#version-skew-and-handover-srv-30) sits between the devices and programs built with
different WireWeaver releases. A PC therefore runs programs of several releases against one hub, and the hub adds
rules of its own:

* **The preamble is frozen.** Its bytes never change. New fields are new trailer entries with a new tag, which a
  reader that doesn't know them skips. So any client and any hub can exchange their versions and give a clear
  refusal.
* **The hub serves its own generations.** A client sends the generations of its link hello in the preamble. The hub
  serves every client whose link, `shrink_wrap` and API model generations are its own, so a wire-compatible change of
  any of them is invisible to it. After a breaking one, the hub keeps the previous generation's code for a while and
  lists it in its window. Programs built before the break keep working through a newer hub until they are rebuilt.
* **A client outside the window is refused** with its versions and the fix, never served half-way. A client from
  before the generations is judged by its `ww_link` and `ww_client_server` versions, by Cargo's SemVer rule.
* **The user API is end to end.** The hub reads only the envelope, never a user API. A change of your API is between
  the client and the device, as without a hub, and the hub doesn't need rebuilding for it.
* **`ww_hub_api` evolves like any API crate.** Additions are compatible, since an older hub answers `Unimplemented`;
  `Hub::info` and `Hub::handover` are frozen.
* **A newer hub replaces an older one.** A program that can host a newer hub than the running one has it hand over.
  Only a strictly newer `ww_hub` version replaces an older one, so a PC converges on its newest hub.
