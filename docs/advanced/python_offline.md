---
level: advanced
---

# Python: working without a device

Python normally learns an API from the device, through [[introspection]]. Two things work without a device. You can read
an API from its crate, to see what its calls and values put on the wire, and you can rescale stored numbers. This
chapter does both with the logic analyzer's API, `examples/capture_api`.

## Loading an API from its source

A device that has [[introspection]] disabled needs its API given from the crate source. `load_api()` reads it. Its
second argument names the trait when a crate has several:

```python
api = ww.load_api("path/to/my_api", "MyApi")
dev = ww.connect(api=api)
```

Used alone, `load_api()` needs no device. You browse the API as you do on a connected device, and you turn values
into bytes and back. That shows what travels over the wire, or decodes bytes you captured.
[`examples/capture_py/offline.py`] does it for the analyzer:

```python
--8<-- "examples/capture_py/offline.py:offline"
```

```text
--8<-- "docs/generated/capture/offline_py.txt"
```

The first line is `record(300)` as the device receives it: the `u16` 300 in two bytes, least significant first. The
threshold of 1650 mV is the integer 1650, also in two bytes, and the third line decodes it back to a quantity.
Calling a [[method]] on an offline API raises `WireWeaverError`.

| Item | Encode | Decode |
|---|---|---|
| method | `encode_args()` | `decode_return()` |
| property | `encode()` | `decode()` |
| stream | | `decode()` |
| sink | `encode()` | |

## Rescaling a stored number

`ww.requantize(value, factor, to, rounding, overflow)` converts a stored number to another scale and storage type.
It gives the same number as Rust's `exact_units::Requantizer`, bit for bit.

- `factor` is the source scale divided by the target scale, as the API model writes it. It is a `dict` with an
  exponent, doubled: `{"pow10": -6, "rest": None}` is one thousandth.
- `to` names the storage: `"i8"` to `"i64"`, `"u8"` to `"u64"`, `"f32"` or `"f64"`.
- `rounding` is `"truncate"`, `"floor"`, `"ceil"`, `"nearest_even"` or `"nearest_away"`.
- `overflow` is `"checked"` (the default: `None` for a result the type cannot hold), `"saturate"` or `"wrap"`.

Here a supply of 3295 mV becomes whole volts:

```python
--8<-- "examples/capture_py/offline.py:requantize"
```

To convert many values the same way, build a `ww.Requantizer` once and call `apply()`:

```python
q = ww.Requantizer({"pow10": -4, "rest": None}, "i8", "floor", "saturate")
[q.apply(v) for v in (1250, -1250, 99999)]  # [12, -13, 127]
```

[Rounding and overflow](../std_library/rounding.md) explains the modes.

## Not supported yet

- `f16` numbers, and the `UN`, `IN` and LEB128 integer types.
- Indices of an [[array]] that are not integers, and the errors of a [[property]] write, which Python does not decode.
- asyncio: calls block the calling thread, with the interpreter lock released.

## Where to go next

- [Dev GUI tool](../dev_tool.md) shows the parsed form of an API next to the code generated from it.
