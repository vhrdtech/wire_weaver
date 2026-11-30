---
level: advanced
---

# Recursive types

A type that contains itself, such as a tree or an expression, needs an indirection. `RefBox<'i, T>` gives it without
an allocator. A value that was read from a buffer points into it and is decoded when you call `read()`. The [[owned]]
counterpart is a `Box<T>`.

On the wire, a `RefBox` is the value plus its size, so a reader can jump over it. [Borrowing and patching](../serdes/showcase_borrow.md#types-that-contain-themselves)
shows the bytes.

## In an API

Recursive types work everywhere in an API: as arguments, return values, [[properties]] and [[stream]] items. The
[[dynamic client]], `ww` and Python read them too.

```rust
--8<-- "tests/recursive_api/src/lib.rs:recursive_trait"
```

An expression goes through `RefBox`:

```rust
--8<-- "tests/recursive_api/src/lib.rs:recursive_expr"
```

A tree can use a list instead, because a list never holds its items inline:

```rust
--8<-- "tests/recursive_api/src/lib.rs:recursive_tree"
```

The API model has each such definition once, and the definition refers to itself. As in Rust, every cycle goes
through a `RefBox` or a list.

## Limits

- A type with parameters can't be part of a cycle. `struct List<T> { next: Option<RefBox<'i, List<T>>> }` is an
  error. A type without parameters can use itself as an argument, such as `children: RefVec<'i, Timed<Tree<'i>>>`.
- A value is as deep as its bytes say, and decoding is bounded. The reader stops at
  [its depth limit](../serdes/wire_format.md#nesting-depth), and the [[dynamic client]] at about 70 levels. A malformed or
  hostile value is an error, not a stack overflow on a host.

!!! warning "Recursive types in firmware"
    Generated [[server]] code reads arguments with a limit of 128 levels, which the stack of a small microcontroller may
    not hold. A host can send a value that deep. Keep recursive types out of the arguments of [[methods]] and
    [[properties]] that a device serves, or give its task a stack for 128 levels.

The types so far live in the [[API crate]]. The next page, [Types from other crates](types_from_crates.md), takes
them from other modules and crates.
