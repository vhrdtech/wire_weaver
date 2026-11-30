---
level: advanced
---

# Constants

Some facts about a device never change while its firmware runs, such as a serial number or the highest current an
output delivers. A [[property]] could carry them, but a host would read it again and again, and its type would
suggest that the value can change. A `const` item says what it is. A host reads it once and keeps it.

## Declaring a constant

A `const` item of an [[API trait]] is a [[resource]] with a type and no value. The value belongs to the device, not
to the API. The [bench supply](../basic/errors.md#the-bench-supply) has one on its root, the serial number:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:serial"
```

It has one on each channel too, the highest limits that channel's hardware takes:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:rating"
```

The type may be any type that goes on the wire, including your own structs, such as [`bench_supply_api::Limits`] here.

## Serving the value

The [[server]] calls no [[handler]] for a [[constant]]. Instead, `ww_codegen!` generates a trait with one item per constant,
named after the root trait with `Consts` at the end. Your server struct implements it:

```rust
--8<-- "examples/bench_supply/src/lib.rs:constants"
```

Each item takes one of two forms:

- `const`, the default, is a Rust constant. Use it for a value known when you compile the firmware.
- `fn` is a [[method]] that returns the value. Use it for a value that the device learns when it starts. Examples are
  a serial number in one-time programmable memory, a chip identifier register and a build identifier in flash.

The `const_model` argument of `ww_codegen!` picks the form per item:

```rust
--8<-- "examples/bench_supply/src/lib.rs:codegen"
```

`const_model` is a comma-separated list of `pattern=const` and `pattern=fn` rules. The pattern is a regular
expression that matches the whole name of the item as its trait writes it, so `RATING` rather than `CHANNEL_RATING`.
The rule `_=fn` changes the default for every other item.

The names in the generated trait carry the chain of trait items that leads to them, as
[handler names](methods.md#handler-names) do. `RATING` of the trait nested at `channel` becomes `CHANNEL_RATING`
as a constant and `channel_rating` as a method. A method for an item in an [[array]] of traits also gets the array
indices. The server of a test reads the gain of each channel this way:

```rust
--8<-- "tests/consts/src/lib.rs:impl"
```

`ww api scaffold --const-model "SERIAL=fn"` prints the whole implementation, with a `todo!()` for every value.

Two more rules apply. A trait without constants generates no `Consts` trait. A constant can't fail, so it has no
error type and takes no `#[errors(..)]` attribute.

A constant marked `#[optional]` may be left out of a server with the `omit` argument, and then has no item in the
generated trait. [Optional items](optional_items.md) covers the argument.

## Reading from the host

The generated [[client]] reads a [[constant]] like a [[property]], with `read_` and the name:

```rust
--8<-- "examples/bench_supply/examples/constants.rs:read"
```

The example `bench_supply_constants` runs these lines against the [[simulated device]]:

```console
--8<-- "docs/generated/bench_supply/constants.txt"
```

The client sends one request per constant for each [[connection]] and keeps the answer. Later reads return the kept
value without a request, for the generated client, the [[dynamic client]] and Python alike. Every index of an [[array]]
is its own entry. This test counts the [[requests]] that reach the device:

```rust
--8<-- "tests/consts/src/lib.rs:cached"
```

A new connection reads the value again, because a device may have restarted with new firmware in between.
`Commander::clear_const_cache()` forgets the kept values by hand. An error is never kept.

## Constants in `ww`

`ww call` reads a [[constant]] by its path:

```ww
--8<-- "docs/generated/bench_supply/call_constants.txt"
```

`ww introspect` reads the constants that are not inside an [[array]] and shows each value next to its name. The option
`--no-values` skips these reads.

## Where to go next

- [Properties in depth](properties.md), the next page, covers values that a [[client]] reads, writes and [[observes]].
- [Keyed arrays](keyed_arrays.md) addresses the entries of a list by a [[key]] instead of a position.
- [Rules for APIs](../evolution/rules.md) covers what adding or changing a [[resource]] means for old programs.
