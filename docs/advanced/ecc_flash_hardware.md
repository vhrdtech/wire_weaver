---
level: advanced
---

# ECC flash on real hardware

[ECC-safe flash](ecc_flash.md) rests on two statements about real chips. A store on `EccSafeFlash` survives resets in
the middle of its writes. A [[torn word]] reads as zeros in one mode and as an error in the other. A simulated flash
checks the logic; only a chip checks the statements. This page lists what the hardware checks show, and how to run
them.

## What the hardware checks show

- **A store survives resets on an STM32G0B1.** `examples_mcu/ecc_flash_g0b1` runs a `sequential-storage` map
  on `EccSafeFlash` in the second bank. A SysTick interrupt resets the chip at a random time while it stores. Over 3000 boots,
  every value committed before a reset loaded, and nothing was corrupted.
- **A reset doesn't tear a word on the STM32G0.** `src/bin/reset_cut.rs` in the same crate resets the chip in the
  middle of programs and erases. A system reset waits for the flash. Erases cut 1 to 20 ms into their 22 ms still left
  the page fully erased, and programs stopped only between double words. A reset therefore never produces an ECC error
  on the STM32G0; only a real power cut does. The zeros path on a real power cut is still to be run
  (TEST-21 in [`FEATURES.md`](https://github.com/vhrdtech/wire_weaver/blob/master/FEATURES.md)).
- **The settings store on an STM32G0B1.** The Nucleo G0B1RE settings firmware loads and writes its `ww_settings`
  store through `EccSafeFlash`, as [Settings that survive a reboot](../basic/settings.md#on-a-board) runs it. That
  checks the read path of a working chip, not a [[torn word]].
- **Both read modes on a simulated flash.** `just test-ecc-flash` checks reads at any offset and length.
  It reads a torn word as zeros or as `Error::Ecc` with its offset. It also checks an erase that heals the word, words of 8, 16 and 32
  bytes, and both blocking and async drivers.
- **Real ECC errors on an STM32H7.** `examples_mcu/ecc_flash_h7` makes them on purpose, as described below. It is
  built in every check of the repository, and has not been run on a board yet.

## Running the STM32G0 checks

The checks run on any STM32G0B1 board; they use no pins. With probe-rs and the board's probe (the variable picks one
probe when several are connected):

```sh
cd examples_mcu/ecc_flash_g0b1
PROBE_RS_PROBE=1366:0105 cargo run --release                 # the store check, ends with "TEST-21 PASSED"
PROBE_RS_PROBE=1366:0105 cargo run --release --bin reset_cut  # what a reset leaves of a program or an erase
```

Both erase and write flash at `0x0807_0000..0x0807_2000` and `0x0807_4000..0x0807_4800`, and replace the firmware.

## Making ECC errors on an STM32H7

Programming flash only clears bits. A 32-byte word programmed twice therefore holds the AND of both data, and the AND
of both sets of check bits, which mostly don't match. `examples_mcu/ecc_flash_h7` uses this on an STM32H725IG: it
programs the even words of the last sector once and the odd words twice. It then checks three things:

1. In zeros mode, the words that failed read as zeros, and `ecc_errors()` counts them.
2. In strict mode, reads fail with `Error::Ecc` at the same words.
3. After an erase, every word reads again.

It also reports the words the flash corrected, and whether a second program of all zeros reads clean. Run it with
`just hw-ecc-flash-h7`; it ends with `ECC-STRICT H7 PASSED`. It erases `0x080E_0000..0x0810_0000` and replaces the
firmware.

## Where to go next

This page ends the settings chapter. [The same API in process](in_process.md) starts the next one. It serves an
[[API trait]] from another part of the same program, with no device and no link.
