---
level: advanced
---

# Properties in depth

[Properties](../basic/properties.md) declares a [[property]], serves it with `get_set` [[handlers]] and reads and writes it
from a host. This page covers the rest. It shows a property with its own error type, a property served as a plain
field, and the host's options for each read and write. The example trait below has one property of each
access, and one with an error type:

```rust
#[ww_trait]
trait MyDevice {
    property!(ro button_pressed: bool);
    #[effect(actuate)]
    property!(rw speed: f32);
    #[effect(actuate)]
    property!(wo beep: u16);
    #[errors(TooBig, NotSet)]
    #[effect(edit)]
    property!(rw mode: u8, ModeError);
}
```

`+observe` lets hosts [[observe]] a property, see [Observing changes](#observing-changes).

Any type the [[SerDes]] system supports can be a property. A property may also name an error type after the value's:
in `property!(rw mode: u8, ModeError)`, reads and writes may fail with `ModeError`. `#[errors(..)]` above such a property
lists the variants it returns, as on [[methods]]; [Errors](errors.md#which-errors-a-method-returns) has the details.
With `#[optional]` or `#[optional(group)]`, a device may leave a property out, as [Optional items](optional_items.md)
shows. A property can also be an [[array]], `property!(rw gain[]: f32)`, as [Arrays](arrays.md) shows.

## Device side

A [[server]] implements each [[property]] in one of two ways. The `property_model` argument of `ww_codegen!` picks one
per property. It is a comma-separated list of `regex=get_set|value_on_changed` rules, where the regex matches the
property's name and `_` stands for the rest. `get_set` is the default.

```rust
mod server_impl {
    wire_weaver::ww_codegen!(
        my_device_api :: MyDevice for super::Server,
        server = true, no_alloc = true, use_async = false,
        property_model = "speed=value_on_changed, _=get_set",
    );
}
```

`ww api scaffold <api_crate> --property-model ".."` prints the [[handlers]] and fields either way.

### `get_set`: handlers

You write `get_<name>` for reads and `set_<name>` for writes:

```rust
impl Server {
    fn get_button_pressed(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> GetResult<bool, ()> {
        Value(self.button.is_low())
    }

    fn set_beep(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>, freq: u16) -> SetResult<()> {
        self.buzzer.start(freq);
        Set
    }

    fn get_mode(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> GetResult<u8, ModeError> {
        match self.mode {
            0 => GetError(ModeError::NotSet),
            mode => Value(mode),
        }
    }

    fn set_mode(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>, mode: u8) -> SetResult<ModeError> {
        if mode > 10 {
            return SetError(ModeError::TooBig);
        }
        self.mode = mode;
        Set
    }
}
```

- `GetResult<T, E>`: `Value(v)` answers the read with `v`; `GetError(e)` answers with the error; `Unimplemented`
  answers `ErrorKind::Unimplemented`.
- `SetResult<E>`: `Set` acknowledges the write; `SetError(e)` answers with the error. The value then stays as it was
  unless the [[handler]] changed it. `Unimplemented` answers `ErrorKind::Unimplemented`.
- Both have `Failed(failure)` too (`std`): a host [[server]]'s own answer, such as `Denied`, from a call through the API's
  [local trait](../advanced/serve_trait.md). `RpcResult` of a [[method]] has it as well.
- `E` is the [[property]]'s error type, `()` without one. The error goes to the host as bytes, in
  `ErrorKind::UserBytes`.

Both answer right away: a property has no deferred answer. Handlers get `cx: &mut Context<'_, impl BlockingEventOut,
Medium>` (`impl EventOut` and `async fn` for `use_async = true`), properties in [[arrays]] their index chain after it.

### `value_on_changed`: a field

The generated code reads and writes a field of the [[server]] struct named like the [[property]]. After a write that
changed the value, it calls `changed_<name>`. The type needs `PartialEq`, and writing the same value calls nothing:

```rust
struct Server {
    speed: f32,
}

impl Server {
    fn changed_speed(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {
        self.motor.set_speed(self.speed);
    }
}
```

Reads and writes can't fail with this model: a property whose writes have to be checked uses `get_set`. Properties of
nested traits carry the trait item chain in their names (`self.motor_speed`, `changed_motor_speed`), as every [[handler]]
does.

### Observing changes

A host can watch a [[trait level]]'s `+observe` [[properties]] instead of polling them. Each update carries the subset
that changed, instead of one message per value. [Observing properties](../advanced/observe_levels.md) has the full
picture: the device side, the host side, the [[wire format]] and the cost against plain [[streams]]. To declare one,
add the flag to the property:

```rust
#[ww_trait]
trait Motor {
    property!(ro+observe speed: f32);
    property!(ro+observe current: f32);
    #[effect(edit)]
    property!(rw+observe mode: u8);
    #[effect(edit)]
    property!(rw gain: f32); // not observable
}
```

#### Before observe requests

`stream_data_ser().<name>_send(&value, out)` (`_send_blocking` for sync [[servers]]) still sends one property's value as
[[stream]] data on its own path. Observe [[requests]] replace this older way. Generated [[clients]] receive such data
with `observe_<name>()` for [[properties]] without `+observe`: a plain `Stream<T>`, and no request goes to the device.
For `+observe` properties, `observe_<name>(mode)` is the [[observe]] request of the next section.

## Host side

Generated [[clients]] have `read_<name>()`, `write_<name>(value)` and `observe_<name>()` per [[property]], as its access
allows. You prepare a read or a write first, then send it async, blocking or as a promise:

```rust
let speed = device.read_speed().read().await?;            // Result<f32, Error>
device.write_speed(1500.0).write().await?;                // waits for the device's acknowledgement
device.write_speed(1500.0).write_forget().await?;         // no answer asked for, nothing waited for
let pressed = device.read_button_pressed().blocking_read()?;
let mut read = device.read_speed().read_promise("speed"); // read it each frame of a GUI
```

- A write to a property with an error type returns `Result<(), CallError<E>>`: `CallError::Device(e)` is the
  device's error, decoded, see [Errors](../basic/errors.md#handling-errors-on-the-host). Without one it returns
  `Result<(), Error>`.
- A read returns `Result<T, Error>`. A device's error arrives as `Error::RemoteError` with `ErrorKind::UserBytes`,
  which holds the error's bytes (`E::from_ww_bytes`).
- `ErrorKind::Unimplemented` (`CallError::Unimplemented { .. }` for writes) is a [[handler]] returning `Unimplemented`, or a
  property the device left out.
- `.with_timeout(..)` overrides the [[request]] timeout for one read or write.
- Several [[resources]] fit in one request when the [[server]] is generated with `multi_req = true`; a server without
  it refuses the request. Each index is answered on its own, as `Result<T, ErrorOwned>` per item, in order.
  [Multi requests](multi_requests.md) shows the generated, array and dynamic client calls.
- With an `#[errors(..)]` list, the generated client warns when a write fails with a variant outside it (the
[[dynamic client]] checks reads too).

The dynamic client and Python have the same per property: `dev.speed.read()`, `dev.speed.write(1500)`
([Python](../python.md#using-the-api)).

### Observing

A generated [[client]] [[observes]] [[properties]] with `observe(cfg)` per [[trait level]] and `observe_<name>(mode)`
per property. `.subscribe()` returns an `Observer` with a cache of the latest values, and it resumes after a
reconnect. [Observing properties: the host side](../advanced/observe_levels.md) has the full API. It also shows the
same from the [[dynamic client]], the `ww` tool and Python, with no generated code at all.

## Const items

A value that never changes while the firmware runs is a [[constant]], not a [[property]]. [Constants](constants.md), the page
before this one, shows how to declare one and how a host reads it.

## Where to go next

[Traits in depth](traits.md), the next page, groups [[properties]], [[methods]] and [[streams]] into traits inside traits.
