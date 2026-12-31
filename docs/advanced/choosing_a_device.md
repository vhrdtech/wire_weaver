---
level: advanced
---

# Choosing a device

[From the command line](../basic/command_line.md) picks one of two devices with `--serial` or `--label`. A test rack
holds more devices than that, and a script has to reach the same one every time. This chapter shows how to name a
device, and what `ww` does when the name fits none or several. Every command that connects follows the same rules.

## How `ww` picks a device

The settings that name a device are its [[device selection]]. `ww` applies three rules to it:

1. If exactly one device fits the selection, `ww` connects to it.
2. If no device fits, the command fails, and the error names the selection in use.
3. If several devices fit, the command lists them and opens none of them.

With no selection at all, every WireWeaver device on USB fits. A single plugged-in board therefore needs no flags.

`ww list` shows every device that fits the selection, without opening any. Use it to check a selection before a
command acts on a device.

## The filters

Each filter has a flag, an environment variable and a setting in the project file that
[A project's `ww.toml`](ww_toml.md) describes. All three mean the same.

| Flag             | Environment variable | `ww.toml` setting | A device fits if                                          |
|------------------|----------------------|-------------------|-----------------------------------------------------------|
| `-s`, `--serial` | `WW_SERIAL`          | `serial`          | its serial number contains the value, or the key is its own |
| `-l`, `--label`  | `WW_LABEL`           | `label`           | its device label is the value                             |
| `-p`, `--product`| `WW_PRODUCT`         | `product`         | its product description contains the value                |
| `--manufacturer` | `WW_MANUFACTURER`    | `manufacturer`    | its manufacturer name contains the value                  |
| `--api`          | `WW_API`             | `api`             | it serves this API: `name` or `name@requirement`          |
| `--vid-pid`      | `WW_VID_PID`         | `vid_pid`         | its USB vendor and product ID match, such as `c0de:cafe`  |
| `--usb-path`     | `WW_USB_PATH`        | `usb_path`        | it sits on this USB bus and port chain, such as `003-1.2` |

Matching the serial number, the [[device label]], the product and the manufacturer ignores case.
The API name is matched as written.

`--serial` also takes a key `ww list` shows, such as `ipc:/tmp/sim.sock`, `usbsim:/tmp/sim.sock`,
`can:can0:3` or `usb:c0de:cafe:A1`, and so does a command's `DEVICE` argument. Any key but a `usb:` one reaches the
device through the ww hub, whose clients see it under that key. A `usb:` key narrows the USB devices as the other
filters do.

The requirement in `--api` uses Cargo's
[version syntax](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#version-requirement-syntax).
For example, `thermometer_api@^1.0` accepts version 1.0 and later versions below 2.0. Without a requirement, every
version fits.

`--usb-path` names a physical port, by the bus and port numbers in the `LOCATION` column of `ww list`. It keeps
selecting that port when the device reconnects. It also tells apart identical devices that report no serial number.

Filters of different kinds combine, and a device must fit all of them. This command lists the thermometers labelled
`Rack 3`:

```sh
ww --api thermometer_api --label "Rack 3" list
```

The flags work before or after the command: `ww --serial 2100 list` and `ww list --serial 2100` are the same.

## Timeouts

Two settings look like filters but choose no device. They work as flags, environment variables and `ww.toml` settings,
like the filters.

| Flag                      | What it sets                                               | Default                                              |
|---------------------------|------------------------------------------------------------|------------------------------------------------------|
| `--timeout-ms`            | how long a request waits for its answer, in milliseconds   | 1000                                                 |
| `--link-setup-timeout-ms` | how long connecting waits for the device, in milliseconds  | 1000 on USB and WebSocket, 10000 through a probe     |

Raise the second one if connecting fails with `LinkSetup was not received from device after several retries`, or with
`no answer to the preamble within 2s` from a local socket or the ww hub.

## Completing values in the shell

`ww` completes its own commands and flags in the shell, so the completions always match the installed version. It
also completes the values of the filters from the devices connected right now. Each suggestion shows the product and
[[device label]] of its device.

Register the completions once, in the startup file of your shell:

```sh
echo 'source <(COMPLETE=bash ww)' >> ~/.bashrc                  # bash
echo 'source <(COMPLETE=zsh ww)' >> ~/.zshrc                    # zsh
echo 'COMPLETE=fish ww | source' >> ~/.config/fish/config.fish  # fish
```

Elvish and PowerShell work in the same way, with `COMPLETE=elvish` and `COMPLETE=powershell`. In bash, a value with
spaces or quotes is inserted in quotes. Values complete after `@` and `:` too, as in `--api blinky_api@<TAB>` and
`--vid-pid c0de:<TAB>`.

## Where to go next

- [A project's `ww.toml`](ww_toml.md) saves a selection, so that you type no flags.
- [Devices that are not on USB](other_connections.md) connects through a [[debug probe]] or over WebSocket.
- The [command reference](../cli_reference.md) shows how to install `ww`, and lists every command.
