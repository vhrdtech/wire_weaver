---
level: nomicon
---

# RAM that survives a soft reset

`PersistentRamRing` is a [RAM ring](stream_stores.md#the-ram-ring) whose bytes sit in RAM that the startup code leaves
alone, so they are still there after a soft reset. A fault or panic [[handler]] that resets the chip (`SCB::sys_reset`)
then does not take the last logs before the crash with it. The next boot takes the [[events]] up again, and the host gets
them when it connects.

A power cut loses them: RAM after a power-on holds garbage, which is never taken for events.

```toml
ww_stream = { version = "0.6", features = ["persistent-ram"] }
```

## Placing the area

The area is a `RamArea<N>`. Where it goes is the firmware's business and differs per chip. It must be RAM that the
startup code neither zeroes nor copies into, so not `.bss` or `.data`. A firmware's own RAM initialisation must skip it
too: a loop that zeroes a whole SRAM bank at boot takes the area with it.

With `cortex-m-rt`, a `.uninit.*` section is enough. Use the area for nothing else, and attach only one store to it.

```rust title="sketch: an area in .uninit RAM"
use core::mem::MaybeUninit;
use ww_stream::store::{FullPolicy, PersistentRamRing, RamArea};
use ww_stream::tx::Reliable;

// cortex-m-rt leaves `.uninit.*` alone at boot
#[unsafe(link_section = ".uninit.ww_logs")]
static mut LOG_AREA: MaybeUninit<RamArea<4096>> = MaybeUninit::uninit();

// once, at boot
let area = unsafe { RamArea::from_uninit(&mut *core::ptr::addr_of_mut!(LOG_AREA)) };
let store = PersistentRamRing::attach(area).with_policy(FullPolicy::DropOldest);
// `store.recovery().formatted`: nothing was kept (a power-on), a new ring was started
let mut logs = Reliable::new(store);
// the ring from before the reset: continue its session and positions
logs.continue_stored_session();
```

On a host the same code runs on an ordinary area, which the tests use:

```rust
--8<-- "examples/capture/tests/it/stores.rs:persistent_attach"
```

## What it keeps

A persistent ring keeps what a [log on a card](stream_log_store.md) keeps across a reboot: the session, the positions,
the released position and `dropped_units`. It also starts a new **clock epoch** per boot, `clock_epoch()`, which is 0
for a new ring. The first [[event]] pushed after the boot carries it in `HeadExt::clock_epoch`, unless the sender set it
already. `state().persistent` is true.

This run pushes four events, resets, and attaches the area's bytes to a new store, then attaches garbage:

```text
--8<-- "docs/generated/stores/soft_reset.txt"
```

## How it checks the RAM

The area holds two 64-byte header slots and the ring.

1. After every change, a push, a release or a reset, the ring's header is written to the slot that was not written last.
   It holds a magic number, the layout version, `N`, a [[sequence number]] and a CRC-32C.
2. At boot, the good slot with the higher sequence number wins.
3. A record goes into free room first. The old records that a push drops to make room are forgotten by a slot written
   before the new record goes over them. A reset at any byte therefore leaves the state before or after the change,
   never a mix.
4. Every record has its own CRC-32C, checked at boot too. If something wrote over the area before the reset, the ring is
   cut before the first bad record (`recovery().truncated_bytes`), and the [[stream]] continues after it.

The host tests, `crates/protocol/ww_stream/src/tests/persistent_ram.rs`, carry the area's image over a simulated reset with
`RamArea::image()` and `load_image()`. They fault a push, a release and a reset after every byte written, and attach to
random garbage, flipped header bits and records written over.

## Sizing

Each [[event]] takes its item, its encoded [[head|stream head]] and 25 bytes (`PERSISTENT_RECORD_OVERHEAD`). The area is `N` bytes and 128
more for the slots (`RamArea::<N>::SIZE`). Every change also writes a 64-byte slot, and a push computes two CRCs, one
over the slot and one over the record.
