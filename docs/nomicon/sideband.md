---
level: nomicon
---

# Sideband

Next to its data, every [[stream]] and [[sink]] has a [[sideband]] channel in both directions. Its `StreamSideband` values travel
in order with the data. Generated code uses it for the protocol, and user code may use the rest.

## What it carries

| Sideband                              | Used for |
|---------------------------------------|----------|
| `Close`                               | the host closes a stream or sink (`close_<name>` on a stream, `sideband_<name>` on a sink); the device ends a stream |
| `Open`                                | the host opens a plain sink; a credit sink's handler gets it when a `StreamOpen` starts a new session |
| `FrameSync`, `SizeHint(n)`, `User(n)` | free for the API's own meaning: frame boundaries in a byte stream, the size of what follows, application events |
| `Ack`, `Resend`, `Query`              | counted and reliable streams and credit sinks, handled by generated code |

## From the host

Plain [[streams]] and [[sinks]] pass a [[sideband]] to the device's `sideband_<name>(cx, sideband)`. Returning `Some(sideband)`
sends it back as a sideband [[event]] on the same stream, and `None` only acknowledges the [[request]]. Either way the host's
request gets its answer. Counted and [[reliable streams]] take only `Close` and the protocol messages, and refuse any other
sideband.

```rust title="sketch: a user sideband, echoed"
// host
stream.sideband(StreamSideband::User(UNib32(5))).await?;
match stream.recv_any().await? {
    TypedStreamEvent::Sideband(StreamSideband::User(n)) => { /* .. */ }
    _ => {}
}
// device
fn sideband_uart_rx(
    &mut self,
    _cx: &mut Context<'_, impl BlockingEventOut>,
    sideband: StreamSideband,
) -> Option<StreamSideband> {
    Some(sideband) // echo
}
```

## From the device

The device sends [[sideband]] [[events]] on its own with `stream_data_ser().<name>_sideband_send(sideband, out)`, with
`_sideband_send_blocking` and `<name>_sideband(sideband, scratch)` as the other forms, for [[streams]] and [[sinks]] alike. A
`Close` sent this way ends a stream on the host: `recv_all_bytes()` returns, and a `PositionedStream` sees `Closed`.

```rust title="sketch: tell the host a sink's buffer is full"
server_impl::stream_data_ser().uart_tx_sideband_send(StreamSideband::User(UNib32(1)), cx).await?;
```

On the host, a `Stream` returns sideband events from `recv_any()`, and a `Sink` from `recv_sideband()`, with
`_blocking` and `try_recv_sideband()`. Generated code uses up the credit events of a [[credit sink]] itself.
