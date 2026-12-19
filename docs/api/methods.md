---
level: advanced
---

# Methods in depth

[Methods](../basic/methods.md) declares a method with arguments and a return value, writes its [[handler]] and calls it
from a host. This page covers the rest. It explains arguments that a later version adds, and the [[server]]'s steps and its
two flavours. It also covers answers sent later, the handler's context, and the [[client]]'s errors. The example trait below has
[[methods]] of several shapes:

```rust
#[ww_trait]
trait MyDevice {
    #[effect(actuate)]
    fn led_on();
    #[effect(actuate)]
    fn set_brightness(value: Fixed<Ratio, Centi, u8, Range<0, 100>>);
    #[effect(read)]
    fn temperature() -> Point<Celsius, Fixed<Kelvin, Centi, i16>>;
    #[effect(edit)]
    fn user_type(state: State);
    #[effect(read)]
    fn user_ret_type() -> UserType<'i>;
}

#[derive_shrink_wrap]
#[ww_repr(unib32)]
pub enum State {
    Off,
    On,
}

#[derive_shrink_wrap]
#[owned = "std"]
pub struct UserType<'i> {
    a: u8,
    b: RefVec<'i, u8>,
    c: SomeOtherType<'i>
}
```

A method takes any number of arguments, of any [ShrinkWrap](../serdes/shrink_wrap.md) type. Arguments evolve like
struct fields, see [arguments that evolve](arguments.md). A method that can fail returns
`Result<T, E>`, see [Errors](errors.md). A quantity has its unit in its type (`Fixed`, `Point`, from `ww_si`), never
in the argument's name: see [Numbers are typed](overview.md#numbers-are-typed).

## Arguments that evolve

[Arguments that evolve](arguments.md) has a chapter of its own.

## Server side

The [[server]] side reads [[requests]] from [[clients]] and passes each one to a function you write. It takes these
steps for every request:

1. It reads the incoming bytes into a `ww_client_server::Request`.
2. It follows the [[resource]] path in the `Request` to the resource, or answers with a `BadPath` error.
3. It picks the action for the resource's kind: a call, a read, a write and so on.
4. It reads your types out of the request: [[method]] arguments, [[sink]] data or [[property]] values to set.
5. It calls your [[handler]].
6. It writes your types into the reply: method return values, [[stream]] data or property values read.
7. It sends the reply back to the client.

The generated code comes in two flavours, `async` and `sync`. The only difference is that the async version `await`s
each handler.

Either flavour can also turn on the `deferred` mode for the methods you choose. A deferred handler returns at once
and sends its answer later. A method such as `move_motor(x: f32) -> Result<(), Error>` may take a long time to finish.
Without deferred, it would block every other resource of the API until then.

### async

On the [[server]] side, `ww_codegen!` ties the generated code to your implementation:

```rust
use api::{State, UserType};

struct ServerState {
    // any user data required for the server to function (e.g, peripherals, channels)
}

impl ServerState {
    async fn led_on(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        /* do things */
        Ready(())
    }
    async fn temperature(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<Point<Celsius, Fixed<Kelvin, Centi, i16>>> {
        Ready(Point::from_raw(2000)) // 20.00 °C
    }
    async fn user_type(&mut self, _cx: &mut Context<'_, impl EventOut>, state: State) -> RpcResult<()> {
        Ready(())
    }
}

mod server_impl {
    wire_weaver::ww_codegen!(
        api :: MyDevice for super::ServerState,
        server = true, no_alloc = true, use_async = true,
    );
}
```

`ww_codegen!` implements `async fn process_request_bytes(bytes, scratch, out, medium) -> Result<..>` on
`ServerState`, which reads a [[request]], calls one of the [[handlers]] and writes the reply into `scratch`.
`ww api scaffold <api_crate>` prints every handler the server must implement, with its exact signature.

### sync

With `use_async = false`, `ww_codegen!` generates a blocking implementation. Its [[handlers]] are plain `fn`s and take
`cx: &mut Context<'_, impl BlockingEventOut>`. A sync [[server]] also runs on the async `ww_device::Server`.

### Events sent while a request is served

