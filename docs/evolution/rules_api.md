---
level: advanced
---

# Rules for APIs

[Rules for data types](rules.md) covered the types that cross the wire. An API adds its own items: [[methods]],
[[properties]], [[streams]], [[sinks]] and sub-levels, each a **[[resource]]** with an id on the wire. This chapter gives the rules
for changing resources. Every type a resource uses still follows the rules for data types, so a break of any such
type is a break of the API.

## Adding and removing resources

Within a [[wire line]], a [[resource]] is known by its position in its trait: that position is its id on the wire.
A new resource therefore goes at the end of its trait, marked with the revision that added it. The temperature logger
added `calibrate` and `uptime` on line 1 this way. A resource is never removed: [[clients]] and code that use it would break. When
the logger dropped `set_rate` on its way to line 2, the checker said so:

```ww
--8<-- "docs/generated/thermo/check_break.txt:7:8"
```

Inserting a resource before others, or moving one into a sub-level, changes the ids of the resources after it. That
is a wire break, which needs a new line.

## Moving a resource across a line break

Across a line break the bytes are incompatible anyway, so position means nothing there. The [[evolution checker]]
matches [[resources]] by their path instead: the trait and the name. `Thermo::read_once` on line 2 is
`Thermo::read_once` on line 3, wherever it sits in the trait. A resource replaced in place reads as one removed and
one added, not as a rename with other arguments.

A resource that moved to another place on the new line carries `#[moved_from]`. The attribute names a revision of the old
line and the place the resource had there. Line 3 of the temperature logger renamed `gain` to `amp_gain` in the same trait:

```rust
--8<-- "tests/thermo_api/src/wire_v3.rs:root"
```

It also moved `self_test` into a new sub-level, `health`, under the new name `check_sensor`:

```rust
--8<-- "tests/thermo_api/src/wire_v3.rs:health"
```

The checker verifies that the moved resource is exactly the same: the same Rust signature, types and
[[bounds]]. So it works with the old one both ways. It then reports one move instead of a removal and an
addition. A move still breaks Rust code that uses the old path, so the crate takes a breaking bump, as for any line
break.

`uptime` moved too, but it changed on the way, from whole seconds in a `u32` to milliseconds in a `u64`. A resource
that changed is a new resource, so it carries no `#[moved_from]`, and the old one counts as removed. The checker
never decides by itself that a resource of the same name at another place is the same one. `on()` of a LED and `on()` of a
motor share a name and nothing else. It lists such pairs as proposals, and it never adds the attribute for you.

The attribute has a few more rules:

* A resource that moved over several breaks keeps one attribute per earlier line, such as
  `#[moved_from(w2.1, Thermo::self_test)]` and `#[moved_from(w1.0, Thermo::check)]`.
* An attribute that doesn't hold fails the check. It may name a place the old line doesn't have, or a revision
  newer than that line's latest [[snapshot]]. It may also name a resource that is still there on the new line.
* A renamed resource keeps its **[[identity name]]**, the name on the oldest line of its chain, in the [[API model]].
  [[Recorders|recorder]] use it, so a renamed resource's recorded [[tracks]] keep their ids. The [[dynamic client]], `ww` and Python find the
  resource by its identity name too, in the trait it is in now. A resource that has the name now comes first.

## Moving or renaming a type

A struct, an enum or a [[unit marker]] is known by its crate and its name. One that moved to another crate, or was
renamed, is another type to the [[evolution checker]]: an argument of `zyablik_records::ChangeId` that became
`zyablik_passes::ChangeId` reads as a changed type, and a count of `trace_api::Line` that became `exact_units::Line`
as another quantity. `#[moved_from(old_crate::path::Name)]` on the type at its new place names the old one:

```rust
--8<-- "crates/model/ww_api/tests/moved_from.rs:renamed"
```

