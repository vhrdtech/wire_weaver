---
level: advanced
---

# Bounded values

A list or a string in an API can grow without a limit, and so can the message that carries it. A bound states the
limit in the type. Both ends check it, a device can compute its largest message at compile time, and the wire bytes
stay the same.

## Bounded lists and strings: `MaxLen<T, N>`

`MaxLen<T, N>` wraps a list or a string and allows at most `N` elements, or `N` bytes for a string. The list is a
`RefVec<'i, T>` or a `Vec<T>`, and the string is a `&'i str` or a `String`. It works everywhere a type can appear:
fields, [[method]] arguments and returns, [[properties]], [[stream]] and [[sink]] items, and nested in other lists, such as
`MaxLen<RefVec<'i, MaxLen<&'i str, 8>>, 4>`.

```rust
--8<-- "tests/bounded_api/src/lib.rs:bounded_trait"
```

In a `#[ww_trait]`, `N` is an integer literal or a `const`, imported ones included. A typed limit such as
`Bytes<u16>` gives its number: `{ MAX_LABEL.get() as usize }`, or `as i64` in a `Range`. In a plain
`#[derive_shrink_wrap]` type `N` is any [[constant]] expression. A struct can hold a bounded
field too:

```rust
--8<-- "tests/bounded_api/src/lib.rs:bounded_struct"
```

The bound is checked in these ways:

- **Both ways, and never by cutting.** `MaxLen::new` refuses a value that is too long. Serializing one fails with
  `Error::MaxLenExceeded`, for example after a change through `DerefMut`. Deserializing one fails the same way,
  before any element is read. A [[server]] answers an argument that is too long with an error, and a [[client]] refuses to
  send it.
- **Same bytes as the unbounded type.** The bound exists only in the code of both ends. A bound can therefore be
  added, raised, lowered or removed without a new [[wire format]]. The
  [evolution rules](../evolution/rules.md#maximum-lengths) say which of these old [[peers]] accept.
- **Visible in [[introspection]].** `ww_self` describes it as `Type::MaxLen { max_len, ty }`, so the [[dynamic client]] and
  the Python module check the bound too. Python raises `ValueError`.

## Owned lists and strings without an allocator: `ArrayVec<T, N>` and `ArrayString<N>`

A `RefVec` or a `&str` borrows from the buffer it was read from, and a `Vec` or a `String` needs an allocator. Some
values must outlive the buffer on a device without an allocator, such as a keymap kept in RAM. For these,
`shrink_wrap::ArrayVec<T, N>` holds up to `N` items inline, and `shrink_wrap::ArrayString<N>` holds up to `N` bytes of
text. Both are in the prelude.

```rust
--8<-- "tests/array_vec_api/src/lib.rs:array_vec_struct"
```

An `ArrayVec<T, N>` has the bytes of a `MaxLen<Vec<T>, N>`, and an `ArrayString<N>` the bytes of a
`MaxLen<String, N>`. The API model, snapshots, the evolution check, the [[dynamic client]], and Python see them as
these types, so the checks above apply unchanged. Reading more than `N` items fails with `Error::MaxLenExceeded`. A
struct whose fields are `ArrayVec` and `ArrayString` has no lifetime, so generated code names it as `Layer`, not
`Layer<'i>`, on both ends.

In a trait, `ArrayVec` can also be an argument, a return value, or a property type:

```rust
--8<-- "tests/array_vec_api/src/lib.rs:array_vec_trait"
```

A [[handler]] of a `no_alloc` [[server]] then takes and returns the zero-copy form, `MaxLen<RefVec<'_, Key>, 4>`, and a
[[client]] on a host uses `MaxLen<Vec<Key>, 4>`. The bytes are the same.

`MaxLen` bounds the length of one value. The number of [[resources]] in a resource [[array]], such as `stream!(adc[]: u16)`,
is a different thing, see [arrays](../api/arrays.md).

## Worst-case size at compile time

Every type has `SerializeShrinkWrap::MAX_SIZE: Option<MaxSize>`. It is `Some` when every part of the type is bounded:

- numbers and [[arrays]],
- `Option` and `Result`,
- structs and enums of such types,
- `MaxLen` lists and strings of bounded elements.

It is `None` as soon as anything can grow without a limit: a plain `Vec`, `RefVec` or `String`, a `RefBox`, or a
compressed sequence.

`MaxSize::buffer_len_of(T::MAX_SIZE)` is a buffer length that any value of `T` serializes into. It is an upper bound
and not the exact worst case. Every length counts as at least four nibbles. Padding is counted exactly, from the bit where
each field starts. [[Owned]] types don't have `MAX_SIZE` yet.

A generated `no_alloc` [[server]] also gets two [[constants]] for each [[method]]: `<METHOD>_REQUEST_MAX_LEN` and
`<METHOD>_RESPONSE_MAX_LEN`. They are the longest [[request]] that calls the method and the longest reply, or `None` when
an argument or the return type is unbounded. Firmware can then check at compile time that its message buffer is big
enough:

```rust
--8<-- "tests/bounded/src/lib.rs:request_fits"
```

## Requests without a client

Firmware that calls another device can use the generated client for firmware, `client = "embedded"`. Firmware that has a
link of its own can use the description of the requests alone, which needs neither the standard library nor an
allocator:

```rust
--8<-- "tests/bounded/src/lib.rs:requests"
```

Each item of the API gets a module with its path and a type per [[request]]. The type implements `RequestInfo`, which
names the types of the arguments and of the answer, and gives the longest request and the longest answer in bytes. The
firmware writes a request with `ww_client_server::builder::write_request` and reads the answer with
`ww_client_server::util::read_reply`.

Two constants cover the whole API. They differ in one part of an answer, the text of a [[common error]], which can be
64 bytes long:

| Constant | Type | Text of a common error | Use |
|----------|------|------------------------|-----|
| `MAX_LEN` | `Option<usize>` | Counted | Receive and reassembly buffers |
| `SLOT_LEN` | `usize` | Left out | A slot that holds one request and then its answer |

An error type of the API itself counts whole in both. Stream items, observe updates, and sink data are in neither.

`MAX_LEN` is `None` when a type of the API is unbounded. Every client but a bus client has it. `SLOT_LEN` appears with the
`slot_len` argument. With `slot_len = "auto"` it is computed, and an unbounded type is a compile error. The API above has
such a type, so its author gives the number of bytes.

## Numbers in a range

A number can have [[bounds]] too. A `Fixed` has a bounds parameter, such as `Range<0, 100>`, and the bounds are checked
when the number is decoded. A value that is out of range is refused before the [[handler]] runs, and a [[client]] refuses to
send it. The page [Numbers are typed](../std_library/units_in_the_model.md) shows the types. For other checks on the
fields of a struct, use [`validate`](../serdes/derive_reference.md#validate-path).

A bound caps how deep a list goes, but not how deep a type nests in itself. The next page,
[Recursive types](recursive_types.md), covers types that contain themselves.
