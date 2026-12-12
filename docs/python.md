---
level: basic
---

# Python

The `wire_weaver` Python module talks to any WireWeaver device without generated code. It builds the API tree, with
its traits, [[methods]], [[properties]] and [[streams]], at run time. It takes the tree from the [[introspection]]
data that the device sends, or from the source of the [[API crate]]. The module converts values to and from plain
Python objects and encodes them exactly as the generated Rust [[clients]] do. It is a thin wrapper around the
[[dynamic client]] in `wire_weaver_client`.

[From Python](basic/python.md) installs the module and calls a first device with it. This page covers the module
in full. The module is for debugging, quick tests and scripts: connect, look at what the device offers, call it. A
typed Python package for one specific API wraps the generated Rust client instead, as the `blinky_py` example does
([Examples](examples/examples.md)).

Three [[transports]] are built in: [USB](basic/usb.md), [RTT](basic/rtt.md) over a [[debug probe]] (probe-rs) and
[WebSocket](basic/websocket.md). Everything is pure Rust, so the wheel needs no system libraries.

## Installation

[maturin](https://www.maturin.rs) builds the wheel from a checkout of
[vhrdtech/ww_tools](https://github.com/vhrdtech/ww_tools), which holds the wheel crate `wire_weaver_wheel`. The build
needs a Rust toolchain. This repository holds the library `wire_weaver_py` that the wheel wraps:

```sh
cd wire_weaver_wheel
uvx maturin build --release        # wheel in target/wheels/, `uv pip install` it anywhere
uvx maturin develop --release      # or install into the active virtual environment
```

`--no-default-features` leaves RTT out for a smaller wheel.

!!! note "Linux permissions"
    Listing devices works without any setup. Opening one needs read and write access to `/dev/bus/usb/...`, which a
    udev rule usually grants to your user. See [USB](basic/usb.md#limits).

## Interactive console

From the root of the vhrdtech/ww_tools checkout, `just py` builds the module into `wire_weaver_wheel/.venv` when its
Rust sources changed. It then opens a Python prompt with `ww` imported. When it finds exactly one device, or a filter
picks one, the prompt has it connected as `dev`:

```sh
just py                                        # the only connected USB device
just py --serial 0123 --timeout 5              # pick one: --serial, --label, --vid-pid c0de:cafe
just py --rtt STM32G0B1RETx --elf fw.elf       # over RTT, the ELF makes attaching fast
just py --api examples/blinky_api              # API from source: device without introspection, or offline
just py --help
```

`just py` resolves relative paths from the directory that you ran `just` in.

## Connecting

```python
import wire_weaver as ww

print(ww.list_devices())                       # connected USB devices, one line each
dev = ww.connect(vid_pid=(0xc0de, 0xcafe), timeout=1.0)
dev.info                                       # API, wire version, link, hello generations reported by the device
dev.wire                                       # wire version as (line, revision), e.g. (1, 2); None if not reported
dev                                            # resource tree with signatures and docs
dev.disconnect()                               # or `with ww.connect(...) as dev:`
```

`connect()` takes keyword arguments only. It connects to a USB device unless you give `rtt`, `websocket_url` or
`hub_device`. Every filter that you give must match:

| Argument                                      | Selects                                                                  |
|-----------------------------------------------|--------------------------------------------------------------------------|
| `vid_pid=(vid, pid)`                          | USB vendor and product ID                                                |
| `serial`, `serial_contains`                   | USB serial number                                                        |
| `user_label`                                  | user label reported by the device                                        |
| `product_contains`, `manufacturer_contains`   | USB product / manufacturer string                                        |
| `implements_api=("my_api", ">=0.2")`          | API crate name and a SemVer requirement                                  |
| `rtt="STM32G0B1RETx"`                         | RTT over a debug probe, probe-rs chip name                               |
| `rtt_elf="fw.elf"`, `rtt_speed_hz`            | firmware ELF to take the RTT control block address from, probe speed     |
| `websocket_url="ws://127.0.0.1:8080/ww"`     | the device at that WebSocket address, such as one simulated on this PC; the USB filters above don't apply |
| `hub_device="usb:c0de:cafe:0042"`             | a device key straight through the ww hub, skipping enumeration and the filters above |
| `timeout`                                     | default request timeout in seconds                                       |
| `api`                                         | API from [`load_api()`](advanced/python_offline.md#loading-an-api-from-its-source), for a device with introspection disabled |

The module caches the [[introspection]] data in `~/.wire_weaver/`, so reconnecting to a device with the same API is
quick. It puts the definitions that the device leaves out back from the [[snapshots]]. For a device built from
another revision of an unpublished crate, it takes them from the [definition cache](nomicon/model_cache.md). Either
way, the device's values decode without `load_api`. Without `rtt_elf`, attaching over RTT scans the target's RAM for
the control block, as [RTT](basic/rtt.md#connecting) explains.

`connect()` goes through the ww [[hub]] when the hub already holds the device, or when `WW_HUB` or the open counter
say so. When no hub runs, the wheel's `python -m wire_weaver.hub` serves the device. `wire_weaver.hub()` is a
[[client]] of the hub itself. A notebook kernel restart then reconnects at once, with the device still open, as
[Python and notebooks](advanced/hub_python.md) explains.

## Using the API

Each [[resource]] is an attribute. Its `repr()` shows the tree with signatures and the first doc line, and `dir()`
lists the resources for tab completion. For the `Dynamic` trait from `tests/dynamic_api`:

```python
>>> dev
Dynamic
  no_args()
  add(a: u32, b: i16) -> i64
  echo(value: Everything) -> Everything
  check(x: Option<u8>) -> Result<u8, CheckError>
  rw speed: u16
  rw everything: Everything
  rw flagged: Flagged
  channel[]: Channel
>>> dev.channel[0]
channel[0]: Channel
  rw gain: f32
  id() -> u32
```

```python
dev.no_args()
dev.add(40, b=-2)                      # positional or keyword arguments
dev.speed.write(1500)                  # properties
dev.speed.read(timeout=5)              # timeout overrides the default for one request
dev.channel.valid_indices()            # arrays: indices the device accepts, e.g. [0, 1, 2]
dev.channel[1].gain.write(0.5)

with dev.samples as samples:           # stream from the device: open(), iterate or recv(), close()
    for s in samples:
        ...
dev.samples.recv(timeout=1)            # after open(): next item, TimeoutError if none
dev.samples.try_recv()                 # next item if one is already received, None otherwise

with dev.commands as sink:             # stream to the device (sink): open(), send(), close()
    sink.send({"Move": {"x": 1, "y": 2}})
```

Every resource also has `doc`, its doc comment, and `path`, such as `channel[2].gain`. Every resource but a trait
has `signature` too. Use `dev["name"]` for a resource named like one of the `Device` attributes (`api`, `info`,
`disconnect`).

Blocking calls release the GIL, and Ctrl+C interrupts a wait on a [[stream]].

### Errors

- A [[method]] returning `Result<T, E>` returns `T`, or raises `ww.RemoteError` with `E` in its `value` attribute.
- A [[request]] without a reply raises `TimeoutError`.
- [[Connection]], protocol and device errors raise `ww.WireWeaverError` (`RemoteError` is a subclass of it).
- Values that don't fit the API types raise `TypeError` or `ValueError` before anything is sent, e.g.
  `add() argument 'a': -1 is out of range for u32`.

## Values

| WireWeaver                      | Python                                                               |
|---------------------------------|----------------------------------------------------------------------|
| `bool`                          | `bool`                                                               |
| integers, `UNib32`, `UVlq32`/`UVlq64`, `u4`, `nib` | `int` (range is checked)                                             |
| `f32`, `f64`                    | `float` (`int` accepted)                                             |
| `String`, `&str`                | `str`                                                                |
| `char`                          | `str` of one character (another length is a `ValueError`)           |
| `EnumSet<E>`                    | `set` of variant names (an unknown name is a `ValueError`)           |
| `Vec<u8>`, `[u8; N]`            | `bytes` (`bytearray` or a list of ints accepted)                     |
| `Vec<T>`, `[T; N]`              | `list` (any iterable accepted)                                       |
| tuple                           | `tuple`                                                              |
| struct with named fields        | `dict` (dataclass, namedtuple or an object with attributes accepted) |
| tuple struct                    | `tuple`, a single field one is its value                             |
| enum unit variant               | `"Variant"`                                                          |
| enum variant with fields        | `{"Variant": fields}`, fields as for a struct                        |
| `Option<T>`                     | `None` or `T`, a missing `Option` field is `None`                    |
| `Result<T, E>`                  | `{"Ok": T}` or `{"Err": E}`                                          |
| `Range`, `RangeInclusive`       | `(start, end)` (`range` with step 1 accepted)                        |
| `Series<T>`                     | `list` of `T` (any iterable accepted); numpy columns with `decode_columns` (below) |

A `Series<T>` can also be read column by column, whether it is a [[method]]'s return value, a [[property]] or a
[[stream]] item. The `decode_columns(data)` of the method, property or stream gives a `dict` that maps each field
path to a numpy array over all items. It imports numpy then, so install numpy next to `wire_weaver`. The paths
follow these rules:

- A path joins field names with `.`.
- A variant's fields are under its name (`status.Fault.code`). An enum also gives the variant of each item under its
  own path.
- Tuple and array elements are under their position (`pair.0`).
- A `Series` of plain numbers is under `""`.
- An `Option` adds no level to the path.

Numbers and bools get their dtype. Other leaves, such as strings, lists and `#[series(opaque)]` fields, are object
arrays. A leaf that some items don't have, in another variant or as `None`, is a masked array (`numpy.ma`).
[`Series<T>`](serdes/series.md#reading-it-without-the-type) describes the format.

## Log files: `wire_weaver.logring`

The Python API of [logring](https://github.com/vhrdtech/logring) is part of the wheel. It opens a card, a ring file,
an image or a split file that a device's ring log wrote, and reads its [[tracks]]. It is the same API as the
`logring` wheel and `ww logring`.

```python
from wire_weaver import logring

log = logring.open("recording.wlr")
[t.name for t in log.tracks()]
log.track("sensor_0").to_pandas()
```

## More

- [Counted and reliable streams](advanced/python_streams.md): positions, [[gaps]], resuming from a [[cursor]]
- [Observing](advanced/python_observing.md) a [[trait level]]'s [[properties]] as a group
- [API from source, offline use](advanced/python_offline.md#loading-an-api-from-its-source): a device without [[introspection]],
  encoding and decoding without a device
- [Not supported yet](advanced/python_offline.md#not-supported-yet)

The Basic part goes on with [Numbers that know their unit](basic/units.md), which gives the numbers of an API their
units.
