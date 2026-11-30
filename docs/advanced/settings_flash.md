---
level: advanced
---

# Flash for the store

A store needs a range of flash that nothing else uses, cut into whole pages. This page says how many pages to give
it and how long they last. It also shows what an erase does to the rest of the device while it runs. The numbers come from [What
the store writes](settings_records.md) and from the parts' datasheets.

## How many pages

A store needs at least 2 pages, and `Store::new` refuses fewer. The store always keeps the page after the current one
free of current records, so that it has a page to compact into. With one page there would be nowhere to keep the
current records while the page is erased.

The current records of all keys, plus the one being written, must fit into one page. Otherwise a write fails with
`StoreError::Full`, and what is stored stays readable. Keep them under half a page. A copy cut by a power loss
wastes its space until its page is erased, and must not fill the page.

More pages spread the erases. With `p` pages, `n` items per page and an endurance of `E` erase cycles per page, the
flash lasts about `p · n · E` writes. The STM32 parts below promise 10 000 cycles. Take the STM32G0 with 4 pages and
the user group of the example fully set, which fits 84 items per page. That is 4 · 84 · 10 000, about 3.4 million
writes. With
the [[debounce]] of [When settings are written](settings_writes.md), that is plenty.

On the STM32G0B1, 4 pages of 2 KiB at the end of the second bank are a good choice. 2 pages would work, but 4 halve
the wear and leave room for records to grow. The Nucleo firmware keeps them out of the code's reach in its linker
script, [`examples_mcu/nucleo_g0b1re/memory.x`]:

```text
--8<-- "examples_mcu/nucleo_g0b1re/memory.x:settings"
```

The firmware then gives the store the last 8 KiB of the second bank, as [Settings that survive a
reboot](../basic/settings.md#on-a-board) shows. Flashing a new firmware with probe-rs erases only the pages the image
covers, so the settings survive an update. A full chip erase doesn't keep them.

## What an erase stalls

Programming a [[flash word]] takes microseconds, an erase takes milliseconds to seconds. While either runs, the CPU
can't fetch code from the same flash bank. On a part with one bank, every interrupt, the USB stack and the executor
stop until the operation is done. Code and interrupt [[handlers]] placed in RAM keep running. The datasheets give these
times:

| Part | Erase unit | Erase, typical / max | Program | Banks |
|---|---|---|---|---|
| STM32G0B1 (DS13560) | 2 KiB page | 25 / 40 ms | 8 bytes: 56 / 90 µs | 2 on the 512 KiB parts: no stall from the other bank |
| STM32F405/407/411 (DS8626, DS10314), x32 | 16 / 64 / 128 KiB sectors | 250 / 500 ms, 550 / 1100 ms, 1 / 2 s | 4 bytes: 16 / 100 µs | 1 (F42x/F43x: 2) |
| STM32H743/753 (DS12110) | 128 KiB sector | x8: 2 / 4 s, x16: 1.8 / 3.6 s | 32 bytes: 100 / 200 µs (x64) | 2 |
| STM32H723/725/730/733/735 (DS13313) | 128 KiB sector, 8 of them | as H743 | as H743 | 1 |
| STM32H7A3/7B3 (DS13195) | 8 KiB sector | max 2.2 ms | 16 bytes: max 20 µs | 2 |
| W25Q128JV SPI NOR | 4 KiB sector | 45 / 400 ms | 256 bytes: 0.4 / 3 ms | separate chip: no stall |

On a single bank, a stall has three effects. USB keeps answering NAK in hardware, so the host sees a pause and not a
disconnect. Still, a [[request]] whose timeout is shorter than the erase fails. A watchdog must allow more than the longest
erase. Anything with a deadline, such as a control loop or a UART without DMA, misses it. A 25 ms page erase on the
STM32G0 is a hiccup; a 128 KiB sector at 1 to 4 s is not.

`Store::maintain()` moves the stall to a time the device picks. It erases the page the next [[compaction]] will move to,
if that page needs it. The write that starts a new page then doesn't erase. `Store::erase_pending()` says whether
such an erase is due. A device can call `maintain` right after a write, as the Nucleo firmware does. It can also call it when the host is
idle, or at boot, and answer requests with a busy error meanwhile.

## Parts with big sectors

On an STM32F4 or STM32H7 the store needs two whole sectors. On a single-bank part, each erase stops the CPU for one
to four seconds. The choices, best first:

1. **The other bank.** Some parts have two banks: STM32H743/753, H7A3/7B3, and F42x/F43x in dual-bank
   mode. Put the store in the bank the code doesn't run from, and no erase stalls anything. On the H743 that is two 128 KiB sectors of bank
   2, on the H7A3 two 8 KiB sectors.
2. **The small sectors at the start of an STM32F4.** Sectors 0 to 3 are 16 KiB each. Sector 0 holds the vector
   table, because the part boots from `0x0800_0000`. The store takes sectors 1 and 2, from `0x0800_4000` to
   `0x0800_C000`, and the code starts after them. With `cortex-m-rt`, the linker script sets `_stext` to
   `0x0800_C000`. The vector table stays where it is, and the rest of sector 0 stays empty or holds a bootloader.
   An erase still stalls the CPU for 250 to 500 ms, so use `maintain()`.
3. **External SPI or QSPI NOR flash.** Its 4 KiB sectors erase in about 45 ms without touching the CPU, since the
   flash is on a bus of its own. They last 100 000 cycles. Any driver that implements `embedded-storage-async`'s
   `NorFlash` works. This doesn't hold for a QSPI flash the code runs from (XIP), which stalls like internal flash.
4. **Two big sectors with `maintain()`.** A single-bank STM32H723 or H733 has eight sectors of 128 KiB. Nothing there
   avoids a stall of about 2 s per erase. With 64-byte items, one comes every 2000 writes or so, and `maintain()` puts
   it where it hurts least.

A store in a single sector is not offered (STD-33 in [`FEATURES.md`](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md)). It would have to erase the sector
that holds the only copy of every record and write them back from RAM. A power cut in that window, the whole erase
and the rewrite, loses every group, user settings and factory data alike. On a device with exactly one sector to
spare, external NOR flash is the better place.

## Where to go next

- [Power cuts](settings_power_cuts.md): what the store guarantees when the power fails during a write or an erase.
