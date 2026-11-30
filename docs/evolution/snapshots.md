---
level: advanced
---

# Snapshots

A [[snapshot]] is the API of one crate version, saved as a file. The checker compares a crate with its snapshots, and
a host uses them to put back the definitions a device leaves out of its introspection data. This chapter explains
what a snapshot holds, how its files are named, and where a host looks for one.

## Saving a snapshot

`ww api save` writes the snapshot of the version in `Cargo.toml` into the crate's `api_snapshots/`, and never touches
an older version's. It refreshes the current version's file when the source changed since. Before it saves, it runs
the check against the previous version's snapshot and refuses when the version is not bumped enough; `--force` saves
anyway. So in a crate that keeps a snapshot of every released version, each new snapshot is checked against the one
before.

A snapshot lists traits and types by their definitions, not by where the source declares them. Moving a type into a
`pub mod` and re-exporting it at the same path, or declaring items in another order, gives the same snapshot. The
traits, types and dependency crates appear in one canonical order: that of first use from the traits, then the types
nothing uses. The items of a trait, the fields of a struct and the variants of an enum keep the source's order, since
that order is the API. A snapshot saved in another order still compares as `no changes`, and the next `ww api save`
writes it once more in canonical order (`reformatted`).

## File names

A crate with one API root keeps one file per version, named after the crate and its version:
`blinky_api_0_1_0.ron`. A crate with several roots, one per wire line, keeps a file per root instead. Its name adds
the root's module path, its trait and its wire version, as the temperature logger's files show:

```text
thermo_api_2_1_0.wire_v1.Thermo@w1.1.ron
thermo_api_2_1_0.wire_v2.Thermo@w2.0.ron
thermo_api_4_0_0.wire_v1.Thermo@w1.2.removed
```

