# ww — WireWeaver command line tool

Lists connected USB devices with their API id, runs introspection and USB loopback tests.

## Installation

Install from git with cargo (the binary ends up in `~/.cargo/bin`):

```sh
cargo install --git https://github.com/vhrdtech/ww_tools ww
```

The `ww` binary and its install recipes live in [vhrdtech/ww_tools](https://github.com/vhrdtech/ww_tools). This crate is the library of the generic commands.

### Shell completions

`ww` produces its own completions, so they always match the installed version. It completes the values of the
device selection flags (`--serial`, `--label`, `--api`, `--usb-path`, ...) from the devices connected now. Register them once in the shell's startup file:

```sh
echo 'source <(COMPLETE=bash ww)' >> ~/.bashrc              # bash
echo 'source <(COMPLETE=zsh ww)' >> ~/.zshrc                # zsh
echo 'COMPLETE=fish ww | source' >> ~/.config/fish/config.fish  # fish
```

`ww` also completes in Elvish and PowerShell (`COMPLETE=elvish`, `COMPLETE=powershell`).

### Quick testing during development

Run the generic commands without installing from anywhere in the repository with `cargo ww <args>` (alias from `.cargo/config.toml`, the example `ww_generic`: no standard library or logring commands).

## Usage

```sh
ww --help
ww list
ww introspect --serial 4b33
```

## Device selection

Commands working with a device (`introspect`, `usb-loopback`) connect to the only device matching the selection,
and `ww list` shows the devices it matches. With no selection, `ww` uses the only connected device that reports a
WireWeaver API id; if several match, it prints them all and opens none.

| ww.toml key    | Flag                | Env variable      | Matches                                          |
|----------------|---------------------|-------------------|--------------------------------------------------|
| `serial`       | `-s, --serial`      | `WW_SERIAL`       | serial number containing the value               |
| `label`        | `-l, --label`       | `WW_LABEL`        | user label, whole                                |
| `product`      | `-p, --product`     | `WW_PRODUCT`      | product description containing the value         |
| `manufacturer` | `--manufacturer`    | `WW_MANUFACTURER` | manufacturer containing the value                |
| `api`          | `--api`             | `WW_API`          | implemented API: `name[@req]`, e.g. `blinky_api@^0.1` |
| `vid_pid`      | `--vid-pid`         | `WW_VID_PID`      | USB VID:PID in hex, e.g. `c0de:cafe`             |
| `usb_path`     | `--usb-path`        | `WW_USB_PATH`     | USB bus and port chain as shown by `ww list`, e.g. `003-1.2` |
| `timeout_ms`   | `--timeout-ms`      | `WW_TIMEOUT_MS`   | request timeout, not a filter                    |
| `link_setup_timeout_ms` | `--link-setup-timeout-ms` | `WW_LINK_SETUP_TIMEOUT_MS` | how long to wait for the device to answer when connecting (default depends on the transport: USB 1000, RTT 10000; 2000 for a local socket or the hub), not a filter |

All text matching ignores case. `ww` combines settings of different kinds, so `api` from ww.toml and `--serial` on the
command line narrow the selection together.

`ww` takes each setting from the first place that has it: **command line flag > environment variable > ww.toml**.
`ww` looks for `ww.toml` in the current directory, then in its parents, so one file at the project root covers the
whole project. `--config <path>` (or `WW_CONFIG`) uses another file, `--no-config` ignores it.

```toml
# ww.toml
[device]
api = "blinky_api@^0.1"
serial = "4B333720"
timeout_ms = 2000
```

```sh
ww config save --api blinky_api@^0.1 --serial 4B333720  # write flags into ww.toml (comments are kept)
ww config show                                         # resolved selection and where each setting comes from
ww config unset serial                                 # remove settings from ww.toml
```

`ww config save` never saves environment variables, so a `WW_*` variable exported in a shell profile does
not end up in project files.
