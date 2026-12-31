---
level: advanced
---

# Generated readers in C

A `fixed_layout` or `head_tail` type gets a C reader generated from the Rust derive (see
[fixed layout](../serdes/fixed_layout.md) and [head and tail](../serdes/head_tail.md)).
`shrink_wrap::fixed_layout::write_c_header` and `shrink_wrap::head_tail::write_c_header` print a header of
`static inline` functions, which need no runtime from the previous page. The bytes come from outside, so the header
has one way in:

- `<name>_view(buf, len, &v)` checks that the `len` bytes at `buf` hold a whole value and makes `v`, a
  `<name>_view_t`. It follows every flag, enum tag, nested value and list count, and refuses an unknown tag. It
  returns 0, or -1 with an empty view (`p` is `NULL`, `len` is 0) when the bytes are too short or malformed.
- Every reader takes a view, never a pointer: a field can't be read without the check. `v.len` (`v->len`) is the
  length of the value, so the next one of a stream starts at `buf + v.len`.
- Readers stay inside the view. An index past an array or a list reads zero. A part that may be missing has an `int`
  reader with an out parameter, which returns -1 on failure. These parts are the payload of an `Option` or `Result`, an enum's
  variant (`<enum>_as_<variant>`) and an item of a list of fixed-layout types. Such an item is checked when it is
  read, like Rust's `List`.
- The view functions and the `int` readers are `SW_NODISCARD`: with gcc and clang a dropped result is a warning,
  an error with `-Werror`.
- A caller that drops the -1 anyway reads zeros, never through `NULL`. An empty view is one a refused `_view` left,
  or one zero-initialized and never made. On it every reader reads 0, a byte-array reader returns `NULL`, the views
  of nested values are empty too, and every `int` reader returns -1. A failed `int` reader leaves an empty view in
  `*out` (by pointer for `head_tail`, never a `NULL` one), so its readers read 0 as well.
- A type longer than `size_t` can count (over 65535 bytes on a 16-bit target) is an `#error`, not a cut length
  check.

A fixed-layout view is two words and is passed by value. A `head_tail` view also holds the variable parts that its tail
walk found, and is passed by pointer.

## An example

These Rust types have a fixed layout. The test writes the C header of both with `write_c_header`, a prefix and the
`write_c` of each type:

```rust
--8<-- "crates/device/shrink_wrap_c/tests/book.rs:types"
```

```rust
--8<-- "crates/device/shrink_wrap_c/tests/book.rs:header"
```

The C program checks a buffer once with `demo_header_view`, then reads fields through the view:

```c
--8<-- "crates/device/shrink_wrap_c/tests/book/read_header.c:view"
```

A buffer that is cut off is refused, and the view stays empty:

```c
--8<-- "crates/device/shrink_wrap_c/tests/book/read_header.c:cut"
```

The program prints:

```text
--8<-- "docs/generated/c/read_header.txt"
```

For a stream of values, the next one starts at `buf + v.len`.

The other names are as before the views: `<NAME>_LEN` and `<NAME>_MIN_LEN` (a `head_tail` type `<NAME>_HEAD_LEN`),
an offset define per field, `<NAME>_<VARIANT>` per tag. The `<name>__walk` functions are for the views of the types
that hold one, not an entry of their own. A C string of a `head_tail` type is its bytes: no UTF-8 check, which Rust
does. Field, variant and type names share C's one namespace. A field named `view` or `tag` that meets a generated
name is therefore a C compile error naming both.

The tests read every test type from valid, truncated, empty, `NULL`, changed and random buffers. Each buffer has
exactly its length and runs under AddressSanitizer and UBSan. The tests compare what C accepts, and the length, with
Rust (`c_views_check_bounds` in `shrink_wrap/tests/fixed_layout.rs` and `head_tail.rs`). The conformance matrix makes
each view from exactly the golden bytes and checks that every shorter prefix is refused.

A reader gives a field in the storage of its type. The next page, [Requantize in C](c_requantize.md), converts such a
stored number to another scale.
