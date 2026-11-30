---
level: nomicon
---

# Counting what a stream did

Every sending [[stream]] keeps a `TxStats`, read with `stats()`. It counts what the host cannot see from its side:

- the units sent, and the units sent again;
- the units lost, by cause: the producer, a full store, no host;
- the bytes acknowledged, the resend [[requests]], and the overruns.

The host's receiver, `ww_stream::rx::Receiver`, keeps `RxStats` with the same causes. It counts the units received and
the units lost on the device, on the link and in the store. It also counts duplicates, late [[events]] and events out of
order.

Put side by side, the two sets show where data went. The units the device counted as lost and the units the host saw as
a gap should add up.

## Counters for a live view

With the `cnt` feature a [[stream]] also counts into typed [`cnt`](https://crates.io/crates/cnt) instance counters, one set
per stream, named by the firmware. `cnt tui` then shows, per stream, where its data went.

```rust title="sketch: counters of one stream"
use ww_stream::counters::StreamCnt;

static ADC_SAMPLES_CNT: cnt::Counters<StreamCnt> = cnt::counters!(StreamCnt, adc_samples);
let samples = Reliable::new(RamRing::<{ 256 * 1024 }>::new()).counters(&ADC_SAMPLES_CNT);
```
