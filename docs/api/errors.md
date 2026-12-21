---
level: advanced
---

# Errors in depth

[Errors](../basic/errors.md) declares an API's own error enum, returns it and a [[common error]] from a [[handler]], and
handles both on the host. [Common errors](../std_library/ww_error.md) lists the errors every device shares. This page
covers the rest:

- the list of errors each item returns;
- a device's own [[detail]] type of the common errors;
- error crates and retries on the host;
- `Unsupported` against `Unimplemented`;
- where on the device a framework error came from;
- errors from devices of other versions, and items a device leaves out.

## Declaring errors in an API

A [[method]] that can fail returns `Result<T, E>`, where `E` is the error enum of its crate. The bench supply's `set_output` returns an `OutputError`:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:error"
```

The `display` directive writes the messages from each variant's doc line, and `{would_draw}` inserts the field. A trait lists the variants a method can return with `#[errors(NoVoltageSet, OverCurrent)]` above it, see [Which errors a method returns](#which-errors-a-method-returns).

Use **one error enum per crate**, or one per group of traits when a crate's traits fail for unrelated reasons. The
wire, the device's [[handlers]] and the [[client]] all use the same type. Device code can then share helpers and `?`
them anywhere, and a driver crate converts it into its own error with a single `#[from]`. `api_error!` lets a handler
`?` the enum into `wire_weaver::Error<'_, E>`, the type every handler of a `Result` method returns (see
[Common errors](#common-errors)). A method that can only fail with [[common errors]] needs no `Result` at all.

### Which errors a method returns

`#[errors(..)]` lists the errors a [[method]] can actually return: the variants of its error enum, and the
[[common errors]] as one `CommonError(InUse, Refused)` entry. `CommonError` alone means any common error. The macro
checks the list when it parses the trait, so an unknown or repeated name is a compile error on that name.

The list doesn't change the type or the wire; it goes into the API model, and from there:

- into the docs, as an `# Errors` section with each variant's doc line, both in the generated [[client]] and on the
  trait's rustdoc;
- into [[introspection]], so `ww api tree` and Python's `help()` show it;
- into the [[evolution checker]], which reports a changed list as a compatible change;
- into a check on the client. A device may return a variant outside the method's list. The generated and the
  [[dynamic client]] then log a `tracing` warning, so a device that breaks its contract shows up early.
  `wire_weaver_client::set_strict_error_lists(true)` makes it a panic instead, and the test harness
  (`tests_common`) turns that on.

A method without `#[errors]` may return any variant of its error enum and any common error. A list without a
`CommonError` entry says nothing about common errors.

[[Stream]] functions and [[properties]] take the same list, with the same outputs. They take it also when they have no
error type of their own, and then the list names only common errors.

- On a [[stream function]] (`#[stream(..)] fn`, API-31), the list covers the `Err` of its `Result` and the common errors
  the open answers with. The client checks the open's result.
- Above a `property!` with an error type (`property!(rw mode: Mode, ModeError)`), the list covers that type. A
  property has one error type for reading and writing, so one list covers both. The generated client checks writes,
  since its reads return the error as raw bytes. The dynamic client checks reads and writes.

```rust
#[ww_trait]
pub trait I2cMonitor {
    #[errors(CommonError(InUse, Unsupported))]
    #[stream(I2cRecord<'i>, counted)]
    fn records(io_level: Option<Volt>) -> Result<(), I2cError>;

    #[errors(CommonError(Unsupported, Busy))]
    #[effect(edit)]
    property!(rw speed_hz: u32, I2cError);
}
```

[`ww_error`](../std_library/errors_lists.md#which-errors-a-method-returns) walks through the `CommonError(..)` entry
and real examples from `ww_stdlib`.

### Messages from doc comments

The `display` directive writes `Display` and `std::error::Error` (`core::error::Error` on `no_std`) from each
variant's first doc line, as [Errors](../basic/errors.md#declaring-the-apis-own-errors) shows. Use
`#[display("...")]` on a variant when its message should differ from its doc.

## Common errors

The [[common errors]] are `ww_error::CommonError`, also in `ww_api::prelude`. [Common errors](../std_library/ww_error.md)
lists them. [Common errors in an API](../std_library/ww_error_in_an_api.md) returns them from [[handlers]] and reads
them on the host. Every item can return them, whether or not it has an error type of its own.

On the wire a common error is an error [[event]] of the protocol (`ww_client_server::ErrorKind::Common`, STD-16) at the
item's handler site. It is the same for a [[method]], a [[property]] and a [[stream]] function, and for the [[hub]]
refusing a claimed [[resource]]. `wire_weaver::Error<E>` is protocol-neutral: another [[dispatcher]] sends `Common` as
its own protocol's common error. Python's `RemoteError.common` holds the variant and its fields (`.value` is `None`
then), and `ww` prints its text.

Keep a crate-specific variant when a caller should act on exactly that case: `Nack` for I2C, an `UnsupportedSpeed`
that carries the supported range.

## Typed details

A common error names what it refused with a [[detail]]: a text of at most 64 bytes (`Detail::text("the LEDs")`), or a
value of a type of the device's own. A text costs its bytes on the wire and cannot be matched on the host. A typed
detail is an enum or a struct that the host decodes, matches and prints from its doc lines, and it is shorter on the
wire. The refusal measured below is 15 bytes with the text and 8 with a typed `Holder`.

The root of the API names the type once. Every common error of every [[handler]] of the device then carries it, the
traits of the standard library included, whose own signatures do not change:

```rust
--8<-- "tests/common_detail_api/src/lib.rs:root"
```

The type is an ordinary derived type. It has to be `Unsized`, the default kind, so that a later firmware can add a
variant that an older host skips as unknown, and it has to implement `Debug`. A sized type does not build. Its `display`
directive gives the text a host prints:

```rust
--8<-- "tests/common_detail_api/src/lib.rs:holder"
```

`ww api scaffold` writes the handlers with the root's detail type, `CommonError<'_, Holder>` and
`wire_weaver::Error<'_, LedError, Holder>`. A handler refuses with `Detail::Typed(..)`, and `?` and `.into()` work as
with a text:

```rust
--8<-- "tests/common_detail/src/lib.rs:handlers"
```

On the host the generated [[client]] decodes the detail with `typed::<Holder>()`, and its `Display` prints the variant's
doc line. A client without the type, a [[hub]] or a forwarder, keeps the detail as bytes and passes it on unchanged;
it prints `typed detail [10, 03]` for them.

```rust
--8<-- "tests/common_detail/src/lib.rs:client"
```

```console
--8<-- "docs/generated/common_detail/refusal.txt"
```

The [[evolution checker]] compares the root's detail type with the snapshot like any type of the API: a variant added at
the end is compatible, a changed one breaks.

### What it costs a firmware

The dispatcher writes a typed detail through one copy of `common_error` for every item of the device. The numbers below
come from two servers of `tests/flash_budget_api`, `RefuseText` and `RefuseTyped`, whose one call is refused with
`InUse`. Flash and the stack frames are of a Cortex-M0+ build, the instructions and the stack used of the same code on a
Cortex-M3 under QEMU, which has no M0+ board. The two profiles are the firmware's, `fw-z` (`opt-level = "z"`) and
`fw-3`. Both servers include the whole dispatcher, serdes and the harness, so the first row is the image of a small
firmware, not of the refusal alone.

--8<-- "docs/generated/measured/detail_commit.txt"

```console
--8<-- "docs/generated/measured/detail.txt:2:18"

--8<-- "docs/generated/measured/detail.txt:39:55"
```

??? note "With `use_async = true`"

    ```console
    --8<-- "docs/generated/measured/detail.txt:20:37"

    --8<-- "docs/generated/measured/detail.txt:57:74"
    ```

The typed refusal needs the same stack and 40 to 130 more instructions, and the dispatcher's own code does not grow. Its
image is larger by 96 to 144 bytes: the `WriteDetail` writer of the detail type, 58 bytes at `fw-z`, and the
dispatcher's `common_error` for a second detail type, 32 bytes. On the wire the typed reply is 8 bytes against 15 for
the text. A device that wants the smallest image and needs no typed detail leaves `detail = ..` out.

```console
just detail-budget
```

## On the client: error crates and retries

For a [[method]] returning `Result<T, E>`, `call()`, `blocking_call()` and promises return `Result<T, CallError<E>>`,
whose four variants [Errors](../basic/errors.md#handling-errors-on-the-host) shows.

`CallError<E>` implements `std::error::Error` when `E` does, and its `Display` is the inner error's, so it fits
`anyhow` and `thiserror` as is:

```rust
// a script
async fn script(dev: &Board) -> anyhow::Result<()> {
    dev.i2c().i2c_write(0x50, data).call().await?;
    Ok(())
}

// a driver crate with its own error
#[derive(Debug, thiserror::Error)]
enum SensorError {
    #[error(transparent)]
    I2c(#[from] CallError<I2cError>),
    #[error("unexpected chip id {0:#x}")]
    ChipId(u8),
}

// handling one case: retry while an EEPROM is busy with a page write
loop {
    match dev.i2c().i2c_write(0x50, data.clone()).call().await {
        Err(CallError::Device(I2cError::Nack)) => continue,
        other => break other?,
    }
}
```

Methods without a `Result` return `Result<T, wire_weaver_client::Error>`. Its `is_unimplemented()` answers the same
"can the device do this at all" question, and `common()` gives the [[common error]] the device refused with. Python
flattens all of this: a call returns `T` or raises.

## Unsupported is not Unimplemented

Two answers look alike and mean different things:

- `CommonError::Unsupported` comes from code that ran on the device: it knows the call, and this case isn't possible.
- `Unimplemented` means there is no code for the item at all. Either the [[handler]] returned
  `RpcResult::Unimplemented` (`GetResult` / `SetResult` for [[properties]]), or the device left the optional item
  out.

`RpcResult`, `GetResult` and `SetResult` let a handler leave an implementation out without `todo!()`, or answer
later (`Deferred`), and the framework reports it properly. `ww api scaffold` generates every handler answering
`Unimplemented`, so a new device builds and answers sensibly before you write anything. On the [[client]] this is
`CallError::Unimplemented`, never confused with an error of the device.

## Where on the device an error came from

Errors of the framework itself come back as `ww_client_server::Error`. Examples are a path that doesn't exist,
arguments that don't decode and an answer that doesn't fit. The error holds an `ErrorKind` and an `err_seq`, the number
of the site in the generated [[server]] that raised it (SRV-22). The host also knows the firmware build (its
[[build id]] or git SHA) and the [[request]]'s path. Together they pinpoint one place, and the host prints them as one
line:

```text
Remote device returned Unimplemented at item site 2 (handler): the device does not implement it
Remote device returned BadPath at level site 40 (no such item): the device has no such item: its API differs from the one the request was made for
```

The numbers are the same in every server, defined in `ww_client_server::err_seq`:

| `err_seq` | Range | Sites |
|---|---|---|
| 0..31 | item | the steps of a method, property, stream or sink, in step order and the same for every item: 0 request kind not taken, 1 decode, 2 handler (`Unimplemented`), 3 encode, 4 user error encode, 5 stream store, 6 stream resume, 7 data too long, 8 credit position (firmware before API-34, not reused), 9 deferred method in a multi request |
| 32..35 | deferred return | `<method>_ser_return_event` of a deferred method |
| 40..46 | level | a trait level's dispatch: 40 no such item, 41 item left out, 42 index not valid, 43 index expected, 44 a level doesn't take this request, 45 valid indices too big, 46 answer header too big |
| 48..63 | request | before or around the path: 48 global trait not found, 49 path too deep, 50..53 multi requests, 54..58 observe requests, 59 introspection, 60 answer over the link's message limit, 61 a request kind this firmware doesn't serve (`RequestKind::Unknown`: newer, or left out with the `multi` / `streams` features), 62 a request the shared entry doesn't take ([shared handlers](shared_handlers.md)), 63 a request a [service on the PC](../advanced/service_requests.md#limits) refused for its load (`Overloaded`), 64 a request a host server dropped at its [deadline](../advanced/service_requests.md#deadline-and-cancel) (`DeadlineExceeded`), 65 one it dropped for the client's cancel (`Cancelled`), 66 one its policy refused (`Denied`) |
| `u32::MAX` | generic | `ww_device` couldn't get any answer out of the server |

The item kind, the request kind and the error kind tell apart what shares a number. Number 1 stands for both a decode failure of a
[[method]]'s arguments and one of a [[property]]'s value. The first comes with `ArgsDesFailed` on a call,
the other with `PropertyDesFailed` on a write. Since the same step of every item has the same number, the firmware's
error arms are shared code.

On the Portwright firmware, that saves 1.5 KiB of flash at `opt-level = "z"` against one
number per site. At optimization level 3 it saves 1.7 KiB. `Error::site()` sorts a number into its range.

## Devices and hosts of different versions

An error enum grows: a later firmware may return a variant an older host has never heard of. Every `Unsized` enum,
the default kind, therefore gets one more variant from the derive, `Unknown(u32)`. It catches any [[discriminant]]
the reader doesn't know, instead of failing to decode the whole reply:

```rust
match e {
    CallError::Device(I2cError::Nack) => { /* ... */ }
    CallError::Device(I2cError::Unknown(n)) => warn!("device error {n} from a newer firmware"),
    // ...
}
```

The variant takes no number on the wire and isn't part of the API model, so adding it changes neither the bytes nor
the [[snapshots]]. The dynamic decoder and Python show such a value as `<unknown N>`.

| Enum | Gets `Unknown(u32)` |
|---|---|
| `Unsized` with a free discriminant in its `ww_repr` | yes, automatically |
| `final_structure`, `self_describing`, `sized` | only when written by hand |
| every discriminant of the `ww_repr` already taken | no |
| marked `no_future_version` | no, for sets that are complete by nature |

When a variant of the enum is already called `Unknown`, name the catch-all with `future_version = Other`.

## Optional items

Not every device can do everything a trait describes. An API author marks such items `#[optional]`. A device that
lacks them leaves them out when it generates its code, and pays for neither a dispatch entry nor a [[handler]]:

```rust
#[ww_trait]
pub trait I2c {
    /// Clocks SCL until SDA is released, then a stop.
    #[optional]
    #[effect(outbound)]
    fn i2c_wiggle_clock(count: u8) -> Result<I2cLinesState, I2cError>;
}

// a device without it
ww_codegen!(board_api::Board for Server, server = true, omit = ["i2c.i2c_wiggle_clock"]);
```

Called anyway, an omitted item answers `Unimplemented`, and a client with the device's [[introspection]] data fails the
call locally, without a round trip. [Optional items](optional_items.md) has the details: groups, `omit_if`, what
[[clients]] see, measured code size, and when to make a trait of its own instead.

## Where to go next

[Error lists in the standard library](../std_library/errors_lists.md), the next page, shows real `#[errors]` lists.
