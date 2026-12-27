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

Each item takes one of three forms:

- `const`, the default, is a Rust constant. Use it for a value known when you compile the firmware.
- `fn` is a [[method]] that returns the value. Use it for a value that the device learns when it starts. Examples are
  a serial number in one-time programmable memory, a chip identifier register and a build identifier in flash.
- `encoded` is a Rust constant that holds the bytes of the value. The build script makes them, as
  [Answers made at build time](#answers-made-at-build-time) describes.

The `const_model` argument of `ww_codegen!` picks the form per item:

```rust
--8<-- "examples/bench_supply/src/lib.rs:codegen"
```

`const_model` is a comma-separated list of `pattern=const`, `pattern=fn`, and `pattern=encoded` rules. The pattern is a regular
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

## Answers made at build time

Some answers never change but take much flash. The capabilities of an ADC are an
example: a list of channels, each with its pin, its full scale and its sampling times. The firmware keeps the value,
and also the code that encodes its types on every request.

The build script of the firmware can encode such a value once. The firmware then holds only the bytes, and copies them
into the reply. The [[client]] sees no difference, because the bytes are the same.

The API doesn't change either. This one has a method and a constant to serve that way:

```rust
--8<-- "tests/encoded_api/src/lib.rs:board"
```

Three steps make the answers:

1. Write the values as ordinary Rust constants in a file of their own, here `src/values.rs`:

    ```rust
    --8<-- "tests/encoded/src/values.rs:values"
    ```

2. Encode them in `build.rs`. The API crate, `wire_weaver`, and `wire_weaver_core` go under `[build-dependencies]`:

    ```rust
    --8<-- "tests/encoded/build.rs:build"
    ```

3. Include the generated file in the firmware:

    ```rust
    --8<-- "tests/encoded/src/lib.rs:include"
    ```

Each answer is a constant of the type [`wire_weaver::Encoded`], with the type of its value as the parameter. A
[[handler]] of a method or a property returns `Encoded<T>` in place of `T`. A `const` item takes it with the form
`encoded`:

```rust
--8<-- "tests/encoded/src/board.rs:serve"
```

### What the compiler checks

The type still guards the API. A handler that returns `Encoded<u8>` for a method that answers `u16` does not compile.

The build script compiles the API crate a second time, possibly with other features. A feature that adds a field would
then change the bytes unnoticed. The generated file therefore carries a hash of the type as the build script knows it.
The hash covers names, field types, units, bounds and nested types. The firmware does not compile when its own type has
another hash, and the check takes no flash.

The hash does not cover code that you write by hand, such as a `validate` function. Keep such code free of `#[cfg]`. A
type with a hand-written encoder has no hash, and `Encoded` refuses it until its crate implements `WireHash`. A test
that decodes the bytes compares them with the value:

```rust
--8<-- "tests/encoded/tests/replies.rs:decode"
```

### Where ready bytes do not fit

- A method that returns a `Result`, and every item of a server with `multi_req = true`, need a value that carries its
  own length. A struct or an enum that can grow has one. A string, a number, a list, and a type that is `sized`,
  `self_describing` or `final_structure` are refused with a compile error.
- A deferred method, an observed property and the opening of a stream take the ordinary value.
- A server with `no_alloc = false` takes ready bytes only for `const` items.

### What it saves

The saving is the code that encodes the types, and the value in memory where its bytes are smaller. The table shows a
method that answers a list of 16 structs with quantities, on a Cortex-M0+. The first column is the server without that method.

--8<-- "docs/generated/measured/answers_commit.txt"

```console
--8<-- "docs/generated/measured/answers.txt"
```

Encoders that other answers use too stay in the firmware, so the saving depends on the rest of the API.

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
