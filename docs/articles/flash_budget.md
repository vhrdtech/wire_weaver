---
level: nomicon
---

# What a server costs in flash

A WireWeaver [[server]] on a small microcontroller takes flash for three things. Every server has a floor. The
[[dispatcher]] adds code for each [[resource]] of the API, and the [[serdes]] adds code for each type those resources
use. This chapter measures all three on the same firmware, with a recipe you can run yourself, and shows what moves
them. The pages after this one show how the recipe works and what each change to the server saved.

## Three costs

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/flash_parts.svg"
<figcaption>The floor, the dispatcher's arms and the serdes of the types, each measured with servers of its
own.</figcaption>
</figure>

The floor is what a [[server]] of one [[method]] links: decoding a [[request]], writing the reply envelope, and the paths every
reply takes. The [[dispatcher]] then has one arm for each resource. An arm decodes that resource's argument or value,
calls your [[handler]] and passes the result on to shared code. The [[serdes]] is paid once for each type, however many
[[resources]] use that type.

The measured servers are small APIs in [`tests/flash_budget_api/src/lib.rs`]. `Floor` is the server of one method.
`Base` has two resources of each kind, and `BaseOnly` serves just that level:

```rust
--8<-- "tests/flash_budget_api/src/lib.rs:roots"
```

The cost of one more resource comes from a pair of servers that differ by eight resources of one kind. All of those
resources use the same two types, so the difference holds no serdes.

## The recorded numbers

These are builds for a Cortex-M0+ (`thumbv6m-none-eabi`), measured as the flash of the whole image: code, read-only
data and the vector table. The first has blocking [[handlers]] and `opt-level = "z"` with fat link-time optimization,
as small firmware usually ships. The record names the commit it was taken on.

```console
--8<-- "docs/generated/measured/commit.txt"

--8<-- "docs/generated/measured/flash.txt:2:20"
```

A [[server]] of one [[method]] takes about 13 KB. Eight [[resources]] add less than 3 KB to it, and that includes
the two types and the level they sit in. After that, one more resource of an existing type costs a few tens of bytes
for a method. It costs about 150 bytes for a [[property]] or a [[stream]]. The property's number includes its getter and setter, which
are code you write in any case.

A resource with types of its own costs more, because its [[serdes]] comes with it. The last four lines are checks: they
fail the run if a server carries code it didn't ask for.

The same servers at `opt-level = 3`:

```console
--8<-- "docs/generated/measured/flash.txt:42:60"
```

??? note "The same servers with `use_async = true`"

    The handlers stay blocking, the server around them is async.

    ```console
    --8<-- "docs/generated/measured/flash.txt:22:40"

    --8<-- "docs/generated/measured/flash.txt:62:80"
    ```

## What moves the numbers

| Choice | What it did in the record above, blocking handlers |
|---|---|
| `opt-level = 3` instead of `"z"` | floor 13 206 → 17 618 B; a server with batched observing 48 858 → 74 902 B |
| `+batched` on four observed properties | +20 080 B at `z`, +35 428 B at `3` |
| [`observe_samples = false`](../advanced/observe_cells.md#a-firmware-that-takes-no-samples) | takes the batching code out again: 48 858 → 28 854 B at `z`, the API unchanged |
| A type of its own for each call | 106 B per call at `z`, against 26 B with shared types |
| A different bound `N` on each `MaxLen<&str, N>` | 252 B per property at `z` |
| One `keyed!` on an array | 492 B at `z` |

`opt-level = "z"` saves flash at the price of speed: a [[request]] takes more instructions at `z` than at `3`, as
[How flash is measured](../nomicon/flash_harness.md#instructions-per-request) shows.

## Reading the numbers

The cost of one [[resource]] moves with the choices of the compiler's inliner. It moves most in the `use_async`
builds, where the arms of a level share one state machine. A call with an argument can even come out cheaper than one without.
Compare the same line before and after your change, and use the mean for the trend.

Compare only builds made in the same directory. A panic message carries the path of its source file. A checkout at
a shorter path therefore gives a smaller image, by tens of bytes for each file. Your numbers will differ from the ones above for
this reason alone.

## SW-74: reader and writer plumbing

Most of a firmware's [[serdes]] code exists once per type. Whatever the reader and writer inline into it is paid
once per type too. Firmware builds therefore inline less of it (SW-74), which saves about 4 and 6 KB in two real
firmwares.

The `fast-io` feature of `shrink_wrap` inlines it again, for a firmware that needs the speed more than the flash. It
is off unless you turn it on, except in `std` builds. The measurements are in
[Reader and writer code](../nomicon/flash_plumbing.md#sw-74-reader-and-writer-plumbing).

## Where to go next

- [How flash is measured](../nomicon/flash_harness.md): the recipe, the instructions per [[request]] and the tools that
  find where the bytes are.
- [Code a server leaves out](../nomicon/flash_left_out.md), [Smaller dispatcher arms](../nomicon/flash_dispatcher.md),
  [One copy of each reply path](../nomicon/flash_reply_paths.md) and
  [Reader and writer code](../nomicon/flash_plumbing.md): what each change saved.
- [What `Fixed` costs on a microcontroller](units_budget.md): the same question for typed numbers.
