---
level: advanced
---

# Versions and `#[since]`

[Changing your API](../basic/changing_your_api.md) gave blinky one new [[method]] and two new versions. This chapter
explains what those versions decide, and what `#[since]` tells a host that meets an older device. It also covers
[[wire line]] 0, where an API lives before its first release.

The chapters of this part follow one API through its whole life: a temperature logger in [`tests/thermo_api/src/lib.rs`]. It
went through three [[wire lines]] and seven released versions of its crate, and the repository keeps a
[[snapshot]] of each. The simulated firmware of every line is in [`tests/thermo_devices/src/lib.rs`], and a host driver that
talks to all of them is in [`tests/thermo/src/lib.rs`]. Run the driver's tests to see every line connect:

```console
$ cargo nextest run -p thermo
```

## Two versions for two jobs

An [[API crate]] carries two versions. The **[[crate version]]** is Cargo's: it follows SemVer for the Rust code built
against the crate. The **[[wire version]]** is what devices and hosts compare when they connect. Link setup connects a
device and a host on the same [[wire line]], whatever their crate versions, and refuses another line.

The two move apart on purpose. A new trailing argument with a default keeps every byte, so old and new devices still
talk. Yet every call and every [[handler]] changes its signature. A field widened from `u8` to `u16` compiles everywhere,
yet breaks the wire. One version number could not say both.

The crate's name and version still travel in link setup, for display in logs and tools. The name also tells APIs
apart: a host whose [[client]] was generated from another API crate is refused. Nothing decides on the crate version's
numbers.

## The wire version

An [[API crate]] with one root declares its [[wire version]] in its `Cargo.toml`. The thermometer of the Basic part is at the
first revision of line 1:

```toml
--8<-- "examples/thermometer_api/Cargo.toml:wire"
```

The notation is `wL.R`: line `L`, revision `R`. A wire-compatible addition bumps the revision, from `w1.0` to `w1.1`.
A wire break starts the next line at `w2.0`. The `w` belongs to the notation, so a [[crate version]] can never be taken
for a wire version: `1.0`, `w1.0.0` and `0.1.0` are refused.

Codegen turns the declaration into a Rust `const` next to the API root, `THERMO_WIRE_VERSION`, beside `THERMO_FULL_GID`
with the crate's name and version. Firmware passes both to its link configuration, as blinky's does in
[`examples/blinky_device/src/lib.rs`]:

```rust
--8<-- "examples/blinky_device/src/lib.rs:link_config"
```

A generated [[client]] takes its own pair from the same two `const` items. A full client needs the root's wire version, so
`ww_codegen!` stops with an error when the root trait is a plain `#[ww_trait]`.

Every crate whose traits or types cross the wire declares a wire version the same way, [[standard library]] crates
included. [Crate layers](crate_layers.md) shows how those versions stack.

## What link setup decides

When a host connects, the device reports its [[wire version]] and the host sends its own. Link setup then decides on the
line alone:

* **The same line connects, whatever the revisions.** A `w2.4` host talks to a `w2.3` device and the other way
  round. The host refuses items that are newer than the device, as the next section shows.
* **Another line is refused on both sides.** The host fails with `Error::IncompatibleDeviceProtocol`, which names
  both lines and who should update. The device answers `Disconnect(IncompatibleVersion)`.
* **A host without generated code connects to any line.** The [[dynamic client]], `ww` and Python read the device's
  [[introspection]] data and need no wire version.

The device leaves definitions of published crates out of its [[introspection]] data, and an older host may have no
snapshot of a newer one. The line decides there too, crate by crate. On the same line the host sends the call, and
one warning names the definitions it didn't find. It refuses a definition from another line, from another revision of
`w0`, or from the same crate version with another signature.

A host that must talk to devices of several [[wire lines]] carries one [[client]] per line.
[Several wire lines](multi_line_host.md) builds such a host.

## `#[since]`: what an older device has

Inside a line, a newer host meets older devices all the time. `#[since = "w1.1"]` names the wire revision that added
a [[resource]], a field or a variant, so that the host can tell what an older device has. Line 1 of the temperature
logger gained two resources after its first release, `calibrate` in w1.1 and `uptime` in w1.2:

