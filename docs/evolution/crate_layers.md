---
level: advanced
---

# Changing WireWeaver itself

Your API sits on top of a stack of crates, and every byte it sends is shaped by all of them. This page is for changing
WireWeaver itself or a `ww_stdlib` crate. An application only needs [Versions and `#[since]`](versions.md) and the
rules for [data types](rules.md) and [APIs](rules_api.md) for its own [[API crate]].

Each crate has its own versioning rules, because a change travels differently depending on where it is made:

* A `shrink_wrap` break cascades to every other crate.
* A framework crate is free to break its Rust API.
* Some framework code defines bytes on the wire, although it lives in a "free to break" crate.

## The layers

| Layer                 | Crates                                                                                                                                                              | Versioning                                                                  |
|-----------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------|-----------------------------------------------------------------------------|
| 1. Wire format        | `shrink_wrap`, `shrink_wrap_derive`                                                                                                                                 | own version, changes rarely                                                 |
| 2. Shared API & types | `exact_units` (its own repository, the units and `Fixed` under `ww_si`); base types `ww_numeric`, `ww_si`, `ww_date_time`, `ww_version`, `ww_error`, `ww_global`, `ww_keyed`, `ww_crc` ([ww_base](https://github.com/vhrdtech/ww_base), by git); standard library traits (`ww_gpio`, `ww_i2c`, ...; [ww_stdlib](https://github.com/vhrdtech/ww_stdlib), by git); `ww_self` (repo root) | own version per crate, the version is the API identity                      |
| 3. Framework          | API description: `ww_api` (the API crate prelude), `wire_weaver_derive`, `wire_weaver_core`; runtime: `wire_weaver`, `wire_weaver_client`, `wire_weaver_cli`, `ww_device`, `ww_link`, `ww_framer`, `ww_client_server`, `ww_timebase`, ... | shared `[workspace.package] version`, free to break Rust API                |
| 4. User API           | `my_device_api` and friends (see [folder structure](../api/folder_structure.md))                                                                                    | own version, the version is the API identity, checked on every connection |

Everything above layer 1 implements the traits of [[ShrinkWrap]]. The crates depend on each other as follows:

* Base type crates depend on `shrink_wrap` directly.
* Trait crates and user [[API crates]] depend on `ww_api`, which re-exports `shrink_wrap`, `ww_error` and
  `ww_version` with the derive macros.
* An API crate never depends on the runtime. `tests/layers_lint` fails an API crate (`layers.toml`'s `[api] crates`)
  whose normal dependencies reach `wire_weaver` or another runtime crate.
* [[Server]] and [[client]] crates depend on `wire_weaver`, which re-exports `ww_api`.

Generated code refers to `shrink_wrap::...` through these re-exports. The whole dependency graph of an application
must therefore share a single `shrink_wrap` version.

## Checklist before breaking something

1. Decide whether it is a wire change or only a Rust change. If unsure, serialize a few values before and after,
   compare the bytes (`to_ww_bytes()`), and run the [[evolution checker]] ([the checker tool](checker_tool.md)).
2. Find the layer it is in. A wire change in `shrink_wrap`, `ww_framer`, `ww_link`, `ww_client_server` or the
   [[server]] and [[client]] codegen affects every device. Avoid such a change. If you can't, release it together
   with other wire changes, and mark it `Wire format:` in the changelog.
3. For `shrink_wrap` and the base types of ww_base, list the reverse dependencies that need to be re-released.
4. Bump the right position. Before 1.0, a compatible addition in `shrink_wrap` or an [[API crate]] bumps patch, and
   everything else bumps minor.
5. Write the changelog entry, saying what users must change and whether deployed devices are affected.

## Layer 1: shrink_wrap

`shrink_wrap` is the foundation that every other crate and every user type is built on. It is therefore kept
stable, and changes to it are rare and deliberate.

### Wire format changes

A [[wire format]] change is anything that changes the bytes produced for an existing type. Examples are alignment,
length encoding, the [[discriminant]] or flag layout, and the meaning of an existing `derive_shrink_wrap` directive.
Such a change breaks every device, every host and every stored blob at once, regardless of any API version.

After 1.0, a wire format change is not allowed at all. Before 1.0, it needs a strong reason and is released together
with other such changes. Its changelog entry goes under `### Breaking` and starts with `Wire format:`, so that
nobody mistakes it for a Rust-only break. The same change re-verifies the byte-level statements of the
[[SerDes|serdes]] pages ([SerDes](../serdes/shrink_wrap.md), [wire format internals](../serdes/wire_format.md),
[showcase](../serdes/showcase.md), ...).

### Rust API breaks

A Rust API break (`0.2` -> `0.3`) doesn't touch the wire, but it still ripples through the whole ecosystem. To Cargo,
`shrink_wrap 0.2` and `0.3` are unrelated crates with unrelated `SerializeShrinkWrap` traits. A type from a
`ww_stdlib` crate still built on 0.2 therefore can't be used inside a type or an API built on 0.3.

So every `ww_stdlib` crate, the framework and every user [[API crate]] has to be re-released together. Three habits
keep that rare:

* Prefer additive changes: new types, new [[methods]], new directives, new features. They break nothing and are
  released as a patch version (`0.2.0` -> `0.2.1`), so the rest of the ecosystem picks them up without
  re-releasing. This is the one exception to the "every change bumps minor" rule.
* Collect breaking Rust API changes and release them together, rarely. When it happens, bump all `ww_stdlib` crates
  in the same release cycle.
* `shrink_wrap_derive` is versioned together with `shrink_wrap`, as the generated code is tightly coupled to it.

## Layer 2: ww_stdlib

`ww_stdlib` crates serve unrelated projects, so their types end up inside many APIs. Like an API root, each one has
a [[wire version]] of its own ([the wire version](versions.md#the-wire-version)), apart from its [[crate version]].
The crate declares it in its `Cargo.toml`:

```toml
[package.metadata.wire_weaver]
wire = "w1.2"
```

### How a crate's wire version is used

Codegen reads the [[wire version]] with the crate. Every bundle and [[snapshot]] carries it per crate
(`ww_self::ApiBundle::ext_wire`). `#[since]` in the crate names the crate's own revisions. For example,
`ww_board_info`'s `set_reworks` is `#[since = "w1.2"]` of `ww_board_info`, whatever the wire version of the API that
implements `BoardInfo`.

A host compares such a `#[since]` with the device's wire version of `ww_board_info`, which it reads from the
[[introspection]] data. The same works for any crate without an API root whose traits or types cross the wire. API
root crates declare their wire version the same way (EVO-31).

### Which version a change bumps

* A wire-compatible change follows the [data type](rules.md) and
  [API](rules_api.md#adding-and-removing-resources) rules. It bumps the wire revision (`w1.2` -> `w1.3`) and marks
  what was added with it. When the Rust API is compatible too, the [[crate version]] takes the compatible position:
  patch before 1.0, minor after.
* A wire-incompatible change bumps the [[wire line]] (`w2.0`) and the crate's breaking position. Every crate and
  user API that exposes the changed type or trait over the wire becomes wire-incompatible too. It bumps its own wire
  line when it upgrades. Prefer a new type or trait next to the old one.
* A Rust-only break, such as renaming a helper [[method]] or changing a `std` convenience impl, bumps the crate's
  breaking position, as Cargo needs. It leaves the [[wire version]] alone.

The checker and the host compare a dependency's traits and types by its wire line when both sides declare one. The
APIs using the crate therefore keep their wire line after a Rust-only break. A crate that declares no wire version, at
two versions that are not protocol compatible, is compared by its two definitions, so a version bump that leaves a
type alone is no break (EVO-88). Only where a definition is not known on one side does the crate version decide, by
the rule for protocol compatible versions. A device without [[introspection]] data
resolves a [[global trait path]] itself. It still matches the crate version that the [[request]] carries (EVO-29).

### Base type crates

`exact_units` is the bottom of this layer. It holds the [[unit markers]], `Dim`, `Magnitude`, `SIExpr` and `Fixed`,
which `ww_si` re-exports. A unit's identity on the wire includes its crate: a distinguished base such as `Sample` is
`exact_units` plus the name of its unit marker. Moving a unit marker to another crate therefore changes its identity:
data that names the base by its crate names the new one. `#[moved_from(old_crate::path::Name)]` on the new `unit!`
line lets the [[evolution checker]] take the old marker for the moved one, still comparing what the two mean
([Moving or renaming a type](rules_api.md#moving-or-renaming-a-type)). A break in `exact_units` is a break in `ww_si`
and everything built on it.

Other `ww_stdlib` crates use the base type crates (`exact_units`, `ww_numeric`, `ww_si`, ...) too. Their breaking
changes therefore cascade like `shrink_wrap` ones, over fewer crates. Check the reverse
dependencies in the root `Cargo.toml` before you break one.

The base type crates live in their own repositories (exact_units, ww_base) and come by git. A change lands there
first. Then `cargo update -p ww_si` takes it into this repository, where `tests/stdlib_evolution` checks their
[[snapshots]] in the checkout `Cargo.lock` pins.

`ww_version` and `ww_global` are special. Peers exchange `FullVersion`, `CompactVersion` and `ApiHashPair` during
link setup, before any version could be checked. These types are therefore `final_structure` and must never change
on the wire.

### The API model

`ww_client_server` is the [[API model]]: it defines the encoding of [[requests]] and [[events]] that every generated
[[server]] and [[client]] speaks. Its version reaches the host in `DeviceInfo::api_model_version`. A wire break there
is a wire break for every user API. It is therefore treated with almost the same care as `shrink_wrap`, as
[the API model](versions.md#the-api-model) explains.

## Layer 3: framework

The framework crates share one version and are free to break their Rust API. Bump the minor version once per release
cycle, and describe in the changelog what users must change. A user [[API crate]] built against
`wire_weaver 0.5` keeps working with a host or firmware built against `wire_weaver 0.6`. This holds as long as both
use the same `shrink_wrap` major version and wire protocol.

The exception is code that defines what goes on the wire:

* `ww_framer` ([frame layout, heads, checksums and frame prefixes](../advanced/framer.md)) and `ww_link` (message
  kinds, `DeviceInfo`, `LinkSetup`, each [[medium]]'s `Framing`). Changing these breaks every device from every host.
* [[Server]] and [[client]] codegen in `wire_weaver_core`: how [[resources]] are indexed, and how arguments and return
  values are wrapped. Changing it changes the wire for every user API without any user version changing. It must
  therefore stay byte-identical for the same API definition.
* The [[settings record]] format and store layout of `ww_settings` (see
  [settings stored on a device](rules_settings.md)).

These are wire changes in "free to break" crates. The layer 1 rules apply: avoid them, release them together, and
mark them `Wire format:` in the changelog.

### Breaks of the framer and the link

A break of `ww_framer` or `ww_link` bumps the layer's [[generation]] in the
[frozen hello](../advanced/link_sessions.md#the-hello). The generation is the line of the crate's [[wire version]]
([below](#generations-from-the-wire-line)). Peers on both sides of a break then fail with
`Error::IncompatibleGeneration`, naming the layer, instead of a setup timeout. Only add new message kinds that old
peers ignore, and never change existing ones.

The hello itself was such a break: `GetDeviceInfo` became `Hello`. The break before it added the [[setup token]] to
link setup. It also dropped the CRC-16 of split USB messages and gave UDP [[datagrams]] a [[frame]] counter and a
CRC-32.
A device and a host on two sides of such a break don't connect, so every firmware and host is rebuilt together.

## Layer 4: user API

Your API's versions follow [Versions and `#[since]`](versions.md#which-bump-a-change-needs). Below your traits and
types, the layers above shape the bytes, and three of their versions reach your API:

* **The foundation layers** declare a [[wire line]] the same way your API does. Their line is the layer's
  [[generation]], as the next section explains. Peers on different generations fail before anything [[evolvable]]
  is read.
* **[[Standard library|standard library]] crates** have wire lines of their own. A dependency on a new line of one is
  a new line of your API.
* **Choices of a [[firmware image]]** that are not part of its API travel apart, in `ImageFacts`, as
  [Rules for APIs](rules_api.md#choices-of-one-firmware-image) describes.

## Generations from the wire line

Four crates are the foundation every link stands on: `shrink_wrap` (the encoding), `ww_framer` ([[frames]]),
`ww_link` (link messages) and `ww_client_server` (the [[API model]]). A break in one of them would make the version
exchange itself unreadable. Link setup therefore opens with the
[frozen hello](../advanced/link_sessions.md#the-hello): plain bytes at set positions, with one [[generation]] byte
per layer. Two peers whose generation of a layer differs stop right there, with `Error::IncompatibleGeneration`
naming the layer.

A generation is not a number of its own (EVO-71). Each of the four crates declares a [[wire version]] in its
`Cargo.toml`, like every other crate whose bytes cross the wire. Its generation is that version's line:

```toml
# crates/protocol/ww_link/Cargo.toml
[package.metadata.wire_weaver]
wire = "w2.0"
```

```rust
// crates/protocol/ww_link/src/hello.rs
pub const GENERATION: u8 = shrink_wrap::generation_from_manifest!();
```

So a break of the layer is bumped in one place:

* A break bumps the line (`w1.0` -> `w2.0`), and the hello says 2.
* A compatible addition bumps the revision (`w1.1`), which the hello doesn't carry. Peers negotiate additions after
  the hello, in `DeviceInfo` and `LinkSetup`.
* `generation_from_manifest!()` reads the line at compile time. It is a `const fn` (`shrink_wrap::wire_line`) over
  `include_str!` of the calling crate's `Cargo.toml`. It needs no build script, works in `no_std`, and costs about
  0.1 ms of compile time per crate. A missing or malformed line is a compile error.
* The [[evolution checker]] sees two of the four. `ww_client_server` and `ww_link` (`DeviceInfo`, `LinkSetup`,
  `ClientMeta`) have [[snapshots]] checked in `tests/stdlib_evolution`. A break of a link payload therefore asks for
  `w2.0`, and the hello's generation follows.
* `shrink_wrap`'s encoding and `ww_framer`'s frames have no API model the checker could compare. The
  [[conformance corpus]] ([conformance](../serdes/conformance.md)) and their own byte tests guard them instead.
  `ww_link`'s `hello::tests::frozen_payload_bytes` holds the hello's bytes.

`shrink_wrap` and `ww_framer` are on generation 1 today, `ww_link` on 2, and `ww_client_server` on 3.

## The hub and version skew

The [[hub]] ([ww hub](../advanced/hub_handover.md#version-skew)) sits between the devices and programs built with
different WireWeaver releases. A PC therefore runs programs of several releases against one hub, and the hub adds
rules of its own:

* **The preamble is frozen.** Its bytes never change. New fields are new trailer entries with a new tag, which a
  reader that doesn't know them skips. So any [[client]] and any hub can exchange their versions and give a clear
  refusal.
* **The hub serves its own generations.** A client sends the [[generations]] of its link hello in the preamble. The
  hub serves every client whose link, `shrink_wrap` and [[API model]] generations are its own. A wire-compatible change
  of any of them is therefore invisible to it. After a breaking one, the hub keeps the previous generation's code for
  a while and lists it in its window. Programs built before the break keep working through a newer hub until they are
  rebuilt.
* **A client outside the window is refused** with its versions and the fix, never served half-way. A client from
  before the generations is judged by its `ww_link` and `ww_client_server` versions, by Cargo's SemVer rule.
* **The user API is end to end.** The hub reads only the envelope, never a user API. A change of your API needs no
  hub rebuild.
* **`ww_hub_api` evolves like any [[API crate]].** Additions are compatible, since an older hub answers
  `Unimplemented`; `Hub::info` and `Hub::handover` are frozen.
* **A newer hub replaces an older one.** A program that can host a newer hub than the running one has it hand over.
  Only a strictly newer `ww_hub` version replaces an older one, so a PC converges on its newest hub.

## Where to go next

The next chapter, [Connecting in depth](../transport/overview.md), covers the [[transports]], the [[framer]] and the
[[link layer]] below every version exchange.
