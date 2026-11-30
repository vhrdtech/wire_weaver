---
level: advanced
---

# Multi requests

A multi [[request]] (CLT-15) answers several [[resources]] in one request and one reply, instead of one round trip per resource. It reads or writes several different [[properties]] or [[methods]] at the same level, or the same property or method across a whole [[array]]. The device answers each index on its own, so one bad index never fails the others.

Use a [[multi request]] to cut round trips on a slow link or one with a high latency. It reads a dashboard's worth of properties, sets every channel of an instrument, or backs up and restores a whole array. For a single resource, a plain read, write or call is simpler and is already one round trip.

The example is the [bench supply](../basic/errors.md#the-bench-supply). The program `bench_supply_multi` sends three requests. It sets the voltage limit of both channels in one, reads both back in another, and reads two different properties in a third. Start the [[simulated device]] with `cargo run -p bench_supply --example bench_supply_sim` first, then run the program:

```console
--8<-- "docs/generated/bench_supply/multi.txt"
```

## Server side: `multi_req = true`

A [[server]] only answers `MultiRead`, `MultiCall` and `MultiWrite` when it opts in with `multi_req = true`, as the bench supply does:

```rust
--8<-- "examples/bench_supply/src/lib.rs:codegen"
```

The [[request]] kinds themselves are behind the `multi` feature of `ww_client_server`. Hosts have it through `std`; a
firmware that depends on `ww_client_server` with `default-features = false` turns it on:

```toml
ww_client_server = { version = "..", default-features = false, features = ["multi"] }
```

A server generated with `multi_req = true` in a firmware without the feature stops with a compile error that says
so. A firmware built without it doesn't link the decoders of `MultiIndex` and `MultiArgs`. Together with `streams`,
that saves about 1600 bytes at `opt-level = "z"` on a Cortex-M0+, and about 12 % of the instructions per plain request
([the tables](../serdes/code_size_hot_paths.md#request-kinds-a-firmware-leaves-out-multi-and-streams)).

Such a firmware reads a [[multi request]] as `RequestKind::Unknown`. The [[discriminants]] are fixed, so it misreads nothing past
them. It answers with `OperationNotSupported`, at the error site `err_seq::REQUEST_KIND_UNKNOWN` (61).

Without `multi_req = true`, a server refuses the request. With it, the [[dispatcher]] gets one more arm. That arm
treats every index of `MultiCall`/`MultiRead`/`MultiWrite` as a `Call`/`Read`/`Write` of its own:

- An index that fails gets an error in its own slot, and the rest go on.
- The request never panics on malformed input: an unknown path, a mode the server doesn't support, a path at the
  depth limit.
- The answer is an `EventKind::Value` holding an [`EitherAnyVec`](#the-reply-an-eitheranyvec-of-results) of
  `Either<Error, value>`, one per index, in index order.

Multi requests cost flash, which is why `multi_req = true` is an opt-in and not the default. Every [[handler]] whose
reply can end up inside a multi response gets an extra branch in its serialization path. One `bool` decides at run time whether it writes the value directly or into the shared
`EitherAnyVec`. That comes on top of the multi dispatcher itself. Flash use grows with the number of [[resources]] the
server has, not once for the feature.

## `MultiIndex`: which resources

`multi_idx: MultiIndex<'i>` names the indices at the one path element where they diverge. On the [[client]] side,
[`split_common`](#the-generated-client-api) finds that element:

| Variant | Meaning |
|---|---|
| `List(indices)` | exactly these indices, answered in the given order |
| `Range(a..b)` | `a..b`, ascending; `a >= b` is an empty list, not an error |
| `Mask32(bits)` | bit `i` set selects index `i`, so up to 32 indices in one request |

`in_each_array_id: Option<ResourceIndex>` (`Index<Resource, UNib32>`, the bytes of a `UNib32`) is one more path
element. It is the same for every index and comes right after the varying one. For example, `multi_idx` selects
elements of `pin[]`, and `in_each_array_id` names `set_level` inside each selected pin. The [[request]]'s own path is
the common prefix that every index shares: everything before the varying element.

## The reply: an `EitherAnyVec` of results

The answer is a `shrink_wrap::either_any_vec::EitherAnyVec` ([SW-10](../serdes/sparse_slots.md)), read with
`EitherAnyVecIter`. Both sides know the type of each slot from the API model: the error type, and the index's own
value type. The bytes don't store it. They don't store the element count either, which `multi_idx.len()` gives.

`EitherAnyVec` stores one bit per element, `Left` for an error or `Right` for a value. It then stores the bytes of
each element, packed with no [[padding]] between elements.

`OptionAnyVec`, which [`sparse` structs](../serdes/sparse.md) use, is built on the same machinery. `EitherAnyVec` is
for a vec where every slot is present and holds one of two types, instead of an optional value of one type.

### A byte-level example

The example answers three indices as `Either<SimpleError, _>`. The first fails (`SimpleError::BadIndex`), the second
is a `u8` (`7`) and the third a `u16` (`0x1234`). That is the shape of a `MultiRead` reply where one index is out of
range:

```rust
use either::Either;
use shrink_wrap::either_any_vec::EitherAnyVecWriter;
use shrink_wrap::prelude::*;

#[derive_shrink_wrap(borrowed, derive(Debug, PartialEq), ww_repr = u8)]
enum SimpleError {
    BadIndex,
}

let mut buf = [0u8; 16];
let mut wr = EitherAnyVecWriter::new(&mut buf).unwrap();
wr.write::<SimpleError, ()>(Either::Left(SimpleError::BadIndex)).unwrap();
wr.write::<SimpleError, u8>(Either::Right(7)).unwrap();
wr.write::<SimpleError, u16>(Either::Right(0x1234)).unwrap();
let bytes = wr.finish_and_take().unwrap();
assert_eq!(bytes, [0x60, 0x00, 0x07, 0x34, 0x12, 0x01]);
```

The bytes read as follows:

- `60` is the flag byte, one bit per element, MSB first: `011` then padding, for `Left`, `Right`, `Right`.
- `00` is the `BadIndex` [[discriminant]].
- `07` is the `u8`, and `34 12` the `u16`, little-endian.
- The trailing `01` is the length in bytes of the one `Unsized` value, `SimpleError`, which isn't marked `sized`.
  `EitherAnyVec` stores the lengths of unsized elements in reverse order at the back, as `OptionAnyVec` does.

## The generated client API

### Several resources at the same level

`MultiRead<Out>`, `MultiCall<Out>` and `MultiWrite<Out>` (`wire_weaver_client::MultiRead`/`MultiCall`/`MultiWrite`)
take tuples of 2 to 8 of the generated `PreparedRead`/`PreparedCall`/`PreparedWrite` builders, at any depth. The
[[resources]] must share a common path prefix and diverge at exactly one element. One more shared element may follow,
such as the same [[property]] across two [[array]] elements:

```rust
--8<-- "examples/bench_supply/examples/multi.rs:tuple"
```

Each item comes back as `Result<T, ErrorOwned>`, in the order of the tuple. The [[client]] compares the serialized bytes
of the items and picks `MultiArgs::Same` or `MultiArgs::Different`: one argument or value for every index, or one
each.

The same resource can be in a tuple more than once (CLT-49), such as two writes over the same I2C bus:
`(i2c.i2c_write(a, x, None), i2c.i2c_write(a, y, None)).multi_call()`. Its id repeats in the [[request]]'s index list
(`List([id, id])`). The device handles the indices one after another in that order, and the answers come back in
tuple order.

### The same resource across a whole array

`read_array`, `call_array` and `write_array` (with `_blocking` twins, in `wire_weaver_client::multi`) take a
`MultiIndexOwned` selector. They also take the generated per-index accessor as a closure:

```rust
--8<-- "examples/bench_supply/examples/multi.rs:write_array"
```

The closure runs once per index on the host, with no network traffic, only to find the path the indices share. Reading back works the same way:

```rust
--8<-- "examples/bench_supply/examples/multi.rs:read_array"
```

### Methods returning `Result`

A method returning `Result<T, E>` goes into a tuple `multi_call` and into `call_array` like any other (CLT-48), with
or without `#[errors(..)]`. It mixes freely with [[methods]] without `Result`. Its position answers exactly what its
own `call()` would, `Result<T, CallError<E>>`. Moving a call into a batch therefore doesn't change how you handle its
result:

- `Ok(value)`: the method returned `Ok`;
- `Err(CallError::Device(e))`: the method returned `Err(e)`, checked against its `#[errors(..)]` list as in a
  single call (see [Errors](errors.md#which-errors-a-method-returns));
- `Err(CallError::Unimplemented { .. })`: the device's [[handler]] returned `Unimplemented`;
- `Err(CallError::Client(Error::RemoteError(e)))`: the index itself failed (`BadIndex`, `ArgsDesFailed`, ..).

A method without `Result` keeps answering `Result<T, ErrorOwned>`.

```rust
// ww_i2c: a write, then a register read of a USB-PD controller, in one USB round trip
let (written, read) = (
    i2c.i2c_write(addr, data, None),
    i2c.i2c_read(addr, kind, 4, None),
)
    .multi_call()
    .await?; // the whole request failed: link, timeout, server without multi_req
written?;
let bytes = read?; // CallError<I2cError>: Device(Nack), Unimplemented or Client

// the same fallible method across an array: Ok and Err mixed, one entry per index
let r = call_array(MultiIndexOwned::Range(UNib32(0)..UNib32(4)), |i| {
    client.unit(i).halve(i as u8)
})
.await?;
assert!(matches!(r[1], Err(CallError::Device(MethodError::Odd))));
```

Nothing changes on the device. The [[server]] already puts the method's own `Result<T, E>` into the index's slot,
the same bytes as a single call's answer.

## The dynamic client

`DynResource::multi_read`, `multi_write` and `multi_call` are the same three operations without generated code:

- `child` names the [[resource]] inside the [[array]]'s trait. It is `None` for an array of a flat [[property]] or
  [[method]], such as `property!(led[]: bool)`.
- `DynMultiArgs` and `DynMultiValue` give `Same`, one value or argument list for every index, or `Different`, one per
  index in `multi_idx` order.

```rust
let channel = root.child("channel").unwrap();
channel
    .multi_write(
        cmd,
        MultiIndexOwned::List(ww_client_server::resource_path([0, 1, 2]).to_vec()),
        Some("gain"),
        DynMultiValue::Different(&[num(N::F32(0.1)), num(N::F32(0.2)), num(N::F32(0.3))]),
    )
    .await
    .unwrap();
```

## Errors per index, and for the whole request

Most problems land on the one index they belong to and leave the rest answered:

- an unknown path or index (`BadIndex`, `BadPath`);
- a [[property]] or [[method]] the device left out (`Unimplemented`);
- one entry of `MultiArgs::Different` that doesn't deserialize (`ArgsDesFailed`);
- a write whose value doesn't fit its property (`PropertyDesFailed`).

A [[deferred method]] called inside a multi [[request]] answers `OperationNotSupported` in its slot instead of running (see
[Limits](#limits)). The rest of the request still goes through.

The whole request fails, with no `EitherAnyVec` at all, only for something that isn't about one index:

- the path is deeper than the depth limit (`BadPath`);
- `MultiArgs::Different` itself doesn't deserialize as a list (`ArgsDesFailed`);
- the answer doesn't fit the reply buffer (`ResponseSerFailed`).

The last one is also why a huge `Range`, such as `0..u32::MAX`, fails outright rather than running for billions of
indices.

## Limits

- Depth: the [[request]]'s own path, the varying element and an optional `in_each_array_id` must stay within
  `MAX_DEPTH`. It is 16 for every API; [API-12](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md)
  would compute it per API. A path one level over fails the whole request with `BadPath`.
- A [[deferred method]] inside a [[multi request]] gets `OperationNotSupported`, even one that defers although its
  `method_model` says `immediate`. A [deferred](methods.md#deferred) reply is tied to one request's `seq`, which a
  shared slot can't carry.
- A [[trait level]] itself, not a leaf [[resource]], answers `OperationNotSupported` inside a multi request. So does a
  [[server]] without `multi_req = true`, for any multi request, and a firmware whose `ww_client_server` is built
  without `multi` (site 61).

## Where to go next

[Effects and the API model](metadata.md), the next page, says what calling a [[method]] or writing a [[property]] does to the
device.
