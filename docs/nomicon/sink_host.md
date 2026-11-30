---
level: nomicon
---

# A credit sink on the host

`Sink<T>` of a [[credit sink]] works like any other: `send()` opens a session if needed and waits for credit.

## Sending

```rust
--8<-- "tests/credit_sink/src/lib.rs:flush"
```

| Call                                          | What it does |
|-----------------------------------------------|--------------|
| `open()`                                      | starts a new session and returns once the device answered |
| `open_session(session)`                       | the same, with the session named by user code |
| `send_units(value, units)`, `try_send_units`  | sends a value that takes `units` positions; `_blocking` variants exist |
| `send_bytes()`                                | on a byte sink, counts its bytes as the units |
| `flush()`, `flush_blocking()`, `try_flush()`  | waits until the device accepted everything sent so far, resending what was lost |
| `close()`                                     | flushes first, then sends `Close` |
| `credit_progress()`                           | `(accepted, sent)` units of the session, `u64`, for a progress bar |

## Tuning

`set_credit_config(CreditConfig { query_interval, stall_timeout })` tunes the [[sink]] to the link:

- `query_interval`, 1 s by default, longer than the link's round trip.
- `stall_timeout`, 30 s by default, longer than the device's worst stall: a flash sector erase takes 1 to 2 s. With no
  progress for that long, `send()` fails with a timeout.

## A device that lost the session

A device that answers an open behind what it had acknowledged, after a reboot, has lost the session. The call fails
with `StreamError::SinkSessionLost { device_at, acked }`: what was sent from `device_at` on is gone. User code decides
what to do, a DFU plan starts over, and the next value opens a new session.

A link that went down without `keep_streams` fails the call with `UnexpectedEvent(Disconnected)` and ends the session
on the host. To go on after a reconnect or a restart, see [Resuming a transfer](sink_resume.md).
