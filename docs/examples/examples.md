---
level: basic
---

# Examples

The repository comes with working examples, and the repository of the [[standard library]] holds a few more. Each one is a
small project that you can build and run, and most chapters of the book quote their code from one of them. This page
lists them all. The three pages behind it say what each one shows, how to run it and which chapters use it:

- [Basic examples](basic.md) accompany the Introduction and the Basic part.
- [Advanced examples](advanced.md) accompany the Advanced and Nomicon parts.
- [Boards and benchmarks](boards.md) holds the firmware for real boards and the measurement runners.

--8<-- "docs/generated/examples/index.txt"

## How an example is laid out

Most examples are a set of crates with a common name. `<name>_api` holds the trait and its types and builds as
`no_std`, without Rust's `std` crate. `<name>` holds the host side, with a [[simulated device]] where there is one.
Some examples add `<name>_device`, the [[server]] that the simulated device and the firmware share, or `<name>_py`,
scripts in Python.
The [folder structure](../api/folder_structure.md) page explains this shape.

To start a project of your own, use the
[wire_weaver_template](https://github.com/vhrdtech/wire_weaver_template) repository, which follows it.

New to WireWeaver? Start with [Blinky](basic.md#blinky), then see how it keeps working after
[a change](basic.md#blinky-after-a-change).

## Two values by hand

The smallest example uses no API at all. `minimal_shrink_wrap` writes a `bool` and a `u8` with
[ShrinkWrap](../serdes/shrink_wrap.md) alone:

```rust
--8<-- "examples/minimal_shrink_wrap/src/main.rs:write"
```

The `bool` takes the first bit of the first byte, and the `u8` starts on the next byte:

```text
--8<-- "docs/generated/minimal_shrink_wrap/two_values.txt"
```
