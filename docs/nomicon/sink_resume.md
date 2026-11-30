---
level: nomicon
---

# Resuming a transfer

A [[credit sink]]'s session lives on the device until the host opens another session or the device reboots. A transfer
therefore goes on from where the device is, after the link or the host program went away. Nothing the device took is
sent again, and nothing is lost.

## After a reconnect

With the program still running, disconnect with `disconnect().keep_streams()`, and connect again with
`Commander::reconnect()`: the same [[transport]] and [[device selection]], and the same handles.

```rust
--8<-- "tests/credit_sink/src/lib.rs:reconnect"
```

`reconnect()` calls `Commander::resume_streams()`, which also resumes counted and [[reliable streams]] and [[observers]]. It
registers every [[sink]] on the new [[connection]] and opens a [[credit sink]]'s session again. The sink sends what the device
didn't acknowledge, from the device's position, and goes on.

While the link is down, `send()` and `flush()` wait for the resume and `try_send()` returns `false`.
`resume_streams()` counts each session that goes on.

## After a restart

The program saves the [[sink]]'s cursor with its own progress. `Sink::cursor()` is the session and the position up to which
the device accepted everything:

```rust
--8<-- "tests/credit_sink/src/lib.rs:cursor"
```

The new program continues with `<sink>_resume(cursor)`, or `Sink::resume(cursor)` on a sink it has, and the `_blocking`
variants. It returns the sink and the position where the device is. That position is at or after the saved one, since
the device may have accepted more before the old program went. User code continues its own data there, the byte at that offset on a
byte sink:

```rust
--8<-- "tests/credit_sink/src/lib.rs:resume"
```

## When the device lost the session

A device that rebooted while the host was away answers the open at 0. Then `resume()` fails with
`StreamError::SinkSessionLost`, and so does the [[sink]]'s next call after a reconnect. The error holds `device_at` and
`acked`, and `resume_streams()` doesn't count the sink. What the device had is gone, and user code decides: a DFU plan starts over with `open()`.

## What the device sees

A resume opens the same session, `StreamOpen` with the cursor, so a device's `sideband_<name>` doesn't see an `Open`.
For user code on the device the logical write goes on. A late duplicate of an open, on UDP, answers where the device is
and changes nothing.

The [[dynamic client]] and Python speak the same protocol for [[credit sinks]]. In Python it is `sink.cursor`,
`sink.resume(cursor)` and `ww.SessionLost`. [The wire side](sink_wire.md) explains how credit is exchanged and how
writes lost on UDP are found and sent again.