On both `ww_device` servers the [[events]] a handler sends through `cx` go through one queue type (`EventQueue`, in
the event scratch buffer), whatever the medium, so a firmware serving several media compiles the dispatcher once. They
all go out before the reply. The async server runs the dispatcher in `EventBuffer::serve`: when an event doesn't fit
what the buffer has left, the handler waits while the buffer is sent into the medium, so a slow medium holds the
handler back and each event may take the whole buffer. The backend's `Lock` (`WireWeaverAsyncApiBackend::Lock`) guards
the queue's bookkeeping, never a serialization: `NoopRawMutex` costs nothing where the server runs in thread mode,
`CriticalSectionRawMutex` keeps the server's future `Send` for an interrupt executor or a host runtime. The
blocking server sends each event as it is written (`BlockingEventQueue`, `EventBuffer::with_blocking_sink`), into a
medium that need not be `Send`. A deferred reply keeps its [[request]]'s priority: an urgent one is flushed at
once. An event longer than the event scratch buffer fails with `SendError::Serialize`; under `std` a deferred reply
that long is kept on the heap until it is sent. A message over the link's message limit (`EventBuffer::max_message_len`,
the agreed limit on `ww_device`) is refused when sent, with `SendError::Sink`, so a reply that long gets the [error of
its own](large_messages.md#over-the-limit). Updates sent outside of a request, through `Server::sink()`, don't go
through the queue.

### Handler context

Every [[handler]] ([[methods]], `get_`/`set_`/`changed_` of [[properties]], `sideband_`/`write_` of [[streams]]) gets a
[`Context`] (`cx: &mut wire_weaver::Context`) as the first argument:

* `cx.seq()` - [[sequence number]] of the [[request]], 0 if the [[client]] does not expect a reply.
* `cx.medium()` - the [[medium]] the request came from. `ww_codegen!(.., medium = "crate::Medium")` sets its type
  (`()` by default), and `Server::with_medium(..)` sets its value. A device with USB and CAN runs one [[server]] per
  medium, all handling requests with the same server state.
* `cx.priority()` - the request's priority (`wire_weaver::Priority`), its reply goes out at once when it is urgent,
  see [latency and priority](../advanced/framer.md#latency).
* `cx.reply_to()` - medium, seq and priority to answer a deferred call later, `None` if no reply is expected.
* `cx` sends [[events]]: stream updates and property updates with the generated
  `stream_data_ser().<name>_send(&value, cx).await` (`_send_blocking` for sync servers), or any event with
  `send_event()`. Events sent from a handler go out before its reply.

```rust
#[derive(Copy, Clone, PartialEq)]
enum Medium { Usb, Can }

impl ServerState {
    async fn start_adc(&mut self, cx: &mut Context<'_, impl EventOut, Medium>, rate: u32) -> RpcResult<()> {
        if cx.medium() == Medium::Can {
            self.adc_rate = rate.min(100);
        }
        // first sample right away, the rest from the event loop through server.sink()
        _ = server_impl::stream_data_ser().adc_send(&self.sample(), cx).await;
        Ready(())
    }
}
```

`cx` only reaches the medium the request came from. Events for other media are sent from the event loop through
their servers' `sink()`.

### deferred

`method_model = "move_motor=deferred, _=immediate"` lets a [[method]] return `Deferred` and answer later. The [[handler]]
keeps `cx.reply_to()`. The generated `ServerState::move_motor_send_return(out, reply_to, output)` sends the reply
(`_send_return_blocking` for sync), where `out` is another handler's `cx` or `server.sink()` of `reply_to.medium`.
The reply to an urgent [[request]] goes out at once. Other replies wait for the accumulation window like every message
(see [latency and priority](../advanced/framer.md#latency)).

A [[deferred method]] on a nested level (`ww_impl!(plug: Plug)`) uses the prefixed name everywhere, like its handler:
`method_model = "plug_vbus_cycle=deferred, _=immediate"` and `ServerState::plug_vbus_cycle_send_return(..)`. On a
[[resource]] [[array]] level the handler gets the index chain, but the helper does not need it: `reply_to` identifies
the call. A deferred call that is never answered times out on the [[client]].

### Handler names

The generated code flattens all API levels into one, which avoids shared data structures and allocation on `no_std`.
Every handler is a [[method]] of the one [[server]] struct. The [[handlers]] of nested traits carry the trait item chain
as a prefix: `ww_impl!(plug: Plug)` with `fn vbus_cycle()` gives `plug_vbus_cycle`. Items in [[arrays]] get their
index chain after `cx`, see [Arrays](arrays.md).

## Client side

`client = "..."` in `ww_codegen!` generates a [[client]] struct with one function per [[method]]. It returns a
`PreparedCall`, which you run with `call().await`, `blocking_call()`, `call_forget()` (no reply) or
`call_promise(name)` for immediate mode UI code.

A promise is an [im_promise](https://github.com/romixlab/im_promise) `Promise`: the call runs on the connection's
runtime, the UI reads the promise each frame and never waits. The runtime is the tokio runtime the connection was made
on, waking nobody; an egui app sets one that asks for a frame when an answer arrives:

```rust
client.cmd.set_promise_runtime(Runtime::tokio(handle, Wake::egui(ctx), Settings::default()));
let mut promise = client.plain_return().call_promise("plain_return");
// each frame:
if let Some(value) = promise.ready() { ui.label(value.to_string()); }
```

A call is never sent twice unless it says it may be: `call_promise_as(Spec::command(name).idempotent())` tries again
after a timeout or a busy device. Reads and property writes are tried again by default. Dropping a promise cancels
it.

A method without `Result` gives `Result<T, wire_weaver_client::Error>`. A method returning `Result<T, E>` gives
`Result<T, CallError<E>>`, so one `?` is enough:

```rust
pub enum CallError<E> {
    /// The device answered with its error: the `Err(e)` of the method.
    Device(E),
    /// The device has no implementation: its handler returned `Unimplemented`, or the device's API doesn't have
    /// the method (known locally from introspection, no round trip).
    Unimplemented { resource: String },
    /// The call didn't go through: link, timeout, disconnect, another framework error.
    Client(wire_weaver_client::Error),
}
```

```rust
// trait: fn move_motor(x: f32) -> Result<(), MotorError>;
client.move_motor(1.0).call().await?; // with anyhow, or a thiserror enum with #[from] CallError<MotorError>

match client.move_motor(1.0).call().await {
    Ok(()) => {}
    Err(CallError::Device(MotorError::EndStop)) => { /* the device said no */ }
    Err(CallError::Unimplemented { .. }) => { /* this device can't move motors */ }
    Err(e) => return Err(e.into()), // CallError::Client: link, timeout, ...
}
```

`Display` and `source()` of `CallError` are the inner error's, and it is `std::error::Error` when `E` is. Methods
without `Result` tell an unimplemented method apart with `wire_weaver_client::Error::is_unimplemented()`. A [[property]]
with a user error type (`property!(rw mode: u8, ModeError)`) gives the same `CallError<ModeError>` from `write()`.
See [Errors](errors.md) for declaring errors, [[common errors]] and errors of newer firmware.

### Several calls in one request

A [[client]] can call several [[methods]] in one [[request]] and its reply, each answered on its own:
`(client.inc(), client.dec()).multi_call().await`. It can also call the same method across a whole [[array]] with
`call_array(..)`. [[Properties]] share this machinery for reads and writes. [Multi requests](multi_requests.md) shows
the full picture: the [[server]]'s `multi_req = true` option, `MultiIndex`, the generated, array and [[dynamic client]]
calls, the errors and the limits.

### Error lists

`#[errors(..)]` on a [[method]] names the variants of its error enum it returns (API-32), `CommonError(InUse, Refused)`
the [[common errors]] it returns (STD-16), `CommonError` all of them:

```rust
#[ww_trait]
trait Sensor {
    /// Reads one sample.
    #[errors(CommonError(Busy, InUse), Nack)]
    #[effect(read)]
    fn read() -> Result<u16, SensorError>;
}
```

The macro checks the list when it parses the trait: an unknown or repeated name is a compile error on that name. The
list goes into the API model, and from there into the generated [[client]]'s docs (`# Errors`, each entry with its
variant's doc line). `ww api tree`, Python's `help()` and `ww api check` show it too, and a changed list is a
compatible change.

The device and the wire don't see the list. A device may still return any variant, and the client logs a `tracing`
warning when one is outside the list. `tests_common` makes that a test failure
(`wire_weaver_client::set_strict_error_lists`). Without `#[errors]` a method may return every variant. [[Stream]]
functions and [[properties]] take the same list.

[Errors](errors.md#which-errors-a-method-returns) has more on error lists. The next page, [Arguments that evolve](arguments.md), shows how a later version adds arguments to a method.
