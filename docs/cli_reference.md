---
level: advanced
---

# Command line reference

`ww` is WireWeaver's command line tool. This reference has a page for each group of its commands.
[From the command line](basic/command_line.md) installs `ww` and runs its first commands, and
[Choosing a device](advanced/choosing_a_device.md) describes the flags that the commands share. `ww help
<command>` or `ww <command> --help` prints the options of the version that you installed. The help on these pages is
generated from the source code by a test, so it matches the commands of the repository.

## Where `ww` comes from

The `ww` program lives in the [vhrdtech/ww_tools](https://github.com/vhrdtech/ww_tools) repository, with its recipes.
It links the generic commands, the commands of the [[standard library]] (`ww_std_cli`), `ww logring` and `ww chunky`.
The wire_weaver repository holds the library of the generic commands, `wire_weaver_cli`. In a checkout of it,
`cargo ww <args>` runs the generic commands only, which is useful when you change that library.

!!! note "Linux permissions"
    Listing devices works without any setup. Opening one, as `introspect` or `info` does, needs read and write access
    to its file under `/dev/bus/usb`, usually granted to your user with a udev rule. See [USB](basic/usb.md#limits).

## The generic commands

These commands are part of `wire_weaver_cli` and work with any WireWeaver device, or need no device at all.

--8<-- "docs/generated/cli/commands.txt"

```text title="ww --help"
--8<-- "docs/generated/cli/ww.txt"
```

## The standard library's commands

The commands for the [[standard library]]'s APIs live in [ww_stdlib](https://github.com/vhrdtech/ww_stdlib). They need a
device that serves the trait that they use, anywhere in its API.

| Command | Needs a device with | What it does |
|---|---|---|
| [`ww dfu`](std_library/cli_dfu.md) | `ww_dfu`, or a boot ROM | Updates firmware, and flashes RP2040, RP2350 and STM32 boot ROMs. |
| [`ww counters`](std_library/cli_counters.md) | `Counters` | Reads, watches and resets the counters of the device. |
| [`ww report`](std_library/cli_report.md) | any API | Writes a bug report: information, counters, stored log, crash. |
| [`ww board`](std_library/cli_board.md) | `BoardInfo` | Records the rework done on a board. |
| [`ww pins`](std_library/cli_pins.md) | `PinDiag` or `ww_gpio` | Tests pins for shorts and pulls. |

## Commands from other repositories

`ww logring` reads the logs of [logring](logring.md), and `ww chunky` updates devices that use
[chunky](https://github.com/romixlab/chunky_mcu_updater). Both are linked into the `ww` of ww_tools, and their own
repositories document them. Any other program named `ww-NAME` on your `PATH` becomes the command `ww NAME`, as
[Plugins](reference/cli/plugins.md) describes.

## Untrusted device and hub strings

A connected device, or another program through the [[hub]], can put anything in a string it hands over. Such strings
include a USB product, manufacturer or serial descriptor, an [[introspection]] doc line and a [[resource]] name. They
also include a `UserStr` error, a pin name, and a holder's program, label, user or host.

`ww` shows every such string with its control characters made visible (TOOL-19). A C0 control (including ESC), DEL, a
C1 control, or a Unicode bidirectional override or isolate appears as a `\u{..}` escape. `\n`, `\r` and `\t` appear
as their short two-character forms.

A device therefore cannot move the cursor, start a colour or title-change escape sequence, or make a line read back
out of order. Printable text, ASCII or not, is shown as it is. The output of `--json` is not affected, because the string escaping of JSON already covers control characters.
