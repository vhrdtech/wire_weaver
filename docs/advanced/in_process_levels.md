---
level: advanced
---

# Levels and arrays in process

The door lock of [The same API in process](in_process.md) has doors: a [[resource]] array of a nested level, addressed
by index or by name. In the [[local trait]], every level gets a trait of its own, and the parent's trait hands out
its levels. This page shows how, for nested levels, resource [[arrays]] and [[keyed arrays]].

## Nested levels

An API with a nested level, here `ww_impl!(door[]: DoorApi)`, gets one trait per level. `ww_codegen!` names only the
root's trait, so each level names its own on its definition, with `#[ww_trait(local = "..")]`:

```rust
--8<-- "examples/door_lock_api/src/lib.rs:door"
```

The root's `ww_codegen!` then generates `DoorLock` and `Door`, each with its `Dyn` companion. The parent's trait
hands out the level through an accessor, and the level's own trait has the level's functions: `open`, `close` and
`read_is_open`.

The accessor is not async. Reaching a level never asks the device; only the level's functions do. The accessor's type
is an associated type of the parent's trait, so a local parent hands out a reference to a field:

```rust
--8<-- "examples/door_lock/src/lib.rs:accessor"
```

`&T` of any implementor implements the trait too, so `&LocalDoor` is a `Door`. The [[client]]'s accessor gives the
client's level struct, which implements `Door` as the root's client implements `DoorLock`.

A level defined in another crate keeps that crate's trait. The other crate generates it with its own `ww_codegen!`
and re-exports it at its root, next to the `#[ww_trait]` it belongs to. The root's trait finds it there.

