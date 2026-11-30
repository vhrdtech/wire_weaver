---
level: advanced
---

# Optional items

Not every device that implements a trait can do everything the trait describes. An I2C bridge may lack switchable pull-ups, and a board may serve pin diagnostics only in a debug build. The API author marks such items `#[optional]`, and a device's [[server]] may leave them out when it is built. The server then has no dispatch arm, no [[handler]] and no stub that answers "not implemented" for them.

A [[client]] that calls an omitted item gets `Unimplemented`, and a client with the device's [[introspection]] data knows beforehand and doesn't ask. [Errors](errors.md#unsupported-is-not-unimplemented) tells `Unimplemented` apart from a device's own errors. A [[method]], [[property]], [[stream]] or whole `ww_impl!` can be optional. The I2C trait of `tests/traits_api` has four optional items:

```rust
--8<-- "tests/traits_api/src/lib.rs:i2c"
```

A device that has none of the optional items leaves them out when it generates its server code:

```rust
--8<-- "tests/traits/src/lib.rs:omit"
```

## Marking items optional

- `#[optional]` on a [[method]], [[property]], [[stream]] or `ww_impl!` lets a device leave it out (see
  [Optional traits](#optional-traits)). `#[optional(group)]` names a set of items
  that go together: leaving the group out leaves out all of them.
- Only marked items can be left out. The API author decides what is optional, and the rest of the trait stays a
  contract every device keeps. Leaving out a required item is a compile error that lists the trait's optional items
  and groups.
- An item keeps its [[resource]] index whether a device has it or not, so [[clients]] address it the same way everywhere.
- The attribute is part of the trait's signature. Marking an item optional later changes the API model, and you save
  its [[snapshot]] again.
- Changing the attribute later follows the [evolution rules](../evolution/rules_api.md#optional-items). Making an
  item optional is compatible; making it required again or moving it to another group is a break.

## Leaving items out

`ww_codegen!(.., server = true, omit = [..])` takes paths `"<trait item>.<..>.<item or group>"` from the API root,
without [[array]] indices: `"periph.channel.run"` leaves `run` out of every `periph[i].channel[j]`. Items of the API root
itself go by their name alone (`omit = ["reset"]`).

A group may not share a name with an item of the same trait, such as group `format` and [[method]] `format`.
`#[ww_trait]` refuses it with an error naming both; rename the group. Naming an item twice is a compile error, by
name and through its group, or in `omit` and `omit_if`. So is an unknown name.

`omit_if(<cfg>) = [..]` ties optional items to a condition of the device crate, normally one of its Cargo features. The test uses the always-true `all()` and the never-true `any()` to show both outcomes:

```rust
--8<-- "tests/traits/src/lib.rs:omit_if"
```

The dispatch arm gets `#[cfg(not(<cfg>))]`; the device crate puts the `cfg` on the [[handlers]] itself. The
[[introspection]] data, and with it the API hash, depends on which items are left out. The macro therefore generates
it for each combination of the conditions, under `#[cfg(all(..))]`, with at most 4 different conditions per
`ww_codegen!`.

`ww api scaffold --omit i2c.pullups,reset` leaves the stubs of these items out and writes the same `omit = [..]` into
the generated `ww_codegen!` call. The stubs of optional items it keeps carry a comment naming their path.

## Optional traits

`#[optional]` on a `ww_impl!` makes the whole trait [[attachment]] optional, with everything below it: its items, its
nested traits, its consts. It is for a block a firmware has only with one of its features, such as pin diagnostics
served only in a debug build:

```rust
--8<-- "tests/traits_api/src/lib.rs:board"
```

- Leaving the trait out leaves out every handler below it (`diag_set`, `diag_read`, ..). It also leaves out the
  `valid_indices` of a trait [[array]] and the trait's `const` items in the consts trait. With `omit_if`, give the [[handlers]] and the
  consts' values the same condition: `#[cfg(feature = "pin-diag")]`.
- A trait array (`probe[]`) is left out with all its indices; a group may hold traits and items together.
- `poll_streams` sends nothing for the [[streams]] of a left-out trait. With `omit_if`, there is one `poll_streams`
  per combination of the conditions. They all have the same signature, so the firmware calls it the same way in
  every build.
- Items inside an optional trait can be optional on their own (`omit = ["diag.release_all"]`), for the builds that
  keep the trait.
- On the wire it is the same as an omitted item. The trait keeps its id, and the fallback arm of the level holding
  the trait answers a [[request]] to anything below it with `Unimplemented`. The device's model lists the trait in
  that level's omitted items, so [[clients]] fail every call below it locally. Its definition stays in the
  [[introspection]] data, so tools show what the device leaves out.
- `ww api scaffold` notes optional traits in their section of handlers, `--omit diag` leaves the section out.
- Not yet: `+observe` [[properties]] of a trait left out with `omit_if` are not [[observed]] in either build, like an
  optional property left out with `omit_if`. With `omit`, or in a trait that isn't left out, they are observed as
  usual.

## What a client sees

- The device answers a call to an omitted item with `ErrorKind::Unimplemented`, the same answer as a [[handler]]
  returning `Unimplemented`. In a generated [[client]] that is `CallError::Unimplemented` (see [Methods](methods.md)).
- The device's [[introspection]] data lists the items it leaves out (`ApiItemKind::Trait { omitted }`,
  `ApiBundle::root_omitted` for the API root, `ApiItem::optional` for the attribute). A client that has it fails a
  call to an omitted item locally with `NotImplementedByDevice`, without a round trip. The compatibility check
  doesn't count it as a mismatch: it is the device's choice.
- The [[dynamic client]] (`DynResource::is_omitted()`) and Python fail such calls locally too. Python signatures end in
  `(optional)`, or `(left out by this device)`; `ww api tree` and `ww introspect` show `#[optional]` and
  `(left out by this device)`.
- When the device has no introspection data and the client has no cached copy, the call goes out. The device
  answers it with `Unimplemented`.

## Cost

A [[trait level]] that leaves something out has a fallback arm. It answers `Unimplemented` for an id below the trait's
item count and `BadPath` above it. That is one comparison per level, and no arm per omitted item. Levels that leave nothing out cost
nothing.

The table shows a measurement on `thumbv7em-none-eabihf` (`opt-level = "s"`, LTO, [[introspection]] off). The API is
`Board { ww_impl!(i2c: I2c); fn other(..) }`, whose `I2c` has one required method and three optional items: two
[[methods]] and an `rw` [[property]].

| Server | `.text` |
|---|---|
| Stub handlers answering `Unimplemented` (what the scaffold generates without `omit`) | 7496 bytes |
| The three items left out with `omit` | 7204 bytes |
| The three items not in the API at all | 7192 bytes |

Leaving an item out saves about 100 bytes: its arm, its argument decoding and its stub. The comparison costs 12 bytes
per level that leaves something out.

## Optional item or its own trait

Optional items are for one to three items within the trait's subject that some hardware lacks: a clock wiggle,
pull-ups, a hardware CRC. Other cases make a trait of their own:

- items with their own state, configuration or [[streams]];
- a subject of their own, such as a bus monitor or an ADC capture;
- anything that a different set of devices implements;
- four items or more.

Optional is for what is known when the firmware is built. A capability that the firmware finds at run time, such as a
board variant read from EEPROM, stays a capability the device reports. It may also be a
`CommonError::Unsupported` answer (see [ww_error](../std_library/ww_error.md)).

## Where to go next

[Errors in depth](errors.md), the next page, declares a [[method]]'s errors and tells them apart on the host.