```rust
--8<-- "tests/thermo_api/src/wire_v1.rs:root"
```

A host refuses to call a resource that is newer than the connected device. The refusal happens before anything is
sent, so the device never sees a [[request]] it can't decode. Here the line 1 [[client]] calls `calibrate` on firmware that
is still at w1.0, in [`tests/thermo/tests/book.rs`]:

```rust
--8<-- "tests/thermo/tests/book.rs:since_refused"
```

```ww
--8<-- "docs/generated/thermo/since_refused.txt"
```

The error is `Error::OlderProtocol`. The same client calls `read_once` on that firmware without trouble, since that
[[method]] was there from w1.0.

### How `#[since]` versions compare

A device has an item when its [[wire version]] is at least the version in the item's `#[since]`. Wire versions
compare by line first, then by revision:

* **On one line**, `#[since]` names the revision that added the item. A `w1.2` device has an item marked `w1.1`,
  and not one marked `w1.3`.
* **On a later line**, every older `#[since]` counts as present. An item marked `w1.1` is callable on a `w2.0`
  device. Keep each `#[since]` as it is when you start a new line; don't rewrite it.

Whether an item survived a break is not for `#[since]` to say. When a new line removed an item, the host finds out
from the device's [[introspection]] data and fails with `Error::NotImplementedByDevice`.

`#[since]` names a revision of the crate that declares the item, not of the API root. A trait from a
[[standard library]] crate names that crate's revisions. They are compared with the device's wire version of that
crate, which comes with the device's introspection data, since link setup carries only the root's.

A `#[since]` newer than the API's own wire version is always a mistake: the item would be refused on every device of
this version. The [[evolution checker]] fails on it, and also on a [[crate version]] written there
(`#[since = "0.2.0"]`).

## Which bump a change needs

Each kind of change needs its own pair of bumps. The [[wire version]] follows what devices and hosts of the two versions
can still say to each other. The [[crate version]] follows what Rust code can still compile against:

| Change                                                         | Wire version     | Crate version |
|----------------------------------------------------------------|------------------|---------------|
| doc comments only                                              | none             | compatible    |
| a new method, property, stream, trait, type, field or variant  | `w2.3` -> `w2.4` | compatible    |
| a trailing argument with a default                             | `w2.3` -> `w2.4` | breaking      |
| a rename, a `#[flatten]` promotion, a catch-all changed        | none             | breaking      |
| a wire break: removed, moved, a type changed, a bound narrowed | `w2.3` -> `w3.0` | breaking      |
| a dependency at a newer revision of its line                   | `w2.3` -> `w2.4` | as its change |
| a dependency on a new line                                     | `w2.3` -> `w3.0` | breaking      |

"Compatible" is the crate's patch position before 1.0 and its minor position after. "Breaking" is the minor position
before 1.0 and the major position after. A bigger bump than needed is always accepted. You can use this to start a
new line by hand when the meaning changes in a way no checker can see. A wire version never goes back.

The [[evolution checker]] derives both bumps from one comparison, as [The checker](checker_tool.md) shows. The rules
behind each row are in [Rules for data types](rules.md) and [Rules for APIs](rules_api.md).

### Doc comments

Doc comments don't change a byte on the wire. Yet they carry meaning the code can't express: what a value means, its
limits, when to use which [[method]]. They travel in [[introspection]] data and in [[snapshots]], so that `ww` and other tools
can show them. A released snapshot never changes, so a change of docs alone is still a new version with the
compatible crate bump. Devices of the old version keep connecting, and tools can tell that better docs exist.

This holds for the API's own doc comments. A trait or type of another crate is named in a snapshot by a signature
that leaves its docs out. When only that dependency's docs change, the API is the same, and the checker says so in a
`note:` line.

### The API model

Every generated [[server]] and [[client]] encodes [[requests]] and [[events]] the same way, as the `ww_client_server` crate defines.
This **[[API model]]** is part of the contract too. Moving an API to a new major version of the model is a breaking change
of the API. A device whose API does everything it should can stay on the model it has.

## w0, the design line

