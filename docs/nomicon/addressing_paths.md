---
level: nomicon
---

# Paths

Every [[resource]] of an API is reached by its path: the indices from the API root to it. This page shows how the
indices are assigned, where an array puts its index, and what a path costs on the wire.

## Indices

A level's items are numbered in declaration order, from 0, and a nested trait starts counting again. A path lists one
index per level, each a `UNib32`: 4 bits for `0` to `7`, more bits for larger numbers. You never write these
indices. Generated code uses names, and the numbers follow the order of the trait.

The device `PathBenchDevice` has two nested traits. `Alpha::ping` is `[0, 0]`, and `Clock::now`, the first item of
`clock`, is `[1, 0]`:

```rust
--8<-- "tests/global_paths_api/src/lib.rs:root"
```

A path only means something for one API at one version. A host that knows the device's API fills it in. A host that
does not, names the trait instead: [global paths](addressing_global_full.md).

## Arrays

An [[array]] puts one more index into the path, at the place where the array sits. With several arrays on the way,
each puts its own index there, and the [[server]]'s [[handler]] gets all of them as its index chain.

`CountedStreamBench` has an array of groups, each with an array of items, and a [[stream]] `event` in each item:

```rust
--8<-- "tests/counted_stream_api/src/lib.rs:levels"
```

The stream of item 1 in group 2 is `[0, 2, 0, 1, 0]`, read as follows:

1. `group` is item 0 of the root.
2. The group's index is 2.
3. `item` is item 0 of `Group`.
4. The item's index is 1.
5. `event` is item 0 of `Item`.

Opening the stream takes 7 bytes:

```text
--8<-- "docs/generated/protocol/array_path_open.txt"
```

## What a path costs

The same call, `Clock::now`, as a [[request]] on an absolute path and on the two global paths of the next pages:

--8<-- "docs/generated/protocol/clock_now_requests.md"

The absolute path is the smallest, and a request is only as long as its path and arguments make it. The test that
writes the table is [`tests/book_protocol/src/lib.rs:clock_now`].
