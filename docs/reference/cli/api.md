---
level: advanced
---

# `ww api` { #ww-api }

`ww api` works on the source code of an [[API crate]] instead of a device. Only `ww api trait` reads a device. The other
commands parse the crate the same way that `ww_codegen!` does, so they need no device and no build. `ww` finds traits only in `src/lib.rs`. It resolves a dependency
reached through the re-export of another crate only for the ones that `wire_weaver` re-exports (`ww_version`,
`shrink_wrap`). It cannot load a crate whose version comes from the workspace.

```text title="ww api --help"
--8<-- "docs/generated/cli/api.txt"
```

## `ww api tree` and `ww api ast` { #ww-api-tree }

`ww api tree <path>` prints the same tree of [[resources]] as [`ww introspect`](devices.md#ww-introspect), for the
`#[ww_trait]` defined in the crate at `<path>`:

```ww
$ ww api tree examples/blinky_api
trait BlinkyApi blinky_api@0.1.0
├─ 0 fn led_on()
└─ 1 fn led_off()
```

`ww api ast <path>` prints the parsed API bundle in [RON](https://github.com/ron-rs/ron) format, which helps when you
debug the code generator or [[introspection]]. Both take `--name <Trait>` to pick the trait when the crate defines more than
one.

```text title="ww api tree --help"
--8<-- "docs/generated/cli/api_tree.txt"
```

```text title="ww api ast --help"
--8<-- "docs/generated/cli/api_ast.txt"
```

## `ww api trait` { #ww-api-trait }

`ww api trait` goes the other way: it prints the source of an [[API crate]] from a model. It connects like every
device command, or takes a saved model: a [[snapshot]] (`.ron`) or a bundle that a client cached (`.ww`). The output
is the root trait with its docs, the nested traits, the types and the units of the API.

```sh
ww api trait --out oven_api
ww api trait api_snapshots/oven_api_0_1_0.ron
```

With `--out`, the command writes `Cargo.toml` and `src/lib.rs` into the directory, and stops when one of them exists.
Notes on standard error name what the model doesn't tell. A part that a trait can't declare is an error with its name.
[From a prototype to a project](../../advanced/prototype_to_project.md) shows the steps that follow.

```text title="ww api trait --help"
--8<-- "docs/generated/cli/api_trait.txt"
```

## `ww api scaffold` { #ww-api-scaffold }

`ww api scaffold <path>` prints the [[server]] side of an API: a server struct, a stub for every [[handler]] with its
exact signature, and the matching `ww_codegen!` call. [[Methods]] and [[property]] getters and setters answer
`Unimplemented`. [[Stream]] and on-changed handlers do nothing, and no array index is valid. The output compiles as it
is, so a new firmware answers every [[request]] right away, and you fill the stubs in one by one.

The signatures of the handlers depend on the options of the code generator, so pass the same ones that the
`ww_codegen!` call uses. [Sync and async handlers](../../api/handlers.md) explains `--handler-model`,
[shared and exclusive handlers](../../api/shared_handlers.md) `--receiver-model`, [methods](../../api/methods.md)
`--method-model`, [properties](../../api/properties.md) `--property-model`, [constants](../../api/constants.md)
`--const-model`, and [optional items](../../api/optional_items.md) `--omit`, and [properties left
out of observing](../../advanced/observe_device.md#leaving-properties-out) `--not-observed`. With `--alloc`, handlers take and return
[[owned]] types, such as `String` instead of `&str` ([servers on a PC](../../advanced/hub_sharing.md#servers-on-a-pc)).

```sh
ww api scaffold examples/blinky_api --use-async -o firmware/src/server.rs
```

In a crate with [several roots](../../evolution/multi_line_host.md#several-lines-in-one-crate), `--root` takes the path
of the module. The printed `ww_codegen!` call and the comments of the scaffold name the root by that path, so the output
compiles as it is:

```sh
ww api scaffold tests/multi_root_api --root wire_v2::Thermo
```

```text title="ww api scaffold --help"
--8<-- "docs/generated/cli/api_scaffold.txt"
```

## `ww api line` { #ww-api-line }

A crate with several API roots has one root for each [[wire line]]. `ww api line new <path>` starts the next one. It
copies the module of the root on the highest line (or of the one that `--from wire_v2` names) to `src/wire_v3.rs` and
declares it in `src/lib.rs`. It lists `"wire_v3::Thermo" = "w3.0"` in `[package.metadata.wire_weaver.roots]` and keeps
the comments of `Cargo.toml`. Make the breaking change of the line in the new module after that.

`ww api line retire <path> wire_v1` removes a line that no device runs any more. It removes the entry from `roots` and
puts the module behind `#[cfg(feature = "retired_wire_v1")]`, with a new feature that nothing enables, so the module
file stays in the source. Its [[wire version]] moves to `[package.metadata.wire_weaver.retired_roots]`, which only lets
the module compile with the feature on; the checker does not read it.

The command also makes a breaking bump of the crate version. `--no-bump` leaves the version alone, and a root that you
never saved needs none. Run `ww api save` afterwards to record the removal. The command handles only roots in modules
of a single top-level file.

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
`#[derive_shrink_wrap]` type and [[unit marker]] struct (`pub struct Volt;`) defined there. Types in a `pub mod` at any
depth count, as do types re-exported from a module with `pub use`, each known by its path and name (`units::Volt`). The
result is a [snapshot](../../evolution/snapshots.md) in
`<path>/api_snapshots/<crate>_<major>_<minor>_<patch>.ron`, such as `ww_gpio/api_snapshots/ww_gpio_0_1_0.ron` in
ww_stdlib. Commit the [[snapshot]] and never change it afterwards.

```ww
$ ww api save ww_uart
saved ww_uart/api_snapshots/ww_uart_0_1_0.ron, 12 resources, 1 traits, 11 types (0 traits and 2 types not included)
```

A crate with several API roots gets a snapshot for each root instead,
`<path>/api_snapshots/<crate>_<major>_<minor>_<patch>.<module path>.<Trait>@w<line>.<revision>.ron`
(`multi_root_api_0_1_0.wire_v2.Thermo@w2.1.ron`). It holds the root and what the root reaches, and the command saves it
only when the root changed
([several API roots in one crate](../../evolution/checking_every_commit.md#a-crate-with-several-roots)).

A snapshot is a regular API bundle in RON. Its root carries the name of the crate and has one nested trait
[[resource]] for each trait. The snapshot includes the definitions from this crate. It names traits and types from
other crates only by crate version, path, name and signature. Save a snapshot of each of those crates too.

Running the command again does nothing if nothing changed. It writes only the snapshot of the version in `Cargo.toml`.
When the source changed since the last save, the command refreshes that snapshot, which is right only for a version
that you never published.

The snapshot of a released version never changes, not even for doc comments. Bump the version of the crate instead,
and save the snapshot of the new version ([evolution rules](../../evolution/versions.md#doc-comments)). A change to
documentation alone bumps the compatible position, so that tools can tell that better documentation is available. The
command saves a snapshot only when the version moved far enough since the snapshot of the previous version; `--force`
saves it anyway.

```text title="ww api save --help"
--8<-- "docs/generated/cli/api_save.txt"
```

## `ww api check` and `ww api diff` { #ww-api-check }

`ww api check <path>` is the [evolution checker](../../evolution/checker_tool.md). It compares the crate with its latest
[[snapshot]] and fails when the version did not move far enough for what changed. A breaking change needs the breaking
position, and anything else the compatible position, doc comments included. The checker names the rule that each
breaking change breaks. With `--strict`, a crate without a snapshot fails too.

The checker takes a crate with several API roots root by root, each against its own latest snapshot. `ww api save`
records a root that you removed from the `roots` table
([checking each root](../../evolution/checking_every_commit.md#a-crate-with-several-roots)). An [[API crate]] runs the
same check from a test of its own ([checking at every commit](../../evolution/checking_every_commit.md)).

`ww api diff <path>` compares the same versions and lists every change, doc comments included
([listing every change](../../evolution/checker_tool.md#listing-every-change)).

```text title="ww api check --help"
--8<-- "docs/generated/cli/api_check.txt"
```

```text title="ww api diff --help"
--8<-- "docs/generated/cli/api_diff.txt"
```

## Signatures and types known from snapshots

A signature is a hash of the full definition with its documentation, including everything that it refers to as if
nothing was left out (`ww_self::signature`). A host that restores a definition from the
[[snapshot]] of another crate checks that it is exactly the one left out. This catches a crate that changed without a
version bump. The [[client]] does the same when it compares its API with the API of a device. A skipped trait or type
with the same crate version but another signature makes the [[resources]] that use it incompatible.

A device leaves out of its [[introspection]] data the traits and types that the snapshots of its dependencies hold; its
own API crate's are [sent whole](../../api/introspection.md#leaving-out-the-devices-own-definitions). It refers to
the ones left out by crate version, name and signature, which makes the data much smaller. The data of
`examples/all_gpio_api` in ww_stdlib shrinks from 4363 to 72 bytes.

The code generator leaves a definition out only when the snapshots of the dependency hold exactly the same one. It
finds them in the source directory of the dependency, through `Cargo.lock`. An unpublished version of a crate that
changed after its last snapshot therefore stays in line. The hash of the API covers the data as sent. Generated clients
embed their own API in the same form.

A host puts the left-out definitions back after the download or after loading from its cache, and checks the
signatures. It does so through `ww_snapshots` ([finding snapshots](../../evolution/snapshots.md)). It looks in the
snapshots embedded in `ww` and the Python wheel, in the cache `~/.wire_weaver/snapshots/` and in the sources that Cargo
holds on the machine. Then it looks on crates.io or in the repository of the crate. A definition found nowhere stays
skipped: the host checks its resources by crate version and signature only, and a value of it is opaque.

In the wire_weaver repository, `just save-snapshots` saves the snapshots of `ww_tap`, `ww_timebase`, `ww_link`,
`ww_client_server` and the fixtures of the tests; ww_base and ww_stdlib save theirs in their own repositories. A test
(`wire_weaver_core`, `stdlib_evolution`) fails when any is out of date. A snapshot is RON for people to read, and its
header holds the SHA-256 of the [[ShrinkWrap]] bytes that it stands for (`// shrink_wrap sha256: ..`). Every reader
encodes the RON and refuses a mismatch, and `ww` embeds only the bytes.

## `ww api cache` and `ww api fetch` { #ww-api-cache }

`ww api cache PATH...` copies the [[snapshots]] of every crate under a path into the cache of the user,
`~/.wire_weaver/snapshots/`, after checking each one. The path is a checkout of `ww_stdlib`, the [[API crates]] of a
product, or an `api_snapshots/` directory itself.

`ww api fetch CRATE VERSION` finds the snapshot of one version of a crate and says where it found it. It looks through
everything that the host has: the snapshots embedded in `ww`, the cache and the sources that Cargo holds. Then it looks
on crates.io and in the GitHub repository that `~/.wire_weaver/sources.toml` names for the crate. `WW_OFFLINE=1` turns the fetch off.

```text title="ww api cache --help"
--8<-- "docs/generated/cli/api_cache.txt"
```

```text title="ww api fetch --help"
--8<-- "docs/generated/cli/api_fetch.txt"
```

## `ww api keep-superseded` and `ww api refresh-pins` { #ww-api-keep-superseded }

`ww api keep-superseded OLD.ron --current CUR.ron --into DIR` keeps the definitions that an earlier [[snapshot]] of a
crate version had and that its current snapshot no longer has. It keeps them in `DIR`, the
`api_snapshots/superseded/` of the crate. `ww api save` does the same by itself when it refreshes a snapshot in place.
Use this command for a refresh that happened before, with the earlier snapshot taken from the git log
([superseded definitions](../../nomicon/checker_dependency_changes.md#superseded-definitions-evo-68)).

`ww api refresh-pins CRATE [--snapshot FILE] [--accept-breaking] [--dry-run]` rewrites the pinned references in the
snapshot of the current version of a crate to what the source gives, and keeps every other byte. The pinned references
are the signatures of the definitions from other crates that the snapshot leaves out, and the versions of those crates.
The command serves a frozen fixture that follows its dependencies by path. It refuses a break of the wire unless you
add `--accept-breaking`
([a snapshot saved by an older wire_weaver](../../nomicon/checker_older_snapshots.md#a-snapshot-saved-by-an-older-wire_weaver-evo-70)).

```text title="ww api keep-superseded --help"
--8<-- "docs/generated/cli/api_keep_superseded.txt"
```

```text title="ww api refresh-pins --help"
--8<-- "docs/generated/cli/api_refresh_pins.txt"
```