A level whose API is known only at run time, such as another process's that may come and go, is not a nested level.
It is a [[mount]] ([Mounts](mounts.md)), and the trait hands out a view of it ([Mount slots](#mount-slots)).

## Resource arrays

An [[array]] of levels gets an accessor that takes the element's index and can fail. Every array also has
`<array>_valid_indices`, the indices that exist right now. A local implementation answers both from its own state, as
the accessor above does. The [[client]] reads the valid indices from the device.

An index that names no element is refused with `ErrorKind::BadIndex`, the same error a device answers for it. The
door lock has two doors, so `lock.door(2)` fails at once on the local lock. On the client, the accessor can't know the
device's indices, so the call on the door fails with `BadIndex` when it reaches the device. The call site of
[One call site](in_process.md#one-call-site) checks both.

An array of [[properties]], [[streams]] or [[sinks]] has no accessor. Its functions take the element's index as their
first argument after `cx`:

- `read_slot(cx, index)` and `write_slot(cx, index, value)` for `property!(rw slot[]: ..)`;
- `feed(cx, index)` for `stream!(feed[]: ..)`;
- `intake(cx, index, items)` for `sink!(intake[]: ..)`.

The index is a `u32` for an array declared `name[]`. An array with an index type of its own, such as
`channel[ChannelIdx]`, takes that type instead. The type converts into `u32` for the client (`From<ChannelIdx> for
u32`), and a served trait gets it back from the [[request]] through `TryFrom<u32>`. An index that doesn't convert is
answered `BadIndex`. `tests/serve_trait` runs every kind of nested level and array against a local implementation,
both directly and through the client.

## Keyed arrays

A [keyed array](../api/arrays.md#keyed-arrays) addresses its elements by a [[key]]: `keyed!(door by DoorName<'i>)`
follows `door[]`. Its trait gets three functions, and an [[array]] of levels a fourth one that the trait provides:

| Function | What it gives |
|----------|---------------|
| `door_index_of(cx, key)` | the index of the element with `key`, `None` when there is none |
| `door_key(cx, index)` | the key of the element at `index` |
| `door_keys(cx)` | an `ItemStream<KeyEvent<u32, DoorNameOwned>>`: elements as they appear and go away |
| `door_by(cx, key)` | the element itself: `door_index_of`, then the accessor `door` |

A key that borrows, such as `DoorName<'i>`, is taken and given in its [[owned]] form, `DoorNameOwned`. A local
implementation answers `door_index_of` and `door_key` from its table and builds `door_keys` from its own [[events]]. It
never implements `door_by`. The door lock's doors never change, so its `door_keys` sends every door once and ends:

```rust
--8<-- "examples/door_lock/src/lib.rs:keys"
```

The [[client]] asks the device once per key and keeps the answer in the [[connection]]'s key cache, which follows the
`keys` [[stream]]. The call site's `lock.door_by(cx, DoorNameOwned("front".into()))` therefore costs one [[request]] the first
time and none after that.

## Mount slots

A [[mount]] slot holds an API that is known only at run time. The parent's trait can't have a level trait for it, so
it hands out a view instead: `hub(cx)` for `mount!(hub)`, and `ext(cx, index)` with `ext_valid_indices`, `ext_index_of`,
`ext_key`, `ext_keys`, and `ext_by` for `mounts!(ext)`. A view, `wire_weaver::slot::SlotView`, answers four questions
about the slot:

| Function | What it gives |
|----------|---------------|
| `presence(cx)` | whether a backend is mounted, and which API it serves |
| `presence_changes(cx)` | an `ItemStream` of the presence now and after each change |
| `api(cx)` | the mounted API's model, `None` while nothing is mounted or the model is unknown |
| `api_with_tag(cx)` | the same model with the tag that names its API in requests |
| `request(cx, path, op)` | a call, read, write, stream open or resume, sink, or observe at `path` in the mounted API |

Requests go by path, with arguments and values as their bytes, because no Rust type of the mounted API is known when
the parent is compiled. A path starts at the mounted API's root. The helpers `call`, `read`, `write`, `open`,
`resume`, `sink`, and `observe` wrap `request`.

A path means something only in the API it was read from, so a view has to know that API before it sends a request.
`api(cx)` names the API whose model it hands out, and `for_api(&hash)` names one the program knows already. Once
another API is mounted, a request fails with `ErrorKind::Unavailable` and the cause `slot::MountChanged`, and nothing
runs. `MountChanged::of(&error)` finds that cause. Call `api(cx)` again and take the paths from the new model.

A method of the mounted API can use a slot of its own and pass that slot's `MountChanged` on. The method ran, so its
caller gets `ErrorKind::Unavailable` with another cause, and `MountChanged::of` answers `None`. A hand-written `ByPath`
that passes a request on into a slot calls `SlotView::route`, which keeps the slot's refusal for the caller.

A view remembers one API, so a program must not share one view between tasks that call `api(cx)`. A program that
shares a view, or keeps paths longer than the view, asks for the model and its tag in one call. It keeps both
together and names the tag in each request:

```rust
--8<-- "tests/mounts/src/forwarder/tests/local_trait.rs:slot_named"
```

A view that names no API is refused by a slot that counts its loads. The count is `load` in the slot's presence, and a
`MountCell` always has one. Clients on the wire name the API of their requests to such a slot by themselves. A slot
without a count serves a view that names nothing, and clients name nothing there.

An API without a hash serves a view that names none. A device that doesn't tell the hash of its API has none, and so
has a backend that serves while its presence is `Absent` or has an empty hash. Nothing protects a caller there: the
paths of one such API reach the next one.

A stream or an observation is checked when it opens. One opened through a `MountCell` ends when its backend leaves the
cell, also when the same API is mounted again. A stream ends with an error, which is `MountChanged` when another API
came. An observation ends with `Observed::Ended`.

On the [[client]], the view reaches the device's own slot through the client's mount view, so this asks
the hub that the TV process mounts:

```rust
--8<-- "tests/mounts/src/forwarder/tests/local_trait.rs:slot_view"
```

A local implementation fills its slot with a backend, any type that implements `wire_weaver::slot::MountBackend`. A
connection to a device (a `Commander`) and a client's mount view are backends, and `MountCell` is a slot that the
program fills and empties at run time. An empty cell is `Absent`, and requests to it fail with
`ErrorKind::Unavailable`:

```rust
--8<-- "tests/mounts/src/forwarder/tests/local_trait.rs:slot_impl"
```

Behind `Authorized`, getting the view asks nothing. Each function of the view then asks the hook first, with the
items a server's hook sees for the same request: the slot, its `api`, and the mounted API's items with the effects
that the mounted API declares. `Resource::mount` names the mounted API's path and model, and `Resource::payload` has
the request's bytes. A request runs for the principal that a hook names. A sink is asked as a stream's open, then
each of its items as a write that carries the item, as a server asks them. A denied item is dropped, and the sink
answers `Denied` once it closed. Here the hook refuses
every item with the `edit` effect, so the hub's `add` is denied before it reaches the hub:

```rust
--8<-- "tests/mounts/src/forwarder/tests/local_trait.rs:slot_fill"
```

The program mounts a backend whenever it has one. The view's presence follows, and its requests go to the API it names:

```rust
--8<-- "tests/mounts/src/forwarder/tests/local_trait.rs:slot_mount"
```

`open` answers a plain stream's items as `PathAnswer::Stream`. A [[counted stream]] or a [[reliable stream]] answers
`PathAnswer::Positioned`. Its items are the `Positioned` items of the typed call, with their values as bytes. The
session comes first, then values at their positions and gaps. `resume(cx, path, cursor)` continues such a stream from a
[[cursor]]. Batched streams are refused with `ErrorKind::Unimplemented`. A server that serves a trait ([Serving a trait](serve_trait.md)) leaves a
slot's handlers, `get_<slot>_presence` and `<slot>_request`, to the program.

## The whole API by path

A program that has an API's arguments only as bytes can call a local implementation by path, as a slot's view does.
An example is a tool that turns JSON into argument bytes with `ww_json`. For a root trait `Plant`, the API crate gets
`PlantByPath<T>`, which wraps any implementor of `Plant` and implements `wire_weaver::by_path::ByPath`. No server
and no client sit in between:

```rust
--8<-- "tests/serve_trait/src/by_path_tests.rs:by_path"
```

A path is the same one a client sends: item ids from the root, with an element's index right after its array's id.
`PlantByPath` walks it through the levels' accessors, decodes the arguments or the written value, calls the trait,
and encodes the answer as the wire carries it:

| Request | Answer |
|---------|--------|
| a method, `PathOp::Call` | its return value, a declared `Result` included; empty for a method without one |
| a property, `PathOp::Read` | its value |
| a property, `PathOp::Write` | empty; `Result<(), E>` for a property with an error type `E` |
| a plain stream, `PathOp::Open` | its items, and its stream function's result as `opened` (an `Err` as plain bytes) |
| a counted or reliable stream, `PathOp::Open` | the same, with each item's position, as `PathAnswer::Positioned` |
| a counted or reliable stream, `PathOp::Resume` | its items from the cursor on, with their positions; `opened` is empty |
| a sink, `PathOp::Sink` | empty, once the sink closed; each item is its bytes, a byte slice's item the bytes themselves |
| an array's id, `PathOp::Read` | its valid indices |
| a `keyed!` companion | `index_of`, `key`, and `keys` by their ids under the companion |
| a level's own path, `PathOp::Observe` | the values of its properties as they change, as `PathAnswer::Observed` |
| a mount slot | its presence at `[slot, 0]`; a request at `[slot, 1, ..]`, with `PathOp::in_mount`, goes to the slot's view |

A path into a mount slot has ids of two APIs, and only the caller knows which API it read the second part from.
`PathOp::in_mount` names it by the tag that `SlotView::api_with_tag` gives. `ApiTag::of_owned` makes one from the hash
in the slot's presence. A slot that counts its loads refuses the request without that name, unless the parent's trait
names the API itself with `for_api`:

```rust
--8<-- "tests/mounts/src/forwarder/tests/local_trait.rs:in_mount"
```

A server can fill a slot from a program and serve it to clients on the wire. The slot's handler gets a `MountRequest`.
Its `path_op()` answers the request as a `PathOp` with every API that the client named, and `SlotView::enter` takes the
slot's own name off and compares it. `path_op()` answers `None` for a request that has no form by path, such as a
commit or an `Introspect`. `path_op::slot_failure_error` tells the client that the module was replaced, so that it
learns the new API. A handler that passes on the presence of a `MountCell` has a count of loads in it. A handler that
sends a presence without a count gets requests without a name, and has to take them.

A path through a slot in a slot takes a name for each, the innermost first: `op.in_mount(inner).in_mount(outer)`. A
`Commander` takes one for each slot inside its device. It learns the slot's API at the first such request and keeps
that view, so the next requests take one round trip each. It keeps the views of the 16 slots used last.

Wrap an `Authorized` implementor to have its hook asked, with the same paths and items as for the typed calls.
`with_api` gives the wrapper the API's model, which `ByPath::api` answers. A sink's item that doesn't decode ends the
sink with an `ErrorKind::Internal` error, after the items before it. Batched streams and items that the
local trait leaves out answer `ErrorKind::Unimplemented`, and so does a path that names no item.

A write that the API refuses with the property's own error is an answer, not an `Err`. A caller that checks only for
`Err` takes it for done. `PathAnswer::into_written` tells the two apart, and `Written::error` decodes the refusal with
the API's model:

```rust
--8<-- "tests/serve_trait/src/by_path_tests.rs:refused_write"
```

`by_path::write_error(api, path)` gives the error type of a property's writes, `None` for a property without one.
Transport errors and common errors stay an `Err`. The answer is the same from a local implementation, a `Commander`
and a mount slot's view, also through the hub. A `Commander` needs the API's model for it. Without the model, a
refusal is an `ErrorKind::Internal` error.

## Observing by path

`PathOp::Observe` [[observes]] [[properties]] of one [[trait level]], named by the level's path (empty for the root). A
caller that has only the API's model asks `by_path::observable(api, path)` which properties of the level can be
observed. Each comes with its index, name, and type, and with `batched` set when the device can send every sample:

```rust
--8<-- "tests/serve_trait/src/observe_path_tests.rs:observe"
```

The answer is an `Observation`. `granted` and `refused` say what is observed, and why the rest is not. `updates` yields
one item at a time:

| `Observed` | When |
|------------|------|
| `Value { index, t, value }` | each granted property's value now, then its updates; `t` is the device's time when the update has one |
| `Missed { updates }` | updates were lost on the way |
| `Disconnected`, `Resumed` | the link went down, or is back, on a connection that is kept |
| `Ended(reason)` | the last item: `LevelGone` for a removed element or an unmounted backend, `DeviceGone` for a lost device |

The samples of a `+batched` property come one by one, oldest first, each with its own time. Dropping `updates` ends the
observation. The same request works on a local implementation, on a `Commander`, and on a mount slot's view, also
through the [[hub]].

On a device it joins the level's one subscription, so a value may come again when another
[[observer]] joins. A local implementation sends every change and refuses `ObserveMode::Samples`. Arrays of properties
(`name[]`) can't be observed.

A hook is asked about the level (`Access::Observe`), then about the read of each property. One refusal refuses the
whole request.

## Where to go next

- [A service on the PC](pc_service.md): serving an API from a program on the PC, the step before serving a
[[local trait]].
- [Arrays](../api/arrays.md): [[resource]] and [[keyed arrays]] as the device declares and serves them.