The figure in [Several wire lines](multi_line_host.md#the-temperature-loggers-lines) is drawn from these names. A
root's file follows a few rules:

* It holds the root and the traits and types the root reaches. A shared type that no root uses is in none of them.
* `#[since = "w1.2, w2.1"]` on a shared item is recorded as the revision of the file's own line.
* A root that didn't change since its previous snapshot gets no new file: the older one stays its latest. A doc
  comment changed counts as a change.
* A crate that had one root and now has several keeps its older whole-crate files. Each counts as an earlier snapshot
  of the root on the same line with the same trait name.
* A root with no earlier snapshot is saved unchecked. When the crate has older snapshots, `ww api save` warns, since
  a root that was renamed or moved matches none of them by name.
* A root that leaves the crate gets a `.removed` file, a one-line record of the version that retired it.
* A root on the [[design line]] gets a preliminary file like any other root. While it stays on `w0`, saving again
  replaces the file of the crate version without a bump.

A root's file checked by itself, or given to `--against`, is compared with that root alone.

## Embedding a crate's own snapshot

Some values travel with their description: a recording file that carries the bundle of the types it holds, or a
message that a reader decodes without the crate that defines it. The writer then needs its own crate's bundle as
bytes, and the API hash that names it. The macro `own_snapshot!()`, in `ww_api`'s prelude, provides both from the
crate's saved snapshot. Call it once in the types crate, at the top level of `lib.rs`:

```rust
--8<-- "tests/own_snapshot_api/src/lib.rs:embed"
```

The call defines two constants. `SNAPSHOT_BUNDLE` holds the shrink_wrap bytes of the bundle that the crate's
snapshot file stands for, the same bytes `ww_snapshots` encodes when it reads that file. `SNAPSHOT_API_HASH` is the
API hash of those bytes, the first 8 bytes of their SHA-256. The crate in the example has no API root: it is a crate
of plain wire types on the design line, and its saved snapshot holds those types.

The macro reads only the crate's own file, `api_snapshots/<crate>_<major>_<minor>_<patch>.ron`, when the crate
compiles. It walks no source, and it needs no build script. The crate's own definitions are in the bundle in full.
Types from other crates are named by crate, version and signature, as in any snapshot, and a reader takes their
definitions from those crates' own snapshots through the chain below. The bytes are therefore the same whether the
crate is a path, git or crates.io dependency: Cargo packages `api_snapshots/` with the crate unless its `include` or
`exclude` leaves the directory out.

A missing snapshot is a compile error that names `ww api save`. The macro does not compare the snapshot with the
source; the crate's evolution test does, and on the design line it fails when the source changed since the last
save. A crate with several API roots names one, `own_snapshot!(root = "wire_v2::Thermo")`, and gets the newest
snapshot of that root saved by its version or an earlier one.

## Finding the definitions of a dependency

A device does not send the definitions of the traits and types it takes from other crates. Its introspection data
names each one by the crate, the crate's version, the item's name and a signature, and leaves the definition out
(`SkippedFullVersion` in the model). That keeps the data small: ww_stdlib's `examples/all_gpio_api` goes from 4363 to
72 bytes. A host has to find those definitions again, from the dependency's snapshot.

Every crate keeps its own snapshots in its own repository: `ww_tap`, `ww_link`, `ww_timebase` and `ww_client_server`
in this one (`just save-snapshots`), the base crates in ww_base, the standard library's in ww_stdlib, `exact_units` in
its own. There is no central copy.

## The chain

The crate `ww_snapshots` finds the snapshot of a crate version through a chain of sources, in this order. The first
source that has it wins.

1. **Embedded sets.** An application embeds snapshots at build time (below). `ww` and the Python wheel embed the
   snapshot of every crate in their build's `Cargo.lock` that has an `api_snapshots/` directory, so a device built on
   the standard library is understood offline, with nothing installed but `ww`.
2. **Directories the caller names.** Codegen, `ww api save` and `ww api check` look in the `api_snapshots/` of the
   crates they walked, and nowhere else at compile time: a build depends only on its sources. Codegen leaves a
   definition out of a device's data only when the dependency's own snapshot has exactly the same one, so an
   unpublished crate that changed after its snapshot was saved stays in-line.
3. **The cache**, `~/.wire_weaver/snapshots/`. Codegen and `ww api save` put the snapshots they used there, so a
   device built on this machine is understood by every host on it. `ww api cache PATH...` adds every crate under a
   path (a checkout of `ww_stdlib`, a product's API crates).
4. **Cargo's sources on this machine.** The workspace a `Cargo.lock` above the current directory names, its members
   and `[patch]`es, then what Cargo fetched under `CARGO_HOME`: registry crates and git checkouts. A hit is copied
   into the cache.
5. **A fetch.** The crate's `.crate` archive from crates.io, else an archive of the GitHub repository
   `~/.wire_weaver/sources.toml` names for the crate. Only hosts fetch; the evolution checker never does. A miss is
   remembered for a day. A program built on `wire_weaver_client` fetches only with its `snapshot_fetch` feature, off
   by default; `ww`, its plugins built on `ww_plugin`, the hub and Python have it.
6. **Nothing.** The definition stays skipped. The resources that use it are checked by crate version and signature
   only, and a value of it is opaque (below).

`ww api fetch CRATE VERSION` walks the chain by hand and says where it found the snapshot:

```
$ ww api fetch ww_adc 0.3.0
ww_adc 0.3.0: embedded in ww
```

## What is trusted

A device's reference is the anchor. A definition from any source is put back only when the shape signature computed
from its bytes matches the one the device sent, whatever file or server it came from. No source can make a host
decode a value with another layout than the device wrote it with.

Every file read passes the same checks, wherever it came from: the header's SHA-256 (`// shrink_wrap sha256: ..`)
must match the bytes the RON encodes to, the snapshot must be of the crate and version its name says, and a crate
or definition name must be a plain identifier before it forms a path. Sizes and counts are bounded
(`ww_snapshots::limits`): a snapshot file, a fetched archive, the entries in it, the files kept from it, the
directories a Cargo scan visits. A fetch uses `rustls` only, with timeouts and a redirect limit, and reads the
archive in memory. The cache is a per-user directory and is read with the same checks as anything else.

A snapshot refreshed in place (an unpublished version saved again) may no longer hold the definition a device names
by its old signature. `ww api save` keeps the replaced definition in `api_snapshots/superseded/`, and every source of
the chain carries that directory along: the resolver looks there by signature, then in the
[definition cache](../nomicon/model_cache.md) of the host, then in the same version's snapshot in
the other sources. See [superseded definitions](../nomicon/checker_dependency_changes.md#superseded-definitions-evo-68).

## Model format

A snapshot file is the RON of a bundle of the API model (`ww_self`), and its `ww_self_version` names the format of
that model, `ww_self::VERSION`: not a crate version, but a number that moves whenever the model's shape changes (a
field, a variant, a type the model takes from exact_units or ww_base). Every reader checks it first. A file of another
format is refused with the step that fixes it, re-saving it with the current tool (`ww api save` in the crate at the
commit of that version):

```text
saved in model format 0.3.0, this tool reads 0.4.0: re-save it (`ww api save` in the crate at the commit of that version)
```

Old formats are not read: a stored snapshot is re-saved when the format moves. The test `model_format_frozen` of
`ww_snapshots` keeps the model's shape with its format in `ww_snapshots/tests/model_format.txt` and fails when the
model changes without a new `ww_self::VERSION`; after the bump, `WW_UPDATE_MODEL_FORMAT=1 cargo nextest run -p
ww_snapshots model_format` records the new shape.

## Sources and offline use

`~/.wire_weaver/sources.toml` says what a fetch may do. A missing file means crates.io only.

```toml
offline = true                      # no fetch at all; WW_OFFLINE=1 does the same for one run

[repositories]
my_api = { url = "https://github.com/owner/my_api", ref = "main" }   # a crate not on crates.io
```

A repository's archive is fetched at `ref`, the default branch when absent. Old versions' files never leave a
crate's `api_snapshots/`, so the default branch has every version's snapshot. Only GitHub repositories are fetched
from; for anything else, `ww api cache` a checkout. Every fetch logs one line naming the URL.

### Another root: `WIRE_WEAVER_HOME`

Everything a host keeps lives under one root, `~/.wire_weaver` by default: the cache, `sources.toml`, the
definition cache (`definitions/`) and the APIs that codegen and clients store. `WIRE_WEAVER_HOME=DIR` moves all of
it to `DIR`, for codegen, clients, `ww` and the hub alike.

The workspace's tests use both variables: `.config/test-home.sh`, a nextest setup script, points `WIRE_WEAVER_HOME`
(and the clock-sync state directory, `WW_STATE_DIR`) at a scratch directory and sets `WW_OFFLINE=1`. No test reads or
changes what the machine has, and none reaches the network. A test device puts its own introspection data into its
client's cache (`tests_common::api!`), as described in [introspection](../api/introspection.md).

## Embedding snapshots in an application

An application that must work offline embeds the snapshots at build time. A `build.rs` writes the set from the
workspace's `Cargo.lock`:

```rust
// build.rs
fn main() {
    ww_snapshots::build::workspace_set("stdlib_set.rs")
        .unwrap_or_else(|e| panic!("embedding API snapshots: {e:#}"));
}
```

The application includes it and registers it before it talks to a device:

```rust
static STDLIB: ww_snapshots::Set = include!(concat!(env!("OUT_DIR"), "/stdlib_set.rs"));

fn main() {
    ww_snapshots::embed(&STDLIB);
    // ...
}
```

Every crate the lock names that has an `api_snapshots/` directory is embedded, superseded definitions included,
each file checked at build time. The embedded set is the first source of the process-wide resolver,
`ww_snapshots::Resolver::global()`, which `wire_weaver_client` and everything on it use. A set embedded by one crate
is seen by every crate of the process.

## The opaque value

A value whose type reaches a definition the chain did not find cannot be decoded, and with the size of an unsized
type unknown, nothing after it in the same message can be either. The dynamic client then yields one opaque value for
the property, return value or stream item: the crate, its version, the type's name, the signature and the raw bytes
(`ww_self::Value::Opaque`). `ww` prints it with the fix:

```
<opaque my_api::Status 0.3.0 0x0a1f...: no snapshot of my_api 0.3.0, see `ww api fetch`>
```

Python gets a `ww.Opaque` object with the same fields. Sending a value into such a type is refused with the same
message. A device never sends an opaque value: it exists on the host only.

## Where to go next

* [Units by meaning](units_by_meaning.md) shows how the checker compares the units, scales and origins in snapshots.
* [Inside the checker](../nomicon/checker_signatures.md) explains the signatures that every definition
  in a snapshot carries.
