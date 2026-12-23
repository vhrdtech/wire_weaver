# wire_weaver (Python)

> Talk to any WireWeaver device from Python, without generated code.

Full documentation: `docs/python.md` (Dev tools → Python on the docs site).

The module builds the API tree (traits, methods, properties, streams) at run time from the introspection data a
device sends (cached in `~/.wire_weaver/`), or from the API crate source. It converts values to and from plain Python
objects and serializes them exactly as the generated Rust clients do (`wire_weaver_client::DynResource` underneath).

```python
import wire_weaver as ww

print(ww.list_devices())
dev = ww.connect(vid_pid=(0xc0de, 0xcafe), timeout=1.0)
dev                                    # resource tree with signatures and docs

dev.led_on()
dev.add(1, b=2)                        # positional or keyword arguments
dev.channel.valid_indices()            # [0, 1, 2]
dev.channel[1].gain.write(0.5)
dev.channel[1].gain.read()

with dev.samples as samples:           # stream from the device
    for s in samples:
        ...
with dev.commands as sink:             # stream to the device
    sink.send({"Move": {"x": 1, "y": 2}})

dev.disconnect()
```

A sink marked `#[credit]` in the API (`sink.credit` is `True`) has flow control: `send()` waits until the device has
room for all bytes of the value (a value bigger than the device's buffer raises `ww.WireWeaverError`), `flush()`
waits until it accepted everything (lost values are sent again), `close()` flushes, `sink.progress` is
`(accepted, sent)` units (one per value, the bytes of a byte sink's payload, or what `send(value, units=n)` names),
`sink.set_credit_config(query_interval=1.0, stall_timeout=30.0)` tunes it to a slow link. `sink.cursor` is
`(session, pos)`, where the device is: save it with what the program sent, and after a restart
`pos = sink.resume(cursor)` (instead of `open()`) continues the session from where the device is; a device that lost
the session (it rebooted) raises `ww.SessionLost`. `open(session=n)` names the session itself. See
`docs/nomicon/sink_credit.md`.

A method returning `Result<T, E>` returns `T`, or raises `ww.RemoteError` with `E` in its `value` attribute and the
errors every API shares (`ww_error::CommonError`, e.g. `{"InUse": {"by": "USART2"}}`) in `common` (`None` for an error
of the API's own); the message is the error's doc line (`In use by USART2`). A request
without a reply raises `TimeoutError`, other errors raise `ww.WireWeaverError`. Use `dev["name"]` for a resource named
like one of the `Device` methods (`api`, `info`, `disconnect`).

A device with introspection disabled needs its API from the crate source:

```python
api = ww.load_api("path/to/my_api", "MyApi")   # trait name is needed if there are several
dev = ww.connect(api=api)
```

`load_api` alone also works offline: browse the API and serialize values without a device, e.g.
`api.add.encode_args(1, 2)`, `api.speed.encode(1500)`, `api.speed.decode(b"...")`.

## Values

| WireWeaver                      | Python                                                               |
|---------------------------------|----------------------------------------------------------------------|
| `bool`                          | `bool`                                                               |
| integers, `UNib32`, `u4`, `nib` | `int` (range is checked)                                             |
| `f32`, `f64`                    | `float` (`int` accepted)                                             |
| `String`, `&str`                | `str`                                                                |
| `Vec<u8>`, `[u8; N]`            | `bytes` (`bytearray` or a list of ints accepted)                     |
| `Vec<T>`, `[T; N]`              | `list` (any iterable accepted)                                       |
| `RawUnsized` (undecoded bytes)  | `bytes` (`bytearray`, a hex `str` or a list of ints accepted)        |
| tuple                           | `tuple`                                                              |
| struct with named fields        | `dict` (dataclass, namedtuple or an object with attributes accepted) |
| tuple struct                    | `tuple`, a single field one is its value                             |
| enum unit variant               | `"Variant"`                                                          |
| enum variant with fields        | `{"Variant": fields}`, fields as for a struct                        |
| `Option<T>`                     | `None` or `T`, a missing `Option` field is `None`                    |
| `Result<T, E>`                  | `{"Ok": T}` or `{"Err": E}`                                          |
| `Range`, `RangeInclusive`       | `(start, end)` (`range` with step 1 accepted)                        |
| `ww_si` quantity (`Volt`, ..)   | `ww.Quantity` (a `Quantity` of the same unit, an `int` or `float` in the unit itself accepted) |
| `ww_si::AnyQuantity`            | `ww.Quantity` (any `Quantity`, its unit goes along)                  |
| `exact_units::Fixed`            | `ww.Quantity` (a `Quantity` of the same dimension, converted exactly, or an `int` as stored) |
| `Index`, `IndexFrom1`, `Seq`    | `dict` of their number (the `int` alone accepted, an `IndexFrom1` refuses 0) |

A `ww.Quantity` (ww_si 0.2 and later) keeps what the device sent and knows its unit:

```python
q = dev.supply.read()        # Quantity(3300 mV U16)
str(q), q.number             # "3300 mV", 3.3 (in the unit itself)
q + ww.Quantity("1 V")       # Quantity(4300 mV ..); q * amperes is watts, q + amperes raises ValueError
float(q / ww.Quantity("1 V")) # 3.3; float() only takes a quantity without a unit
q.value, q.prefix, q.exponent, q.storage   # 3300, "Milli", -3, "U16"
q.scale                      # 0.001; 1024.0 for "Kibi", 1/65535 for an "Exact" duty (exponent None for both)
q.symbol, q.unit, q.dim      # "V", "Volt", {"kg": 1, "m": 2, "s": -3, "A": -1}
q.system                     # "Si"; a gauss is "Gaussian", its dim {"g": 0.5, "cm": -0.5, "s": -1}
q.to_si()                    # 3.3, through the unit's scale: 90 ° is 1.5708 (rad), 20 °C is 293.15 (K)
dev.supply.write(1.5)        # 1.5 V
```

Compound units are written out (`N·m/(rad/s)` for `Quantity<Per<Torque, AngularVelocity>>`); a unit marker `ww_si`
doesn't know (an API's own `struct Rpm;`) has its name as `symbol`, its docs in `docs`, `dim` is `None` and `to_si()`
raises `ValueError`.

An `AnyQuantity` (a value whose unit is only known at run time, STD-37) is a `ww.Quantity` too, the same as the typed
quantity of its unit (`==` holds). A unit the device sent that `ww_si` doesn't have keeps its symbol, `dim` and
scale, so `to_si()` works; the module looks up a unit sent by reference (its crate and name, UNIT-7) in the API's model, which
lists every unit the API uses. Writing takes any `ww.Quantity` whose unit has a dimension (not a marker known by name
only), the API's units by reference.

An `exact_units::Fixed` (CLT-54) is a `ww.Quantity` with its scale, storage and bounds fixed by the type, shown
exactly (`1730000000000000 µs`, `4 KiB`, never through a float):

```python
u = dev.uptime.read()        # Fixed<Second, Micro, u64, Unbounded>
u.value, u.prefix, u.storage, u.fixed   # 1730000000000000, "Micro", "u64", True
u.to_si()                    # 1730000000.0
dev.window.read().bounds     # (1, 5000) for Range<1, 5000>, else None
dev.uptime.write(dev.timeout.read())    # 5 ms, stored as 5000
dev.uptime.write(5000)       # a number is the stored one: 5000 µs
dev.uptime.write(ww.Quantity("5 ms"))   # made from text, stored as 5000
dev.gain.write(ww.Quantity("1.5", "Ratio"))  # a number alone in the unit given
```

A write that isn't whole in the stored scale, overflows the storage or leaves the bounds is a `ValueError` naming the
type (`5001 µs can't be written into Fixed<Second, Milli, u16, Range<1, 5000>>: not a whole number of ms`).
`ww.Quantity(text, unit=None)` makes a quantity to write: a number, then a unit symbol with a prefix or none
(`"0.25 K"`, `"250 mK"`); `unit` names the unit of a number alone (`"Ratio"`). A script that writes quantities this
way needs no per-device code when two firmwares store the same value in other scales or number types.

## Interactive console

From the root of the vhrdtech/ww_tools checkout, `just py` builds the module (when Rust sources changed) and opens a Python prompt with `ww`
imported and the device connected as `dev`, if exactly one is found or a filter is given:

```sh
just py                                  # the only connected USB device
just py --serial 0123 --timeout 5        # pick one
just py --api examples/blinky_api        # API from source: device without introspection, or offline browsing
just py --rtt STM32G0B1RETx --elf fw.elf      # over RTT (debug probe)
just py --help
```

## Building

```sh
# in vhrdtech/ww_tools:
just test-py                       # build into wire_weaver_wheel/.venv and run the tests
cd wire_weaver_wheel               # the wheel crate, where pyproject.toml is
uvx maturin build --release        # wheel in target/wheels/
uvx maturin develop                # install into the active venv
```

RTT support (probe-rs) is the default `rtt` feature, pure Rust, so the wheel needs no system libraries. Leave it out
with `--no-default-features` for a smaller wheel.

## Not supported yet

- `f16`, `UN`/`IN` and LEB128 numbers.
- Typed (non-integer) array indices, property write errors (not decoded, same as generated clients), property
  observation.
- asyncio: calls block the calling thread (with the GIL released).
