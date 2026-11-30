---
level: advanced
---

# ECC-safe flash

A store in a microcontroller's own flash is written for power cuts. A record cut in the middle fails its CRC and is
skipped, and a half-erased page is erased again. On STM32 parts whose flash has ECC, a power cut has one more
outcome. It stops a device from booting unless the flash driver handles it.

This page explains that outcome and the
driver that handles it, `ww_ecc_flash`. The settings firmware of the Nucleo G0B1RE,
[`examples_mcu/nucleo_g0b1re/src/bin/settings.rs`], uses it.

## A word that can't be read

Flash with ECC stores a few check bits next to every [[flash word]]. When it reads the word, it corrects a single
wrong bit. The word is 8 bytes on the STM32G0, G4 and L4. It is 32 bytes on the STM32H74x, H75x, H72x and H73x, and
16 bytes on the H7A3 and H7B0.

A power cut can strike while a word is programmed or while its page is erased. It can then leave a word whose data
and check bits differ in more than one bit. That is an [[uncorrectable ECC error]], and a read of such a word
doesn't return data:

| Family | What a read of the word does | What follows with a plain driver |
|---|---|---|
| STM32G0 | an NMI, with `FLASH_ECCR.ECCD` set (`FLASH_ECCR2` for bank 2) | the default NMI handler hangs; a watchdog reset reads the same word again |
| STM32H7 | a bus error, with `FLASH_SR.DBECCERR` set | a HardFault, and the same loop |

embassy-stm32's flash read copies memory and knows nothing of this. One cut write, and the device never gets past
loading its settings, even though the store itself would skip the damaged item.

## Zeros instead of a fault

`EccSafeFlash` wraps a flash driver that implements `embedded-storage`'s `NorFlash`, such as embassy-stm32's blocking
`Flash` or one of its regions. It reads the flash itself, one ECC word at a time, and a word that fails its ECC check
reads as zeros. Writes and erases go to the wrapped driver unchanged.

Zeros are safe for a store, because a store already meets zeros after other cut writes:

- an item header of zeros fails its CRC, and the store skips it a word at a time;
- item data of zeros fails the item's CRC, and the store skips the item;
- a page marker of zeros counts as written, which is a legal outcome of a cut marker write.

`EccSafeFlash` implements both the blocking `NorFlash` and the async one of `embedded-storage-async`, so it serves
a [`ww_settings::Store`] of `ww_settings` as well as `sequential-storage`. It never implements `MultiwriteNorFlash`, because ECC
flash doesn't allow a word to be programmed twice. `ww_ecc_flash::ecc_errors()` counts the words that failed their
ECC check since boot, a number worth reporting in a device's diagnostics.

## On the STM32G0

The Nucleo firmware wraps the second bank of the flash, then opens the store on it:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/settings.rs:store"
```

`EccSafeFlash::new` takes the address at which the wrapped driver's offset 0 sits in memory, here the start of bank
2. It reads the flash at these addresses directly, not through the driver. That is why it is `unsafe`: with a wrong
address, it reads other memory than the driver writes.

On the STM32G0 the failed read raises an NMI, and the crate's feature `stm32g0` needs the application's NMI [[handler]] to
give `ww_ecc_flash` the first look:

```rust
--8<-- "examples_mcu/nucleo_g0b1re/src/bin/settings.rs:nmi"
```

`on_nmi()` takes only an ECC error at the address `EccSafeFlash` reads at that moment. An ECC error anywhere else, in
code, in [[constants]] or in another driver's read, stays the application's fault. The feature `nmi-handler` defines
this handler for a firmware that has no NMI handler of its own, and panics on any other NMI.

## On the STM32H7

The feature `stm32h7` needs no [[handler]]. `EccSafeFlash` reads each word with all exceptions masked and the bus error
ignored (`FAULTMASK` and `SCB.CCR.BFHFNMIGN`), then checks and clears `DBECCERR` of the word's bank. With the data
cache on, it invalidates the word's cache lines before the read. Keep the store's range out of the data cache anyway,
with the MPU. The core may report a bus error during a cache line fill imprecisely, and it doesn't ignore an
imprecise bus error.

## Strict reads for bootloaders

Zeros are right for a store, but not for code that checks or boots a [[firmware image]]. An image with a [[torn word]] must
count as unreadable, not as an image with zeros in it. The hash check would fail anyway, but a bootloader could not
tell a torn word from a wrong image. A progress flag of zeros also looks set.

`EccSafeFlash::new_strict` gives an `EccStrictFlash` instead, whose read fails at the first word that fails its ECC
check. The error is `Error::Ecc { offset }`, with the offset of that word, and `Error::is_ecc()` tells it from other
errors. The bytes before the word are read; the rest of the buffer is not. The hardware check on the STM32H7 reads a
range with a torn word in it:

```rust
--8<-- "examples_mcu/ecc_flash_h7/src/main.rs:strict"
```

The mode is a type parameter, so a firmware carries only the code of the mode it uses. The updater chunky takes
`EccStrictFlash` directly with its feature `ww-ecc-flash`.

## Where to go next

- [ECC flash on real hardware](ecc_flash_hardware.md): what the hardware checks show, and how to run them.
