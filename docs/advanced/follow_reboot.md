---
level: advanced
---

# Following a reboot

A firmware update often leaves the work to the chip's boot ROM. The app reboots into the ROM's bootloader, the host
writes the new image, and the ROM boots it. Nothing of WireWeaver runs in the bootloader, so the host must find the
same board again after each reboot, speak the bootloader's protocol, and find the board once more when the new
firmware is up. This chapter does that for the RP2350's BOOTSEL mode and for the STM32 system bootloader.

The chapter uses the test crate `follow_reboot`, in [`tests/follow_reboot/src/tests.rs`]. It runs the whole sequence
on a simulated board, with no hardware.

## The same serial number in every mode

The host knows a board by its USB serial number, so the firmware reports the serial number the bootloader reports
too. The sequence on an RP2350:

| Step | Runs | Serial number |
|---|---|---|
| 1 | The app, version 1, asked to reboot into its updater | the chip id |
| 2 | The boot ROM in BOOTSEL mode: erase, write, verify, boot | the chip id |
| 3 | The app, version 2 | the chip id |

The RP2350's boot ROM reports the chip's 64 bit id as 16 hex digits, high word first.
`wire_weaver_client::follow::rp2350_serial(chip_id)` makes the same string on the host. Matching ignores case, as all
device filters do.

## What the firmware does

The app implements `BootControl` of [ww_dfu](../std_library/ww_dfu.md), with `Role::App`, `Profile::InPlace` and
`boot_control` in its offers. Its `reboot` handler of the test app records where to go:

```rust
--8<-- "tests/follow_reboot/src/lib.rs:handler"
```

The firmware replies first and reboots a few tens of milliseconds later, so the reply leaves. On an RP2350 it then
calls the ROM's `reboot` into BOOTSEL. It must keep the PICOBOOT interface of BOOTSEL enabled: `picotool` and the
host speak PICOBOOT to the boot ROM.

## What the host does

The host asks the app to reboot and lets go of it:

```rust
--8<-- "tests/follow_reboot/src/tests.rs:reboot"
```

Then one call follows the board through the update:

```rust
--8<-- "tests/follow_reboot/src/tests.rs:update"
```

`rp2_update_with` takes the bus to watch and the opener of the PICOBOOT interface, here the simulated ones. On real
USB, `follow::rp2_update(&serial, &image, &mut progress)` does the same. Both need the `picoboot` feature of
`wire_weaver_client`, which is off by default: most hosts never flash a boot ROM, and without the feature
`picoboot_host` isn't built. `follow::Follow` and `follow::Found` recognise a boot ROM in every build.

The call waits up to 10 s for the board in BOOTSEL mode with the serial number, then erases, writes and verifies the
image. It boots the image as `picotool load -x` does, and waits up to 10 s for a WireWeaver device with the same
serial number. It returns that device's [`wire_weaver_client::DeviceInfo`]. A timeout says what was there instead, for example the old
app, still running because it ignored the reboot request.

The image comes from a UF2 file, from an ELF file straight from `cargo build`, or from raw bytes at an address
(`Image::from_uf2`, `from_elf`, `from_bin`).

## The pieces on their own

| Piece | Does |
|---|---|
| `follow::Follow` | Waits on a bus for a serial number: `gone()` until the board left, `back_in_bootsel()`, `back_in_wire_weaver()`. |
| `follow::UsbBus` | The bus of real USB devices. |
| `follow::Found` | What came back: `WireWeaver`, `RpBootsel`, `Stm32Dfu` or `Other`. |
| `wire_weaver_client::ww_picoboot` | The PICOBOOT host alone: `flash`, `read`, `write`, `chip_id`, `reboot2` (feature `picoboot`). |

`gone()` matters when a board reboots into the same kind of firmware: the host must see it leave before it can tell
the new run from the old one. `ww_picoboot` is the crate [picoboot_host](https://github.com/vhrdtech/picoboot_host),
pure Rust over nusb, with no WireWeaver dependency.

## From the command line

`ww dfu rp` does the same from a shell. `-s` selects the board by its serial number, as for every `ww` command; a
part of it is enough when only one board matches.

| Command | Does |
|---|---|
| `ww dfu rp list` | Lists boot ROMs in BOOTSEL mode with their serial numbers. |
| `ww dfu rp info -s E661` | Reads the chip id over PICOBOOT. |
| `ww dfu rp flash app.uf2 -s E661` | Erases, writes, verifies and boots the image. |
| `ww dfu rp flash app.elf -s E661640843522C2F --follow` | Reboots the running app into BOOTSEL first, then flashes and waits for the app. |
| `ww dfu rp reboot -s E661 --bootsel` | Reboots the board. |

`--follow` needs the full serial number, and checks the board's reworks against the image before it writes, as
[`ww dfu`](../std_library/cli_dfu.md#checking-the-boards-reworks) explains. On Linux the boot ROM, `2e8a:000f`, needs a
udev rule for access without root, as for `picotool`.

## STM32 system bootloader

The same sequence works with the ROM bootloader of an STM32 (CLT-34 stm32-rom-dfu). The app replies to
`reboot(Updater)`, sets what the chip needs to enter the bootloader, and resets. On the H72x that is a magic value in
a backup register, checked first thing after reset. The bootloader enumerates as `0483:df11` and speaks DFU with ST's
DfuSe extension; it doesn't work under read protection level 1.

The firmware reports the serial number the bootloader forms from the chip's unique id.
`follow::stm32_serial([uid0, uid1, uid2])` (feature `stm32_dfu`) makes that string on the host; it has not been
compared with a real H72x yet, and `ww dfu stm32 list` shows the real one.

On the host, `follow::stm32_dfu_update(&serial, &image, None, &mut progress)` follows the board, with the `stm32_dfu`
feature of `wire_weaver_client`. `ww dfu stm32` has the same commands as `ww dfu rp`, and `read` and `erase` besides.
The sector sizes come from the device's own memory layout, so one tool fits every STM32 family.

## Tests without hardware

`ww_picoboot::sim::SimRp2350` simulates the boot ROM at the level of PICOBOOT's USB transfers, with flash that only
clears bits when written. `ww_stm32_dfu::sim::SimStm32Dfu` simulates the STM32 bootloader at the level of its control
requests. `tests/follow_reboot` puts each under a simulated board whose app boots from that flash, and runs the whole
sequence: version 1, reboot, the bootloader under the same serial number, version 2 written, version 2 runs.

Only hardware shows the real enumeration times, the ROM's exact serial number strings, and the drivers of Windows and
macOS.
