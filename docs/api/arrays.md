---
level: advanced
---

# Arrays

A [[property]], [[stream]], [[sink]] or trait can be an [[array]] of [[resources]], written with `[]` after its name:

```rust
#[ww_trait]
trait Board {
    stream!(adc[]: u16);
    #[effect(outbound)]
    sink!(lanes[]: [u8]);
    #[effect(edit)]
    property!(rw gain[]: f32);
    ww_impl!(port[]: ww_gpio::Bank);
}
```

[[Methods]] can't be arrays; put them in an array of traits instead. The length isn't part of the API. The device
says which indices exist with a `valid_indices_root_<name>()` [[handler]] that returns `ValidIndices`, a range or a
list. The device answers a [[request]] for another index with `ErrorKind::BadIndex`.

The API itself can't fix a length yet (`adc[8]`, `motor[1..=4]`). To bound the length of a list or string inside a resource's type, use
[`MaxLen`](../advanced/bounded_values.md#bounded-lists-and-strings-maxlent-n).

On the host, an array item takes its index first: `device.port(0).pin(3).read_pull()`, `device.adc(2).call()`. On the
device, every handler of an item inside arrays, at any depth, gets the indices that lead to it. They come as one more
argument after `cx`, `index_chain: [ww_client_server::ResourceIndex; N]`, and `ww api scaffold` prints the exact
signatures. The generated code stays flat: the whole API tree becomes plain function calls on the [[server]] struct,
with no per-index state.

One request can read, write or call a whole array, see [Multi requests](multi_requests.md).

## Array of resources vs resource of array

Here, `led` is itself an [[array]]: each index is a [[resource]] of its own, with its own path. A host reads and
writes each one separately.

```rust
#[ww_trait]
trait ArrayOfResources {
    #[effect(actuate)]
    property!(rw led[]: bool);
}
```

Here `led` is one resource whose type is an array: a host reads and writes all three values in one go.

```rust
#[ww_trait]
trait ResourceOfArrays {
    #[effect(actuate)]
    property!(rw led: [bool; 3]);
}
```

Both together:

```rust
#[ww_trait]
trait ArrayOfArrays {
    #[effect(actuate)]
    property!(rw rgb_led[]: [u8; 3]);
}
```

## Keyed arrays

A [[keyed array]] addresses its elements by a [[key]] instead of an index. [Keyed arrays](keyed_arrays.md), the next page,
covers them.
