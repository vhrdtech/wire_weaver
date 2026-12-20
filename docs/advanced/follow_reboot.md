---
level: advanced
---

# Following a reboot

A firmware update often leaves the work to an updater: the chip's boot ROM, or a bootloader of its own. The app
reboots into the updater, the host writes the new image, and the updater boots it. The updater may speak no
WireWeaver at all. The host must therefore find the same board again after each reboot and speak the updater's
protocol. It then finds the board once more when the new firmware is up.

The client's `follow` module does the finding. It knows no updater: the caller says what to wait for. This chapter
runs the whole sequence with the test crate `follow_reboot`, in [`tests/follow_reboot/src/tests.rs`], on a simulated
board with a simple updater, and no hardware.

## The same serial number in every mode

The host knows a board by its USB serial number, so the firmware reports the serial number the updater reports
too. The sequence:

| Step | Runs | Serial number |
|---|---|---|
| 1 | The app, version 1, asked to reboot into its updater | the chip id |
| 2 | The updater: erase, write, verify, boot | the chip id |
| 3 | The app, version 2 | the chip id |

A boot ROM forms its serial number from the chip's unique id in its own way. The firmware forms the same string.
Matching ignores case, as all device filters do.

## What the firmware does

The app implements `BootControl` of [ww_dfu](../std_library/ww_dfu.md), with `Role::App`, `Profile::InPlace` and
`boot_control` in its offers. The `reboot` [[handler]] of the test app records where to go:

```rust
--8<-- "tests/follow_reboot/src/lib.rs:handler"
```

The firmware replies first and reboots a few tens of milliseconds later, so the reply leaves.

## What the host does

The host asks the app to reboot and lets go of it:

```rust
--8<-- "tests/follow_reboot/src/tests.rs:reboot"
```

Then it waits for the updater under the same serial number, writes the image there and waits for the app:

```rust
--8<-- "tests/follow_reboot/src/tests.rs:update"
```

`back()` waits until a device with the serial number matches. `usb_match(filter)` matches a device by its USB ids,
which is how an updater that speaks no WireWeaver is found. `back_in_wire_weaver()` waits for a device that reports
a WireWeaver API, and returns its [`wire_weaver_client::DeviceInfo`]. A timeout says what was there instead, for
example the old app, still running because it ignored the reboot [[request]].

## The pieces

| Piece | Does |
|---|---|
| `follow::Follow` | Waits on a bus for a serial number: `gone()` until the board left, `left()` until a matching device left, `back()` until a matching one is there, `back_in_wire_weaver()`. |
| `follow::Bus` | Where devices are listed: `follow::UsbBus` for real USB devices, a simulated one in tests. |
| `follow::usb_match`, `follow::is_wire_weaver` | Matchers for `back()` and `left()`; any `Fn(&DeviceInfo) -> bool` is one too. |

`gone()` matters when a board reboots into the same kind of firmware. The host must see the board leave before it
can tell the new run from the old one. `left()` matters after the updater was asked to reboot: it stays on the bus
for a moment, and `back()` right away could find it again.

## Boot ROMs

The crate `ww_boot_rom` of the standard library flashes through two boot ROMs on top of `follow`. The client links
neither flasher.

| Boot ROM | USB | Protocol | One call |
|---|---|---|---|
| RP2040 / RP2350 in BOOTSEL mode | `2e8a:0003`, `2e8a:000f` | PICOBOOT, crate [picoboot_host](https://github.com/vhrdtech/picoboot_host) | `ww_boot_rom::rp2_update(&serial, &image, &mut progress)` |
| STM32 system bootloader | `0483:df11` | DFU with ST's DfuSe extension, crate `stm32_dfu_host` | `ww_boot_rom::stm32_dfu_update(&serial, &image, None, &mut progress)` |

Each call waits up to 10 s for the board in its boot ROM with the serial number, then erases, writes and verifies
the image. It boots the image and waits up to 10 s for a WireWeaver device with the same serial number. The
`_with` forms take the bus to watch and the opener of the boot ROM's interface, so the tests run them on simulated
boot ROMs. The image comes from a UF2 file, from an ELF file straight from `cargo build`, or from raw bytes at an
address.

The RP2350's boot ROM reports the chip's 64 bit id as 16 hex digits, high word first; `ww_boot_rom::rp2350_serial`
makes the same string on the host. The firmware must keep the PICOBOOT interface of BOOTSEL enabled: `picotool` and
the host speak PICOBOOT to the boot ROM.

From a shell, [`ww dfu rp` and `ww dfu stm32`](../std_library/cli_dfu.md) do the same: list the boot ROMs, read
the chip's id, and flash with `--follow`, which reboots the running app into its boot ROM first and waits for it to
come back.

### STM32 system bootloader

The app replies to `reboot(Updater)`, sets what the chip needs to enter the bootloader, and resets. On the H72x that
is a magic value in a backup register, checked first thing after reset. The bootloader enumerates as `0483:df11`;
it doesn't work under read protection level 1. The firmware reports the serial number the bootloader forms from the
chip's unique id, which `ww_boot_rom::stm32_serial([uid0, uid1, uid2])` makes on the host. The sector sizes come
from the device's own memory layout, so one tool fits every STM32 family.

## Tests without hardware

`tests/follow_reboot` is a harness: a simulated board whose app boots what its updater holds, behind a `SimUpdater`.
This repository's tests put a plain loader under it. The tests of `ww_boot_rom` put the simulated RP2350 boot ROM,
at the level of PICOBOOT's USB transfers, and the simulated STM32 bootloader, at the level of its control requests,
under it. Each runs the whole sequence: version 1, reboot, the updater under the same serial number, version 2
written, version 2 runs.

Only hardware shows the real enumeration times, the ROM's exact serial number strings, and the drivers of Windows and
macOS.

## Where to go next

- [Capturing traffic](tap.md) records every [[frame]] and message of a link, to find out what went wrong.
