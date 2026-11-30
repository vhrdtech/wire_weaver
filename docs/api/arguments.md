---
level: advanced
---

# Arguments that evolve

An instrument's API grows. A later firmware wants a [[method]] to take one more argument, while the scripts on the bench
still call it the old way. This page shows which changes to a method's arguments keep old and new programs talking
to each other. It also shows how a growing list of arguments becomes one struct without changing a byte.

The example is the [bench supply](../basic/errors.md#the-bench-supply), whose channel trait also has the two methods of
this chapter, `set_limits` and `reset`. Start the [[simulated device]] in a terminal of its own:

```sh
cargo run -p bench_supply --example bench_supply_sim
```

## How arguments travel

The device and the host never exchange a list of loose arguments. For each [[method]] and [[stream]] function, WireWeaver
generates a struct whose fields are the arguments, and sends that. The struct is [[evolvable]], like any struct you
derive without a size directive, as [Types that change](../basic/types_that_change.md) explains.

Arguments therefore change by the rules of struct fields. A reader skips bytes it doesn't know at the end, and fills a
missing field with its default.

## Adding an argument with a default

`reset` turns a channel's output off. A later version of the API adds `clear_limits`, which also sets both limits back
to 0. The attribute `#[default = false]` says what the device assumes when a caller leaves the argument out:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:reset"
```

The argument is added at the end, and it has a default. Old and new programs keep talking in both directions:

| Caller         | Device         | What happens                                      |
|----------------|----------------|---------------------------------------------------|
| knows `clear_limits` | older firmware | the device skips the byte it doesn't know    |
| older          | newer firmware | the device reads the default, `false`             |

An argument takes a default under three rules:

- `Option<T>`, `Vec<T>` and `String` arguments at the end have a natural default without an attribute: `None` and
  empty. The same holds for `RefVec`, `&str` and those inside `MaxLen`.
- Every other type needs `#[default = expr]` on the argument.
- Arguments with a default come after all the others. An `Option` argument followed by one without a default has
  none.

`#[ww_trait]` removes the attribute before the compiler sees the trait, since Rust takes no attribute on a parameter,
and notes the default in the trait's documentation.

The `ww` tool leaves a trailing argument with a default out as an old script would. The transcript sets the limits,
resets the channel without an argument, and reads the voltage limit, which stays. Then it passes `true`, and the limit
is 0:

```ww
--8<-- "docs/generated/bench_supply/call_arguments.txt"
```

## One struct for all arguments

A list of arguments that keeps growing is easier to pass around as one struct. `set_limits` takes both limits of a
channel in one [`bench_supply_api::Limits`] struct, marked `#[flatten]`:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:set_limits"
```

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:limits"
```

`#[flatten]` makes the struct the argument struct itself, so its fields are the arguments on the wire. The [[method]]
`set_limits(#[flatten] limits: Limits)` writes the same bytes as `set_limits(voltage: Voltage, current: Current)`.
Changing a list of arguments into a flattened struct therefore keeps old programs working. From then on, the struct
grows by its own rules: you append fields with `#[default]`. A test compares the bytes of both forms,
in [`tests/args_evolution/src/lib.rs:same_bytes`].

The [[handler]] takes the struct:

```rust
--8<-- "examples/bench_supply/src/lib.rs:handlers"
```

The generated [[client]] takes it too:

```rust
--8<-- "examples/bench_supply/examples/arguments.rs:set_limits"
```

The example `bench_supply_arguments` calls both methods, and prints the limits after each call:

```console
--8<-- "docs/generated/bench_supply/arguments.txt"
```

Tools that have no Rust types see the fields as the arguments. The `ww` transcript above calls
`set_limits(5000, 1000)`, and Python takes the fields by position or by name. A script written before the arguments
became a struct keeps working.

### Rules for `#[flatten]`

`#[flatten]` has a few limits, and the build fails when a trait breaks one:

- It goes on the only argument of a [[method]] or [[stream]] function. A flattened struct after other arguments may come in a
  later release.
- The struct must be [[evolvable]], so that it can gain fields. A `sized`, `self_describing` or `final_structure` struct
  is refused, and so is a type that isn't a struct.
- `#[default]` can't go on a flattened argument. Give the struct's fields defaults instead.

A struct argument without `#[flatten]` stays a real argument, written inside the argument struct with its own size.
Adding `#[flatten]` to an existing struct argument therefore changes its bytes.

## What changes in your code

A new argument is compatible on the wire, yet your own code changes: the [[handler]] and the [[client]] call take one
parameter more. The [[API crate]]'s Rust API breaks, so its breaking version position goes up. `ww api check` reports such
a change as `breaking (Rust only, the wire is compatible)`. The [[wire version]] gets a new revision at most, so
devices and hosts of both versions keep talking.

The [evolution rules for arguments](../evolution/rules_api.md#arguments) list every change and what it breaks. They
include the changes that do break the wire, such as an argument added without a default.

## Where to go next

- [Constants](constants.md) covers values that never change while the firmware runs.
- [Rules for APIs](../evolution/rules_api.md#arguments) covers argument changes that break old programs.
