---
level: advanced
---

# Snapshots

A [[snapshot]] is the API of one [[crate version]], saved as a file. The checker compares a crate with its snapshots. A
host uses them to put back the definitions a device leaves out of its [[introspection]] data. This chapter explains
what a snapshot holds, how its files are named, and where a host looks for one.

## Saving a snapshot

`ww api save` writes the [[snapshot]] of the version in `Cargo.toml` into the crate's `api_snapshots/`, and never
touches an older version's. It refreshes the current version's file when the source changed since. Before it saves, it
runs the check against the previous version's snapshot and refuses when the version is not bumped enough; `--force`
saves anyway. So in a crate that keeps a snapshot of every released version, each new snapshot is checked against the
one before.

A snapshot lists traits and types by their definitions, not by where the source declares them. Moving a type into a
`pub mod` and re-exporting it at the same path, or declaring items in another order, gives the same snapshot.

The traits, types and dependency crates appear in one canonical order. It is the order of first use from the traits,
followed by the types nothing uses. The items of a trait, the fields of a struct and the variants of an enum keep the
source's order. That order is the API. A snapshot saved in another order still compares as `no changes`, and the next
`ww api save` writes it once more in canonical order (`reformatted`).

A snapshot also keeps the crate's settings groups, the structs that derive `ww_settings::Settings`: each field with
its slot and type, the retired slots and each default as written in the source. A crate with settings groups and no
API root is saved like a crate of types. Groups are in the snapshot only, never in a device's [[introspection]] data,
and the checker compares them by the [rules for stored settings](rules_settings.md#what-the-checker-enforces).

It keeps the crate's moved types too: each struct, enum or unit marker with a `#[moved_from]`, and the places it
names. They are in the snapshot only, so a dependent's check finds them there ([Moving or renaming a
type](rules_api.md#moving-or-renaming-a-type)).

Definitions of other crates are references: the crate, its version, the name and a signature. A framework crate
whose few wire types need no snapshots of their own says so in its `Cargo.toml`, as `ww_api` does:

```toml
[package.metadata.wire_weaver]
snapshots = false
```

Snapshots of other crates then hold the full definitions of its types and traits, as a device sends them.

## File names

A crate with one API root keeps one file per version, named after the crate and its version:
`blinky_api_0_1_0.ron`. A crate with several roots, one per [[wire line]], keeps a file per root instead. Its name adds
the Rust path to the root, its trait and its [[wire version]], as the temperature logger's files show:

```text
thermo_api_2_1_0.wire_v1.Thermo@w1.1.ron
thermo_api_2_1_0.wire_v2.Thermo@w2.0.ron
thermo_api_4_0_0.wire_v1.Thermo@w1.2.removed
```

The figure in [Several wire lines](multi_line_host.md#the-temperature-loggers-lines) is drawn from these names. A
root's file follows a few rules:

* It holds the root and the traits and types the root reaches. A shared type that no root uses is in none of them.
* `#[since = "w1.2, w2.1"]` on a shared item becomes the revision of the file's own line in that file.
* A root that didn't change since its previous [[snapshot]] gets no new file: the older one stays its latest. A changed
  doc comment counts as a change.
* A crate that had one root and now has several keeps its older whole-crate files. Each counts as an earlier snapshot
  of the root on the same line with the same trait name.
* `ww api save` saves a root with no earlier snapshot unchecked. When the crate has older snapshots, `ww api save`
  warns, since a root that was renamed or moved matches none of them by name.
* A root that leaves the crate gets a `.removed` file, a one-line record of the version that retired it.
* A root on the [[design line]] gets a preliminary file like any other root. While it stays on `w0`, saving again
  replaces the file of the [[crate version]] without a bump.

When you check a root's file by itself, or give it to `--against`, the checker compares it with that root alone.

## The index of a snapshots directory

`ww api save` also writes `api_snapshots/index.toml`. It lists every file of the directory, subdirectories included,
with its SHA-256. No reader takes it for a snapshot: snapshots end in `.ron`, `.removed`, `.ww`, `.leftout`, or `.swb`, and the
index is the only `.toml` file there. Its first field, `index_format`, says which layout it has. A tool that reads
another format refuses it and asks for `ww api save` again.

The index exists for builds. Codegen (`ww_codegen!`) and `snapshot_set!()` read snapshots while a crate compiles.
They make the crate depend on each snapshot file they read, and on the index of every directory they looked in,
including one where they found nothing. Cargo then compiles the crate again when one of these files changes or
disappears. Saving a new snapshot rewrites the index, so the next compile also sees a snapshot that is new in a
directory the crate looked in.

A directory without an index is not an error, for example the checkout of a crate saved before the index existed.
Only the files a build read from it are tracked there, so a file added later is seen only once something else makes
the crate compile again. `ww api check` fails when the index doesn't match its directory, for example after a file
was copied in by hand, a device bundle included. Saving the snapshots again rewrites it. `ww api refresh-pins` and
`ww api keep-superseded` keep an index current when they change a file.

## Embedding a crate's own snapshot

Some values travel with their description. A log file can carry the bundle of the types it holds, and a reader can
decode a message without the crate that defines it. The writer then needs its own crate's bundle as
bytes, and the API hash that names it. The macro `own_snapshot!()`, in `ww_api`'s prelude, provides both from the
crate's saved [[snapshot]]. Call it once in the types crate, at the top level of `lib.rs`:

```rust
--8<-- "tests/own_snapshot_api/src/lib.rs:embed"
```

The call defines two `const` items. `SNAPSHOT_BUNDLE` holds the [[ShrinkWrap]] bytes of the bundle that the crate's
snapshot file stands for. They are the same bytes that `ww_snapshots` encodes when it reads that file.

`SNAPSHOT_API_HASH` is the API hash of those bytes, the first 8 bytes of their SHA-256 hash. The crate in the example
has no API root. It is a crate of plain wire types on the [[design line]], and its saved snapshot holds those types.

The macro reads only the crate's own file, `api_snapshots/<crate>_<major>_<minor>_<patch>.ron`, when the crate
compiles. It walks no source, and it needs no build script. The crate's own definitions are in the bundle in full.

The bundle names types from other crates by crate, version and signature, as any snapshot does. A reader takes their
definitions from those crates' own snapshots through the chain below. The bytes are therefore the same whether the
crate is a path, git or crates.io dependency. Cargo packages `api_snapshots/` with the crate unless its `include` or
`exclude` leaves the directory out.

A missing snapshot is a compile error that names `ww api save`. The macro does not compare the snapshot with the
source; the crate's evolution test does. On the design line, that test fails when the source changed since the last
save. A crate with several API roots names one, `own_snapshot!(root = "wire_v2::Thermo")`, and gets the newest
snapshot of that root saved by its version or an earlier one.

## Embedding a bundle made from the source

A saved [[snapshot]] can lag behind the source. Between two releases, a writer that embeds its saved snapshot names
types that its build no longer writes. The macro `source_bundle!()`, also in `ww_api`'s prelude, makes the bundle from
the source instead, when the crate compiles:

```rust
--8<-- "tests/source_bundle_api/src/lib.rs:embed"
```

The call defines `SOURCE_BUNDLE`, the [[ShrinkWrap]] bytes of the bundle, and `SOURCE_API_HASH`, their API hash. The
macro walks the crate's source as `ww api save` does. It then walks the source of every crate whose definitions the
bundle names, and puts those definitions back in-line. A reader decodes the bytes with nothing else at hand: no crate
and no snapshot. In the example, the definition of `Millis` comes from the source of `exact_units`.

The macro reads every crate at the commit or version that the build's `Cargo.lock` pins. When the crate is a git
dependency of another workspace, that is the other workspace's lock, not the one in the crate's checkout. The macro
runs inside rustc, which knows the crates that Cargo compiled (`--extern` and the dep-info files). The walker checks a
lock against them before it uses it, as for the codegen macros. A build script has no such view of the build, so it
cannot make this bundle (see [Reading source from a build script](../api/traits.md#reading-source-from-a-build-script)).

A definition that cannot be put back is a compile error that names it. That happens when the crate's source has no
definition with the signature the bundle names. `source_bundle!(root = "wire_v2::Thermo")` makes the bundle of one root
of a crate with several.

## Embedding the bundle of one type

A program that lets another one show and edit its settings sends a description of one struct, not of a whole crate.
The macro `type_bundle!(..)`, also in `ww_api`'s prelude, is an expression that gives the bundle of one struct or enum:

```rust
--8<-- "tests/source_bundle_api/src/lib.rs:type_bundle"
```

The bytes hold only the definitions that the type reaches, all in-line and with their docs. The path starts at the crate
root. A type of another crate, or one with type or const parameters, is a compile error. The root of the bundle has no
items, and its name is the type's name. `ApiBundleOwned::described_type` of `ww_self` finds the type by it. The reader
first checks the bundle and fills in generic types with `ww_self::generics::prepare`, as for any bundle from outside. It
then takes values apart with `ValueOwned`, or reads and writes them as JSON and TOML with the `Codec` of `ww_json`.

## The crate's wire version

A writer that stores a crate's values names the crate's wire version beside them, as a tape's `TypeRef::wire` does.
The call `source_bundle!()` also defines `SOURCE_WIRE`: the wire version that `ww api check` reads from the crate's
`Cargo.toml`, or `None` when the crate declares none. A crate without `source_bundle!()`, such as one that embeds its
saved snapshot, reads the same line with `wire_version!()`:

```rust
--8<-- "tests/source_wire_api/tests/it/main.rs:wire_version"
```

The two replace a hand-written `VERSION` constant, which could name another line than the one the checker reads.
`wire_version!()` refuses a crate that declares no line: the call is a compile error that says what to add.
`wire_version!(root = "wire_v2::Thermo")` reads the line of one root of a crate with several.

## Finding the definitions of a dependency

A device does not send the definitions of the traits and types it takes from other crates. Its [[introspection]] data
names each one by the crate, the crate's version, the item's name and a signature. It leaves the definition out
(`SkippedFullVersion` in the model). That keeps the data small: ww_stdlib's `examples/all_gpio_api` goes from 4363 to
72 bytes. A host has to find those definitions again, from the dependency's [[snapshot]].

Every crate keeps its own snapshots in its own repository, and there is no central copy:

* `ww_tap`, `ww_link`, `ww_timebase` and `ww_client_server` in this one (`just save-snapshots`);
* the base crates in ww_base;
* the [[standard library]]'s crates in ww_stdlib;
* `exact_units` in its own repository.

## The chain

The crate `ww_snapshots` finds the [[snapshot]] of a [[crate version]] through a chain of sources, in this order. The first
source that has it wins.

1. **Embedded sets.** An application embeds snapshots at build time (below). `ww` and the Python wheel embed the
   snapshot of every crate in their build's `Cargo.lock` that has an `api_snapshots/` directory. So `ww` understands
   a device built on the [[standard library]] offline, with nothing else installed.
2. **Directories the caller names.** Codegen, `ww api save` and `ww api check` look in the `api_snapshots/` of the
   crates they walked. They look nowhere else at compile time, so a build depends only on its sources. Codegen leaves
   a definition out of a device's data only when the dependency's own snapshot has exactly the same one. An
   unpublished crate that changed after you saved its snapshot therefore stays in-line.
3. **The cache**, `~/.wire_weaver/snapshots/`. Codegen and `ww api save` put the snapshots they used there, so every
   host on this machine understands a device built on it. `ww api cache PATH...` adds every crate under a path, such
   as a checkout of `ww_stdlib` or a product's [[API crates]]. The cache keeps them in binary form, a `.sws` file
   per crate version: the shrink_wrap bytes behind a header with the model format, the length, the RON file's hash
   and a SHA-256 over all of it. Reading one decodes the bytes instead of parsing RON. A `.ron` file an older build
   put there is read and rewritten as `.sws`, and a damaged file, or one of another model format, counts as missing
   and is replaced.
4. **Cargo's sources on this machine.** First comes the workspace that a `Cargo.lock` above the current
   directory names, with its members and `[patch]`es. Then come the registry crates and git checkouts that Cargo
   fetched under `CARGO_HOME`. A registry crate is opened by its name and version first, and the git checkouts
   are read only when none has the snapshot. `ww_snapshots` adds a hit to the cache, and
   replaces no snapshot the cache has. The packages of each git checkout Cargo finished are read once and kept in
   `~/.wire_weaver/snapshots/cargo_checkouts.txt`, so a lookup that finds nothing costs milliseconds instead of a
   read of every manifest under `CARGO_HOME`.
5. **A fetch.** The crate's `.crate` archive from crates.io, else an archive of the GitHub repository
   `~/.wire_weaver/sources.toml` names for the crate. Only hosts fetch; the [[evolution checker]] never does. A miss is
   remembered for a day. A program built on `wire_weaver_client` fetches only with its `snapshot_fetch` feature,
   off by default; `ww`, its plugins built on `ww_plugin` and Python have it, and so has a hub that one of them
   runs. A program that [serves as the hub itself](../advanced/hub_sharing.md#the-hub-process) decides with the
   same feature.
6. **Nothing.** The definition stays skipped. Compatibility checks compare the [[resources]] that use it by
   crate version and signature only, and a value of it is opaque (below).

`ww api fetch CRATE VERSION` walks the chain by hand and says where it found the snapshot:

```console
$ ww api fetch ww_adc 0.3.0
ww_adc 0.3.0: embedded in ww
```

## What is trusted

A device's reference is the anchor. A host puts back a definition from any source only when the [[shape signature]]
computed from its bytes matches the one the device sent. Which file or download it came from makes no difference. No
source can make a host decode a value with another layout than the device wrote it with.

Every file read passes the same checks, wherever it came from:

* The header's SHA-256 (`// shrink_wrap sha256: ..`) must match the bytes the RON encodes to.
* The [[snapshot]] must be of the crate and version its name says.
* A crate or definition name must be a plain identifier before it forms a path.

`ww_snapshots::limits` sets upper limits on sizes and counts. They cover a snapshot file, a fetched archive, the entries
in it, the files kept from it and the directories a Cargo scan visits. A fetch uses `rustls` only, with its `ring`
provider, timeouts and a redirect limit, and reads the archive in memory. The cache is a per-user directory, read with the same checks as
anything else.

A snapshot refreshed in place (an unpublished version saved again) may no longer hold the definition a device names by
its old signature. `ww api save` keeps the [[replaced definition|superseded definition]] in `api_snapshots/superseded/`,
and every source of the chain carries that directory along. The resolver looks there by signature, then in the
[definition cache](../nomicon/model_cache.md) of the host, then in the same version's snapshot in the other sources. See
[superseded definitions](../nomicon/checker_dependency_changes.md#superseded-definitions-evo-68).

A snapshot names the definitions of its dependencies by signature too, and the resolver follows those signatures. It
finds a definition even when only the snapshot of a dependency is of another revision.

## Device bundles

The same chain finds the introspection data of a device that does not send it, by API hash. Each source keeps these
bundles in a `bundles/` directory beside its snapshots: a crate in `api_snapshots/bundles/`, the cache in
`~/.wire_weaver/snapshots/bundles/`. A bundle file holds the bytes a device would send, uncompressed, and its name
carries the hash: `<crate>_<x>_<y>_<z>.<hash>.swb`. Every reader checks the bytes against the name, and the device's
report decides which hash a host asks for. See [introspection data](../api/introspection.md#api-hashes-and-the-cache).

## Model format

A [[snapshot]] file is the RON of a bundle of the [[API model]] (`ww_self`). Its `ww_self_version` names the format of that
model, `ww_self::VERSION`. This is not a [[crate version]], but a number that moves whenever the model's shape changes. A
change to a field, a variant, or a type the model takes from exact_units or ww_base moves it. Every reader checks it
first.

A reader refuses a file of another format and names the fix, re-saving it with the current tool:

```text
saved in model format 0.3.0, this tool reads 0.4.0: re-save it (`ww api save` in the crate at the commit of that version)
```

No reader reads old formats: you re-save a stored snapshot when the format moves. The test `model_format_frozen` of
`ww_snapshots` keeps the model's shape with its format in `crates/model/ww_snapshots/tests/model_format.txt`. It fails when the
model changes without a new `ww_self::VERSION`. After the bump, `WW_UPDATE_MODEL_FORMAT=1 cargo nextest run -p
ww_snapshots model_format` records the new shape.

## Sources and offline use

`~/.wire_weaver/sources.toml` says what a fetch may do. A missing file means crates.io only.

```toml
offline = true                      # no fetch at all; WW_OFFLINE=1 does the same for one run

[repositories]
my_api = { url = "https://github.com/owner/my_api", ref = "main" }   # a crate not on crates.io
```

A fetch takes a repository's archive at `ref`, or at the default branch when `ref` is absent. Old versions' files
never leave a crate's `api_snapshots/`, so the default branch has every version's [[snapshot]]. A fetch reaches only
GitHub repositories; for anything else, `ww api cache` a checkout. Every fetch logs one line naming the URL.

### Another root: `WIRE_WEAVER_HOME`

Everything a host keeps lives under one root, `~/.wire_weaver` by default: the cache, `sources.toml`, the definition
cache (`definitions/`) and the APIs that codegen and [[clients]] store. `WIRE_WEAVER_HOME=DIR` moves all of it to
`DIR`, for codegen, clients, `ww` and the [[hub]] alike.

The workspace's tests use both variables. `.config/test-home.sh`, a nextest setup script, sets `WIRE_WEAVER_HOME` and
the clock-sync state directory, `WW_STATE_DIR`, to a scratch directory. It also sets `WW_OFFLINE=1`. No test reads or
changes what the machine has, and none reaches the network. A test device puts its own [[introspection]] data into its
client's cache (`tests_common::api!`), as described in [introspection](../api/introspection.md).

## Embedding snapshots in an application

An application that must work offline embeds the [[snapshots]] when it compiles. The macro `ww_api::snapshot_set!()`
reads them from the crates of the build's `Cargo.lock` and gives a `ww_snapshots::Set`. The application registers the
set before it talks to a device:

```rust
--8<-- "tests/snapshot_set/tests/it/main.rs:embed"
```

```rust
fn main() {
    ww_snapshots::embed(&SNAPSHOTS);
    // ...
}
```

The macro embeds every crate the lock names that has an `api_snapshots/` directory. It includes the
[[superseded definitions]] and checks each file when the crate compiles. The calling crate depends on `ww_snapshots`,
which the expression names. `snapshot_set!(siblings_of = "ww_std_cli")` also embeds every crate with snapshots at the
top of the repository that package comes from. `ww` uses it to embed the whole [[standard library]], also the crates
no command depends on.

The macro runs inside rustc, so it reads the lock that the build uses, checked against the crates Cargo compiled. That
holds also when the application is a git dependency of another workspace. The crate compiles again when the lock, a
file it read or the [index](#the-index-of-a-snapshots-directory) of a crate's `api_snapshots/` changes, so a snapshot
saved into a crate already in the set is seen at the next compile.

The embedded set is the first source of the process-wide resolver, `ww_snapshots::Resolver::global()`, which
`wire_weaver_client` and everything on it use. Every crate of the process sees a set that one crate embedded.

## The opaque value

No reader can decode a value whose type reaches a definition the chain did not find. The size of an unsized type is
then unknown, so nothing after it in the same message decodes either. The [[dynamic client]] then yields one opaque
value for the [[property]], return value or [[stream]] item. It holds the crate, its version, the type's name, the
signature and the raw bytes (`ww_self::Value::Opaque`). `ww` prints it with the fix:

```text
<opaque my_api::Status 0.3.0 0x0a1f...: no snapshot of my_api 0.3.0, see `ww api fetch`>
```

Python gets a `ww.Opaque` object with the same fields. The [[client]] refuses to send a value of such a type, with the
same message. A device never sends an opaque value: it exists on the host only.

## Where to go next

* [Units by meaning](units_by_meaning.md) shows how the checker compares the units, scales and [[origins]] in
  [[snapshots]].
* [Inside the checker](../nomicon/checker_signatures.md) explains the signatures that every definition
  in a snapshot carries.