While an API is still being designed, bump rules only get in the way. The **[[design line]]**, line 0, is for that
time. Breaks are accepted without a new line, and nothing holds the API to an earlier shape. A new API starts at
`w0.0`; its first release moves to `w1.0`, and from there every rule of this part applies.

A crate on the design line still keeps a [[snapshot]] in git, as any other crate does. The snapshot is preliminary. It
records the API as it is today, so that a file, a tool or another crate can name its types. It promises nothing
about tomorrow. On the design line the tools behave differently:

* `ww api save` saves the snapshot of the [[crate version]]. While the crate stays on `w0`, saving again replaces that
  snapshot, and no bump is asked for, whatever changed.
* `ww api check` and the crate's evolution test list differences against an earlier version's snapshot as
  information and ask for no bump, also in their strict modes.
* The snapshot of the crate's own version must match the source. When the source changed since, the check fails and
  names the fix, `ww api save`. With `require_current`, as in the crate's evolution test, a missing snapshot fails
  the same way.
* `#[since]` is a compile error, since revisions mean nothing there.
* Link setup takes a device of any `w0` revision. When the API hashes differ, the [[client]] needs the device's
  [[introspection]] data and refuses per call what differs. Without that data it refuses every call with
  `Error::DesignLineUnchecked`.
* `ww api check` and `ww api save` warn when a crate that can be published has a root on `w0`. Others would build on
  an API that may still break, so move it to `w1.0` before publishing.
* They refuse a crate on `w0` that has settings groups, and `#[derive(Settings)]` does not compile such a group. A
  settings record is a stored value, which the next section explains.

`ww api scaffold` suggests `w0.0` for an API that declares no [[wire version]]. Keep devices with a design-line API on the
bench: any build of it may break any other. Clients rely on a device's introspection data rather than on snapshots
there, since a preliminary snapshot may already differ from the build the device runs.

### Calls and stored values

The design line accepts breaks because, for a call, a break costs nothing. A call lives only while both sides run.
Either the two sides are built together, or they meet at link setup, which catches a break or picks a shape both
understand. Nothing sent in the old shape outlives the change.

A stored value is different, because it outlives the build that wrote it. A [[settings record]] in flash, a tape and
a file saved by a host are all stored values. The build that reads one comes later, and nobody is left to negotiate
with. Generated code reads one fixed shape. Given a value in an older shape, it can only refuse the value, which
needs the value to say what it is, or misread it.

For example, a host tool saves measurements to a file, and the next build changes one field of a measurement from
`u16` to `u32`. On `w0`, no check asks anything, and the new build decodes the old file as the new shape. On `w1`,
the checker reports the change as a break, so you choose a change the rules allow instead, such as a new field
appended with a default.

### Stored types start at w1.0

The design line is therefore for calls only. A crate whose types are stored anywhere, in flash, in a file, or on a tape,
declares `w1.0` or later before its first write. This holds even while no device or file uses the crate yet, since
the first write is what puts a record into use. From then on, the rules of this part keep what older builds stored
readable. A later break moves the crate to the next line, such as `w2.0`, and never back to `w0`.

The tools hold every writer to this rule:

* `ww api check` and `ww api save` refuse a crate on `w0` that has settings groups.
* `#[derive(Settings)]` does not compile a settings group whose crate is on `w0` or declares no wire version. The
  compiler error names the crate and its wire version, so no firmware with such a group is ever built.
* A tape writer refuses a track whose type comes from such a crate.

On `w1`, the checker also compares each settings group with its snapshot, slot by slot. [Rules for stored
settings](rules_settings.md) explains how a settings group evolves once its records are in use, and what the checker
reports.

A writer names the wire version of the types it stores with `SOURCE_WIRE` or `wire_version!()`, which
[read it](snapshots.md#the-crates-wire-version) from the crate's `Cargo.toml`.

## Where to go next

* [Rules for data types](rules.md) lists which changes of a type keep the wire.
* [Rules for APIs](rules_api.md) does the same for [[methods]], [[properties]], [[streams]] and traits.
* [The checker](checker_tool.md) reads both versions and tells you which bump a change needs.
* [Several wire lines](multi_line_host.md) keeps every [[wire line]] of the temperature logger in one crate and one host.
