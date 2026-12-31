---
level: nomicon
---

# A log on an SD card or flash

`LogStore` is a log on a block device. It keeps a [[stream]]'s data across reboots and power cuts. A field logger, for
example, keeps sampling to its SD card while no host is there and reboots now and then. The host still gets everything
when it connects.

```toml
ww_stream = { version = "0.6", features = ["sdmmc"] }      # or "nor-flash"
```

The log takes a range of the card's blocks, split into **segments** of equal size, and leaves the rest for a FAT
partition. On a host, with the `std` feature,
the same code runs on `SimSd`, a card in RAM:

```rust
--8<-- "examples/capture/tests/it/stores.rs:log_mount"
```

On NOR flash, wrap an `embedded-storage-async` `NorFlash` (a QSPI chip, or a partition of the microcontroller's own
flash) in `NorMedium(flash)`. Segments are then a multiple of the flash's erase size. Any other storage can implement
`LogMedium`: its write and erase unit sizes, whether it needs erasing before a write, and read, write and erase.

## What it keeps

- **Positions and session.** After a reboot `state()` gives back the session and `next`, the position the [[stream]]
  continues from. The host sees one session across the reboot, not a new stream.
- **The released position.** What the host acknowledged is freed. The position is saved now and then. After a reboot,
  a few acknowledged [[events]] may therefore be sent again, and the host drops them as duplicates. Events that were not acknowledged are
  never lost.
- **Clock epochs.** The device's clock restarts with a reboot, so each mount starts a new clock epoch, `clock_epoch()`.
  The first event pushed after a mount carries it in `HeadExt::clock_epoch`, unless the sender set it already. The host
  maps each epoch to real time, or shows "before reboot N".

## Power cuts

A push writes its record before it returns. If the power fails during a push, at most that record is lost. On the next
mount the store finds the end of the log, and counts a record it finds cut short in `recovery().torn_records`. Positions
continue after the last whole record. The cut record was never sent, so the host never saw it.

The test below mounts a log, pushes five [[events]], and fails the power in the next push. The mount after it finds five
events, a new clock epoch, and nothing of the sixth:

```text
--8<-- "docs/generated/stores/power_cut.txt"
```

This holds for a power cut at any write or erase. The tests in `crates/protocol/ww_stream/src/tests/log_store.rs` check each one on a
simulated SD card and on NOR flash. On an SD card it relies on a 512-byte block write either happening or not, as SD
cards do. On NOR flash nothing is assumed about a write that was cut.

## Sizing

The log is a ring of segments of `segment_size` bytes, after two small superblock slots at the start.

- A segment is the unit of room. It is freed once every [[event]] in it is acknowledged or dropped. The rest of a segment
  stays empty when the next event does not fit. It also stays empty on every reboot, since a new segment starts the new
  epoch. Make
  segments several times the biggest event.
- Use many segments. A mount reads the superblock, at most a few segment headers and the last segment. A read finds
  its segment by a binary search over the headers. A big card mounts as fast as a small one: 64 KiB segments on a 32 GB
  card give half a million.
- `BUF` is the size of the two buffers the store keeps, a multiple of the medium's write size: 512 for an SD card.

Each event takes its item, its encoded [[head|stream head]] (see `StreamHead`) and a 12-byte record header. The total is rounded up
to 4 bytes on an SD card, or to the write size on NOR flash.

`LogStore::mount` returns `LogError::Geometry` when the medium holds a log with another segment size or medium size.
`LogStore::format` starts a new, empty log on it.

## Testing with a simulated medium

With the `std` feature, `SimSd` and `SimNor` are an SD card and a NOR flash in RAM. `cut_power_at(n)` makes the `n`-th
write or erase the one the power fails in: it is torn, and every later call fails. `image()` and `from_image()` carry the
content over a reboot, so a device's own power-cut tests run on the host.
