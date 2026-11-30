---
level: advanced
---

# A project's `ww.toml`

A project usually talks to the same device every day. Instead of typing the same flags, save the
[[device selection]] in a file named `ww.toml` at the root of the project.

## What the file holds

The file has one table, `[device]`. Its settings are the filters of the
[table of filters](choosing_a_device.md#the-filters) and the two timeouts, under the same names. This is the file of
the thermometer example:

```toml
--8<-- "examples/thermometer/book/ww.toml:device"
```

The timeouts are numbers and every other value is a string. `ww` reports an unknown setting or a value of the wrong type
as an error, so a typo never passes silently.

## Where `ww` looks for it

`ww` reads `ww.toml` from the current directory. If there is none, it tries each parent directory in turn. One file
at the root of a project therefore covers the whole project.

| Flag              | Environment variable | What it does                       |
|-------------------|----------------------|------------------------------------|
| `--config <path>` | `WW_CONFIG`          | reads this file instead            |
| `--no-config`     | `WW_NO_CONFIG`       | reads no file at all               |

## Which setting wins

A setting can come from three places. `ww` takes each setting from the first place in this list that has it:

1. a flag on the command line,
2. an environment variable,
3. `ww.toml`.

The rule works per setting, not per place. A `--serial` flag does not discard the file. It adds a serial filter to the
`api` and `label` filters that the file sets.

## Seeing the result

`ww config show` answers the question "why is this device selected, or not". It names the file in use, then lists
every setting with its value and where the value comes from. A setting without a value names the flag and the
environment variable that would set it. Run in `examples/thermometer`, with the file above in its `book` directory:

```ww
--8<-- "docs/generated/thermometer/config_show.txt"
```

The serial number comes from the command line. The [[device label]], the API and the [[request]] timeout come from the
file.

## Changing the file

`ww config save` writes the selection flags of its command line into `ww.toml`:

```sh
ww config save --api thermometer_api@^1.0 --label "Rack 3"
```

It writes to the file given with `--config`, or else to the `ww.toml` it finds. If there is none, it creates one in
the current directory. It saves only flags, never environment variables, and it keeps the comments in the file.

`ww config unset` removes settings by their names:

```sh
ww config unset label
```

## Where to go next

- [Devices that are not on USB](other_connections.md) shows a `ww.toml` for a board behind a [[debug probe]].
- [`ww config`](../reference/cli/files.md#ww-config) in the command reference.