The checker then takes the two for one type and compares their shapes, as it would compare two versions of one type.
The same bytes are compatible, and the report lists the move. Changed bytes stay a break: a field added to a
`final_structure` struct on the way is still found. A unit marker takes it on its `unit!`, `scale!`, `quantity!` or
`origin!` line ([exact_units](https://exact.vhrd.tech/units/declare/#moving-a-marker-to-another-crate)), and the
checker compares what the two markers mean, so a moved unit with another scale stays a break.

The rules:

* The path is the one the old crate declared the type at, its modules included, `crate::` for a rename within the
  crate. A rename of the crate's own type is reported as a rename: wire-compatible, but Rust code using the old name
  breaks.
* A type that moved more than once names every earlier place, one attribute each, as a host that knows the oldest
  place may never have seen the ones between:

```rust
--8<-- "crates/model/ww_api/tests/moved_from.rs:moved_twice"
```

* A type that changed on the way stays compared by its shape. The attribute never makes a break compatible, it only
  tells the checker which two types to compare.
* The move is kept in the crate's [[snapshot]], beside its definitions, so a dependent's check finds it there. It is
  not part of the API hash or of the [[introspection]] data.

## Arguments

The arguments of a [[method]] or [[stream]] function travel as the fields of an unsized struct, so they follow the rules for
[unsized types](rules.md#unsized-types):

* **A trailing argument with a default** keeps the wire. A device of the older version skips it, and a device of the
  newer version reads the default when an older [[client]] leaves it out. `Option<T>`, `Vec<T>` and `String` arguments
  have their natural default; any other type needs `#[default = expr]`.
* **An argument without a default**, or one inserted before others, breaks the wire: a newer device can't read a call
  from an older client.
* **Promoting arguments into a `#[flatten]` struct** keeps every byte. The struct then grows by its own rules.
* **Renaming an argument** keeps the wire, but Python and `ww` scripts that pass it by name change with it.

Each of these changes still gives the [[handler]] and the client call other parameters, which breaks the [[API crate]]'s
Rust code. The checker reports it as `breaking (Rust only, the wire is compatible)`, and the crate takes a breaking
bump, while the wire takes a new revision at most. Devices and hosts of both versions keep talking, since link setup
decides on the [[wire line]], not on the [[crate version]].

## Streams and properties

How a [[stream]] delivers its items is part of the API. Turning a plain stream into a `#[counted]` or `#[reliable]`
one, or the other way round, changes its [[events]], so it breaks the [[API crate]]. The same holds for giving a stream arguments
or a result, and for batching or un-batching it, which changes its item type on the wire. The size of a [[batch]] belongs
to the device and is not part of the API, so changing it breaks nothing.

Making a [[property]] `+batched`, or taking that away, changes the slot that [[observing]] it fills, which also breaks the
API crate. [Streams that lose nothing](../advanced/lossless.md) and [Batching streams](../advanced/batched_streams.md) describe these
kinds.

A property that gains `+observe` is an addition: a new revision of the [[wire version]]. The slots of an update are
[[resource]] indices, so no other property moves. A client of the new version reads and writes the property on an older
device as before. The older device refuses to observe that property alone, with `NotObservable`, and sends the others of
the [[trait level]]. A client that asks only for refused properties gets `Error::Unsupported`, which names them; an
[[observer]] kept over a reconnect onto such a device ends. `ww api check` reports the addition with this consequence,
and link setup accepts the device. Taking `+observe` away breaks the API crate, because clients of the old version
observe the property.

Making a property `#[staged]`, or taking that away, also breaks the API crate. The bytes of a write stay the same, but
the write takes effect at another moment: a client of the other version would not send the commit, or would expect a
write to apply at once. [Staged and timed writes](../advanced/staged.md) describes staged properties.

## Keyed arrays

A `keyed!` companion of an [array](../api/keyed_arrays.md) is a [[resource]] of its own. Adding it at the end is a new revision, and removing it is
a break. Its [[key]] type travels both ways, so the key changes only as a type read by both versions may change. Across a
line break the companion follows the [[array]] it keys, also through the array's `#[moved_from]`.

## Optional items

[`#[optional]`](../api/optional_items.md) on a [[resource]] is not on the wire: a device that leaves the resource out answers `Unimplemented`, which
a [[client]] has to handle for any call. [[Servers|server]] name optional items in `omit = [..]`, though, so the
checker treats the attribute by what it does to their Rust code:

* Making a resource optional, or putting an optional one into a group, is compatible.
* Making an optional resource required again, or moving it to another group, breaks the [[API crate]]. A server that
  leaves it out no longer compiles.

## Attributes that only describe

[`#[claim(..)]`, `#[shares(..)]` and `#[label(..)]`](../api/claims.md) are not on the wire, and a [[server]] doesn't use them. Adding,
changing or removing one is compatible; only the [[introspection]] data and the API hash change. Removing a `#[claim]`
does change what the [[hub]] lets a program do, so say so in the changelog.

`#[track(..)]` is not on the wire either, but it is the identity of a [[stream]]'s [[tracks]] on a tape. Adding a name to its
`dims(..)` is compatible. Another layout, adding or removing `flags`, or dropping an entry of `dims(..)` breaks the
[[API crate]]: [[recorders]] of the two versions would write different tracks.

## The common-error detail type

An API root may name the type of its [[common error]] details: `#[ww_api_root(detail = Holder)]`. A device then
refuses a request with `InUse { by: Detail::Typed(Holder::Leds) }`, and a [[client]] built from the same API prints
"In use by the LEDs". The detail travels as bytes, which only a reader that knows the type can decode. A reader
without it shows the bytes, so the type never decides whether a request works. [Errors](../api/errors.md) shows the
handlers and the client's side. The checker treats the type in three ways:

* Declaring a detail type where there was none is compatible. Older clients show the new details as bytes.
* Changing the type follows the [rules for data types](rules.md), in both directions. A new variant at the end of
  an evolvable enum is compatible; an old client shows it as bytes.
* Removing the type breaks the [[API crate]], but keeps the wire. The handlers' error types change, and client
  code that decodes the detail no longer compiles.

## The short name

An API root may declare the device's [[short name]]: `#[ww_api_root(short_name = "pw")]`. No request or reply
carries it, so declaring, changing, or removing it is compatible. The checker lists each of these changes among the
compatible ones, since applications that name devices from it show other names afterwards.

## A bus API

A [bus API](../api/chorus.md) (`#[chorus_bus]`) names its groups and sync points on the wire by their position:
group ids count up from the first `group!`, and a `Sync` message carries the index of its sync point. Nodes on one
bus often run different firmware, so the checker holds both lists to what every node can agree on:

* A group or sync point added at the end is compatible. Older nodes don't know it and never join it.
* Removing one, or putting one before another, breaks the [[API crate]]: every id after it moves.
* A group's role, its count (`leg[4]`) and its members per group never change. A node of the old version would
  take a `WriteEach` slice or a group request meant for another role.
* A sync point's staged items never change. Nodes of the two versions would apply a write at different times.
* Renaming a group or a sync point keeps the wire, but breaks code that uses the old name.
* The period of a role (`liveliness!`) may be added, changed, or removed. It is not on the wire: only hosts act on it.
  The checker lists each change among the compatible ones, because a shorter period flags nodes with older firmware.
* Any change of the schedule (`schedule!`) is breaking: its period, its bit rates, an item, their order, or `keep`. Each
  node computes the slots from its own version, so nodes of two versions would send at the same time. Adding a schedule
  or removing it breaks too, since a node without it sends in the slots of the others. Renaming it only breaks code.

The roles are the root's `ww_impl!` items, so the rules for resources and
[ww_global ids](../nomicon/addressing_global_compact.md) apply to them as to any other item.

## Choices of one firmware image

Some choices belong to a [[firmware image]] and not to its API, such as building without [[observed]] samples. Two
images of one API have the same [[snapshot]] and API hash. So these choices travel in `ImageFacts`, a field of the device's link
information outside the hash. A new choice is a field appended to `ImageFacts` with a default, its zero value the
ordinary case. A choice that changes what a [[client]] may rely on is not a fact of the image: it belongs in the API.

## Where to go next

* [Rules for stored settings](rules_settings.md) covers values that outlive the firmware that wrote them.
* [The checker](checker_tool.md) applies these rules and reads its findings with you.
