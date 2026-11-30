---
level: nomicon
---

# A credit sink on the device

Generated [[server]] code does the bookkeeping. User code says how many bytes it can buffer, and when it frees some.

## The handlers

A [[credit sink]] has one more [[handler]] than a plain one, `credit_<name>()`. It returns the sink's state, a
[`SinkCredit`], so the firmware crate depends on `ww_stream`. The state is usually a field of the [[server]]. An array of
[[sinks]] gets the index chain and needs one state per index.

```rust title="sketch: a server with a plan sink"
const BUF: usize = 4096;
/// Some(1024), from the API's MaxLen bound
const LARGEST: Option<u32> = server_impl::stream_data_ser().plan_max_item_bytes();
/// a buffer smaller than the largest item would not compile
const PLAN_CREDIT: SinkCredit = SinkCredit::sized_for(BUF as u32, LARGEST);

struct Server {
    plan_credit: SinkCredit, // PLAN_CREDIT, re-granted every BUF / 2 bytes freed
    plan_buf: heapless::Vec<u8, BUF>,
}

impl Server {
    fn credit_plan(&mut self) -> &mut SinkCredit {
        &mut self.plan_credit
    }

    fn write_plan(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>, data: &TailBytes<'_>) {
        // only called for writes in order, never more bytes than the credit granted
        self.plan_buf.extend_from_slice(data.0).unwrap();
        // the next item might not fit: write out now, the host can't send more before that
        if self.plan_buf.len() > BUF - LARGEST.unwrap() as usize {
            flash_write(&self.plan_buf); // stalls for a while
            self.plan_credit.free(self.plan_buf.len() as u32);
            self.plan_buf.clear();
        }
    }

    fn sideband_plan(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        _sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        None
    }
}
```

A handler of a typed sink gets the value, not its bytes. `SinkCredit::last_item_len()` is the size of the item it was
called with, to `free()` once that value is consumed, and `last_item_units()` its units as the host named them.

## What generated code does

- **On `StreamOpen`** it calls `SinkCredit::open(cursor)`. The device keeps the host's session if it is the one the
  device is in, else a new one starts at 0. For a new session, but not for a resume, it first calls `sideband_<name>`
  with `Open`. User code sees there where one logical write starts, and may change the capacity. It then answers with
  `StreamOpened`, where the device is and its buffer, and sends an `Ack` with the grant.
- **On a `StreamOpen` without the host's session** it refuses the open.
- **On a write**, `SinkWrite` or `SinkWriteUnits`, it checks the position and calls `write_<name>` for writes in order
  only. After it returns, it sends an `Ack` with new credit if `free()` moved the limit far enough. A write after a lost
  one asks for a `Resend`, once per gap. A write while the device has no session, after a reboot or a close, answers
  `Close` once, and the host opens its session again.
- **`Query`** gets its answer from generated code; `sideband_<name>` doesn't see it.
- **`Close`** ends the session with `SinkCredit::close()`, then goes to `sideband_<name>` like any other [[sideband]], which
  may free what is left.
- **A read on the [[sink]]**, `<name>_status()` on the host, returns its `StreamStatus`: open or not, the session, the
  position, bytes buffered and the capacity.

## Freeing outside a handler

The code that frees data outside a [[handler]], after a flash write in the event loop for example, announces it:

```rust title="sketch: an Ack after freeing in the event loop"
if let Some(sb) = state.plan_credit.take_ack() {
    stream_data_ser().plan_sideband_send_blocking(sb, out)?; // plan_sideband_send in an async server
}
```

If that is skipped, the host's next `Query` picks it up after its query interval.

`SinkCredit::overruns()` counts bytes the host sent beyond its credit. It should stay 0; such writes still reach the
handler.
