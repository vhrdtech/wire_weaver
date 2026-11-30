---
level: advanced
---

# `ww api` { #ww-api }

`ww api` works on the source code of an API crate instead of a device. The crate is parsed the same way that
`ww_codegen!` does it, so no device and no build are needed. Traits are only found in `src/lib.rs`, and a dependency
reached through the re-export of another crate is only resolved for the ones that `wire_weaver` re-exports
(`ww_version`, `shrink_wrap`). A crate with a version inherited from the workspace cannot be loaded.

```text title="ww api --help"
--8<-- "docs/generated/cli/api.txt"
```

## `ww api tree` and `ww api ast` { #ww-api-tree }

`ww api tree <path>` prints the same tree of resources as [`ww introspect`](devices.md#ww-introspect), for the
`#[ww_trait]` defined in the crate at `<path>`:

```ww
$ ww api tree examples/blinky_api
trait BlinkyApi blinky_api@0.1.0
├─ 0 fn led_on()
└─ 1 fn led_off()
```

`ww api ast <path>` prints the parsed API bundle in [RON](https://github.com/ron-rs/ron) format, which helps when you
debug code generation or introspection. Both take `--name <Trait>` to pick the trait when the crate defines more than
one.

```text title="ww api tree --help"
--8<-- "docs/generated/cli/api_tree.txt"
```

```text title="ww api ast --help"
--8<-- "docs/generated/cli/api_ast.txt"
```

## `ww api scaffold` { #ww-api-scaffold }

`ww api scaffold <path>` prints the server side of an API: a server struct, a stub for every handler with its exact
signature, and the matching `ww_codegen!` call. Methods and property getters and setters answer `Unimplemented`, stream
and on-changed handlers do nothing, and no array index is valid. The output compiles as it is, so a new firmware
answers every request right away, and you fill the stubs in one by one.

The signatures of the handlers depend on the options of the code generator, so pass the same ones that the
`ww_codegen!` call uses. [Sync and async handlers](../../api/handlers.md) explains `--handler-model`,
[shared and exclusive handlers](../../api/shared_handlers.md) `--receiver-model`, [methods](../../api/methods.md)
`--method-model`, [properties](../../api/properties.md) `--property-model`, [constants](../../api/constants.md)
`--const-model`, and [optional items](../../api/optional_items.md) `--omit`. With `--alloc`, handlers take and return
owned types, such as `String` instead of `&str` ([servers on a PC](../../advanced/hub_sharing.md#servers-on-a-pc)).

```sh
ww api scaffold examples/blinky_api --use-async -o firmware/src/server.rs
```

In a crate with [several roots](../../evolution/multi_line_host.md#several-lines-in-one-crate), `--root` takes the path
of the module, and the printed `ww_codegen!` call and the comments of the scaffold name the root by it, so the output
compiles as it is:

```sh
ww api scaffold tests/multi_root_api --root wire_v2::Thermo
```

```text title="ww api scaffold --help"
--8<-- "docs/generated/cli/api_scaffold.txt"
```

## `ww api line` { #ww-api-line }

A crate with several API roots has one root for each wire line. `ww api line new <path>` starts the next one: it copies
the module of the root on the highest line (or of the one that `--from wire_v2` names) to `src/wire_v3.rs`, declares it
in `src/lib.rs` and lists `"wire_v3::Thermo" = "w3.0"` in `[package.metadata.wire_weaver.roots]`, keeping the comments
of the manifest. Make the breaking change of the line in the new module after that.

`ww api line retire <path> wire_v1` removes a line that no device runs any more. It removes the entry from `roots` and
puts the module behind `#[cfg(feature = "retired_wire_v1")]`, with a new feature that nothing enables, so the module
file stays in the source. Its wire version moves to `[package.metadata.wire_weaver.retired_roots]`, which only lets the
module compile with the feature on; the checker does not read it. A breaking bump of the crate version comes with it
(`--no-bump` leaves the version alone, and a root that was never saved needs none). Run `ww api save` afterwards to
record the removal. Only roots in modules of a single top-level file are handled.

```sh
ww api line new tests/multi_root_api
ww api line retire tests/multi_root_api wire_v1
```

```text title="ww api line new --help"
--8<-- "docs/generated/cli/api_line_new.txt"
```

```text title="ww api line retire --help"
--8<-- "docs/generated/cli/api_line_retire.txt"
```

```text title="ww api line --help"
--8<-- "docs/generated/cli/api_line.txt"
```

## `ww api save` { #ww-api-save }

`ww api save <path>` saves every `#[ww_trait]` and `#[ww_api_root]` trait in the `src/lib.rs` of the crate, and every
`#[derive_shrink_wrap]` type and unit marker struct (`pub struct Volt;`) defined there. Types in a `pub mod` at any
depth count, as do types re-exported from a module with `pub use`, each known by its path and name (`units::Volt`). The
result is a [snapshot](../../evolution/snapshots.md) in
`<path>/api_snapshots/<crate>_<major>_<minor>_<patch>.ron`, such as `ww_gpio/api_snapshots/ww_gpio_0_1_0.ron` in
ww_stdlib. Commit the snapshot and never change it afterwards.

```ww
$ ww api save ww_uart
saved ww_uart/api_snapshots/ww_uart_0_1_0.ron, 12 resources, 1 traits, 11 types (0 traits and 2 types not included)
```

A crate with several API roots gets a snapshot for each root instead,
`<path>/api_snapshots/<crate>_<major>_<minor>_<patch>.<module path>.<Trait>@w<line>.<revision>.ron`
(`multi_root_api_0_1_0.wire_v2.Thermo@w2.1.ron`). It holds the root and what the root reaches, and it is saved only
when the root changed
([several API roots in one crate](../../evolution/checking_every_commit.md#a-crate-with-several-roots)).

A snapshot is a regular API bundle in RON. The root is named after the crate and has one nested trait resource for each
trait. Definitions from this crate are included, and traits and types from other crates are only referred to by crate
version, path, name and signature, so save a snapshot of each of those crates too.

Running the command again does nothing if nothing changed. Only the snapshot of the version in `Cargo.toml` is written.
When the source changed since it was saved, the command refreshes it, which is only right for a version that was never
published. The snapshot of a released version never changes, not even for doc comments: bump the version of the crate
instead ([evolution rules](../../evolution/versions.md#doc-comments); a change to documentation alone bumps the
compatible position, so that tools can tell that better documentation is available) and save the snapshot of the new
version. A snapshot is only saved when the version is bumped enough since the snapshot of the previous version;
`--force` saves it anyway.

```text title="ww api save --help"
--8<-- "docs/generated/cli/api_save.txt"
```

## `ww api check` and `ww api diff` { #ww-api-check }

`ww api check <path>` is the [evolution checker](../../evolution/checker_tool.md). It compares the crate with its latest
snapshot and fails when the version is not bumped enough for what changed: the breaking position for a breaking change,
the compatible position for anything else, doc comments included. It names the rule that each breaking change breaks.
With `--strict`, a crate without a snapshot fails too. A crate with several API roots is checked root by root, each
against its own latest snapshot, and `ww api save` records a root that was removed from the `roots` table
([checking each root](../../evolution/checking_every_commit.md#a-crate-with-several-roots)). An API crate runs the same
check from a test of its own ([checking at every commit](../../evolution/checking_every_commit.md)).

`ww api diff <path>` compares the same versions and lists every change, doc comments included
([listing every change](../../evolution/checker_tool.md#listing-every-change)).

```text title="ww api check --help"
--8<-- "docs/generated/cli/api_check.txt"
```

```text title="ww api diff --help"
--8<-- "docs/generated/cli/api_diff.txt"
```

## Signatures and types known from snapshots

A signature is a hash of the full definition with its documentation, including everything that it refers to, calculated
as if nothing was skipped (`ww_self::signature`). A definition that is restored from the snapshot of another crate can
then be checked to be exactly the one that was left out, which catches a crate that changed without a version bump. The
client does the same when it compares its API with the API of a device: a skipped trait or type with the same crate
version but another signature makes the resources that use it incompatible.

A device leaves the traits and types that are known from the snapshots of the crates it uses out of its introspection
data, and refers to them by crate version, name and signature, which makes the data much smaller. The data of
`examples/all_gpio_api` in ww_stdlib shrinks from 4363 to 72 bytes. The code generator leaves a definition out only when
the snapshots of the dependency, in its own source directory found through `Cargo.lock`, hold exactly the same one: a
version of a crate that was never published and changed after its snapshot was saved stays in line. The hash of the API
covers the data as sent. Generated clients embed their own API in the same form.

A host puts the left-out definitions back after the download or after loading from its cache, and checks the signatures,
through `ww_snapshots` ([finding snapshots](../../evolution/snapshots.md)). It looks in the snapshots embedded in `ww`
and the Python wheel, in the cache `~/.wire_weaver/snapshots/`, in the sources that Cargo holds on the machine, and then
on crates.io or in the repository of the crate. A definition that is found nowhere stays skipped: its resources are
checked by crate version and signature only, and a value of it is opaque.

In the wire_weaver repository, `just save-snapshots` saves the snapshots of `ww_tap`, `ww_timebase`, `ww_link`,
`ww_client_server` and the fixtures of the tests; ww_base and ww_stdlib save theirs in their own repositories. A test
(`wire_weaver_core`, `stdlib_evolution`) fails when any is out of date. A snapshot is RON for people to read, and its
header holds the SHA-256 of the shrink_wrap bytes that it stands for (`// shrink_wrap sha256: ..`). Every reader
encodes the RON and refuses a mismatch, and `ww` embeds only the bytes.

## `ww api cache` and `ww api fetch` { #ww-api-cache }

`ww api cache PATH...` copies the snapshots of every crate under a path (a checkout of `ww_stdlib`, the API crates of a
product, or an `api_snapshots/` directory itself) into the cache of the user, `~/.wire_weaver/snapshots/`, after
checking each one.

`ww api fetch CRATE VERSION` finds the snapshot of one version of a crate through everything that the host has (the
snapshots embedded in `ww`, the cache, the sources that Cargo holds), then on crates.io and in the GitHub repository
that `~/.wire_weaver/sources.toml` names for the crate, and says where it found it. `WW_OFFLINE=1` turns the fetch off.

```text title="ww api cache --help"
--8<-- "docs/generated/cli/api_cache.txt"
```

```text title="ww api fetch --help"
--8<-- "docs/generated/cli/api_fetch.txt"
```

## `ww api keep-superseded` and `ww api refresh-pins` { #ww-api-keep-superseded }

`ww api keep-superseded OLD.ron --current CUR.ron --into DIR` keeps, in `DIR` (the `api_snapshots/superseded/` of the
crate), the definitions that an earlier snapshot of a crate version had and that its current snapshot of the same
version no longer has. `ww api save` does the same by itself when it refreshes a snapshot in place; use this command for
a refresh that happened before, with the earlier snapshot taken from the history of git
([superseded definitions](../../nomicon/checker_dependency_changes.md#superseded-definitions-evo-68)).

`ww api refresh-pins CRATE [--snapshot FILE] [--accept-breaking] [--dry-run]` rewrites the pinned references of the
snapshot of the current version of a crate (the signatures of other crates' definitions that it leaves out, and the
versions of those crates) to what the source gives, and keeps every other byte. It is for a frozen fixture that follows
its dependencies by path. It is refused on a break of the wire unless you add `--accept-breaking`
([a snapshot saved by an older wire_weaver](../../nomicon/checker_older_snapshots.md#a-snapshot-saved-by-an-older-wire_weaver-evo-70)).

```text title="ww api keep-superseded --help"
--8<-- "docs/generated/cli/api_keep_superseded.txt"
```

```text title="ww api refresh-pins --help"
--8<-- "docs/generated/cli/api_refresh_pins.txt"
```
