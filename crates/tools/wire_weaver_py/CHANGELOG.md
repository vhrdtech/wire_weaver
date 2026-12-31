## Unreleased

### Fixes

- A hub that Python hosts logs to `hub.log` (SRV-13).
- A link that ended because the device flooded the host counts as gone, like a lost one (CLT-126).
- A property read or write refused with the API's own error raises `RemoteError` with its `value` (TOOL-27).
- A Python int or float for a quantity is written in the narrowest number type, `u8` first (INT-30).

### Features

- `level.arm(who)` arms a level, `Armed` pings and disarms it, `ArmingLost` tells of a loss (SRV-122).
- `hold()` on a level the device arms raises an error that names `arm(who)` (SRV-122).
- The resources of an API mounted in a slot are attributes: `dev.hub.lamp.toggle()`; each look follows a reload (TOOL-49).
- `SlotEmpty`, a `WireWeaverError`, is raised for a slot with nothing mounted (TOOL-49).
- `SlotChanged`, a `WireWeaverError`, is raised for a resource whose slot holds another API now; nothing ran (SRV-129).
- `repr()` and `describe()` show what is mounted in a slot: `describe()` under `mounted` (TOOL-49).
- `with node.hold(who):` holds a level: closed at a normal exit, lost at an exception; `HoldLost` at the next call (SRV-118).
- `list_devices()` lines have `board=b135b` for a USB device that names its board (SRV-112).
- `ww.Quantity` adds, subtracts, multiplies, divides, compares and hashes by the rules of `exact_units` (TOOL-46).
- `connect(local_socket=PATH)` reaches a program on this PC over a Unix socket or a named pipe (TOOL-27).
- `Disconnected`, a `WireWeaverError`, is raised once the connection is gone; loops over streams and observers end (TOOL-27).
- `Stream.open()` takes the arguments of a plain stream function and returns its result (CLT-23).
- `Device.describe()` and `Node.describe()` give an API's items and types as plain data (TOOL-47).
- `register`, `device`, `runtime`, `Quantity` and the error functions are public for another extension module (TOOL-48).
- A `Quantity` calculates, compares and is written together with the `Quantity` of another extension module (TOOL-48).
- `AnyQuantity`: a function argument that takes the `Quantity` of any extension module (TOOL-48).
- An `EnumSet<E>` is a `set` of variant names; an unknown name is a `ValueError` (INT-27).
- A `char` is a `str` of one character; another length is a `ValueError` (INT-26).
- A typed common-error detail and `RawUnsized` values are `bytes` (SRV-98); `RemoteError.common` has a typed detail as its enum value when the device declares its type (CLT-93).
- A `RawUnsized` value is also accepted as a hex `str`, as `ww_json` writes it, or a list of ints (SRV-98).
- `connect(websocket_url="ws://...")` connects to a device over WebSocket, such as a simulated one (CLT-85).
- The API tree shows mount slots (SRV-76).
- `set_hub_host(ww_hub::HubHost)` (SRV-64): the wheel crate gives the hub `run_hub` serves its capture host, so `python -m wire_weaver.hub` records.
- The wheel embeds the API snapshots of every crate in its build's lock: ww_stdlib devices are understood offline (EVO-80).
- `Opaque` (EVO-80): a value whose type has no snapshot on this host, with `crate`, `version`, `name`, `signature` and `bytes`; sending one is refused.

### Breaking

- `hold()` and `HoldLost` are gone: use `with level.arm(who):` and catch `ArmingLost` (SRV-118).
- `float()` of a `Quantity` with a unit raises `TypeError`: write `q.number`, or `float(q / ww.Quantity("1 mV"))` for another unit (TOOL-46).
- The wheel crate `wire_weaver_wheel` (with `pyproject.toml`, the Python package and its tests) moved to vhrdtech/ww_tools; this crate stays the library it wraps.
- `RemoteError.common` comes from the protocol's common error event only (STD-16): an error of the API's own never has a common part, `decode_return` returns the API's `Err` as before.
- A `Timed` value's `t` is a time point (`ww_si` STD-110): it decodes as a `ww.Quantity` shown since its origin (`"1.5 s since boot"`), and is written as one or as the dict of its `coord`, not as a `Second`'s `prefix` and `value`.
- A `Point<O, Fixed<U, ..>>` property, argument, return or stream item (a temperature in °C, a heading) decodes as a
  `ww.Quantity` instead of the generic `dict` of its one field, `coord` (CLT-65): `str()` and `float()` are now the
  number shown in its own origin (`"25.5 °C"`, `25.5`), not the `Fixed`'s raw unit through `coord`; code reading
  `value["coord"]` for such a property now gets the `Quantity` directly.
- `Quantity.dim` comes from the new `Dim` (exact_units UNIT-10): the seven SI exponents and every distinguished base, `rad` and `bit` by those names and any other (`Sample`, `Neper`, a crate's own) by its marker's name; a half exponent is a float (`{"kg": 1, "m": 2, "s": -2.5, "A": -1}` for V/√Hz).
- `ww.requantize` reads a factor's dict with `symbols` (was `irrational`) holding `pi`, `ln2`, `ln10`, `mu0`, `g` and `m_u` (exact_units NUM-10, NUM-32); a factor with μ₀, G or m_u left in it converts nothing.

### Features

- `RemoteError` is raised for a common error of any item (STD-16, `ErrorKind::Common`): `common` holds it (`"Busy"`, `{"InUse": {"by": "alice"}}`), `value` is `None`, the message is its text.
- The crate is a library (CLT-74): `init(m)` fills the module; the wheel is built from `ww_tools/wire_weaver_wheel`.

- Keyed arrays by key (CLT-72): `dev.flow[key]` finds the element with that key (an int still indexes), `Array.by(key)` returns `None` where `[key]` raises `KeyError`, and `Array.key_type` names the key type. The index comes from the connection's key cache after the first lookup.
- `keyed!` items show as `keyed flow_keys: by FlowKey` in a node's signature (API-67).
- `ww.Quantity.light`, `light_exact` and `light_unit` (STD-112): the light a `Coded` value's code means through its codec's transfer curve, a `Coded<Transfer<Narrow10, Pq>, ..>` code's display luminance (`10000.0` and `Fraction(10000)` cd/m² for code 940, `"Nit"`); `None` without a curve, `light_exact` `None` where the light is irrational. A `Transfer` instance reads as its quantizer's signal.
- A `Coded` byte that is a spare code of its codec (`0x7F` of `MuLawSingleZero`, exact_units codec-niche) raises, naming the code and the codec, as the device's decode refuses it (EVO-49).
- A `Coded` value (a G.711 μ-law byte, exact_units LVL-6) reads as the `ww.Quantity` it means, with the code in `ww.Quantity.code`; a `ww.Quantity` written into one is encoded exactly (STD-109).
- `Quantity.origin` (CLT-65): the origin's name read from a `Point<O, Fixed<U, ..>>` (`"Celsius"`, `"BoardTemp"`,
  `"Angle"` for a heading), `None` for a plain `ww_si.Quantity`, `AnyQuantity` or `exact_units.Fixed`. Writing a
  `Quantity` read from the same origin back (`dev.p.write(dev.p.read())`) writes exactly, the offset cancelling;
  another origin is refused (not supported yet, CLT-69); a `dict` of its `coord` (the `Fixed` it wraps) is still
  accepted either way.
- `Quantity.system` names the system of units the dimension counts in (exact_units UNIT-9): `"Si"`, `"Gaussian"`, `"Natural"`; `Quantity.dim` of a unit of Gaussian or Natural counts in that system's bases (`{"g": 0.5, "cm": -0.5, "s": -1}` for the gauss).
- `INib32` (SW-24): converts to and from a plain Python `int`, like `i32`; its numpy column dtype is `int32`.
- `ww.Quantity(text, unit=None)` makes a quantity to write (EVO-28): `ww.Quantity("0.25 K")`, `ww.Quantity("250 mK")`, `ww.Quantity("1.5", "Ratio")`. Written into an `exact_units::Fixed` it converts exactly into the stored scale or raises `ValueError` before anything is sent, so one script writes the same value to devices whose types store it in other scales.
- `dev.wire`: the device's wire version as `(line, revision)`, `None` when it reports none (EVO-28), for a script that talks to several wire lines of one API (`dev.wire >= (2, 1)`).
- `dev.info` shows the device's wire version and the hello generations this connection agreed on, next to the
  crate versions (EVO-34): `API wire version: w2.3` (or `none`) and `Hello generations: framer=1 link=1
  shrink_wrap=1 api_model=1`.
- Arguments that evolve (EVO-22): a method's `#[flatten]` struct is called with its fields as arguments (the same Python call before and after an argument list becomes a struct), trailing arguments with a default may be left out, the signature shows the defaults (`timeout: u16 = 100`). New `Method.decode_args(bytes)`, the arguments as a `dict`.
- `Observer.refused` (SRV-56): the properties a device did not apply as `{name: reason}`, e.g. `{"reading": "ModeNotSupported"}` from a firmware that takes no samples and doesn't say so. On an image that says so (`ImageFacts`), asking for samples raises before anything is sent.

### Breaking

- An `AnyQuantity` written from Python names the API's units by reference (STD-107, CLT-66, wire change EVO-36): `api.sensor.encode(q)` of 3300 mV is 22 bytes (`exact_units::Volt` by its crate and name) instead of the unit's whole definition; reading takes both forms, a reference resolved through the API's model. A reference the model doesn't list reads as a quantity whose unit is known by its name only (`dim` is `None`).
- `float("nan")` written into a float `Fixed` whose bound isn't `MaybeNan` raises `ValueError`, and bytes holding NaN raise `WireWeaverError` on decode (STD-105, exact_units NUM-19); `MaybeNan` takes NaN both ways, ±∞ is a value everywhere.
- `Quantity.prefix` is a `str` of any scale (`"Kibi"` for a binary one, a `Fixed`'s other scale by its symbol or factor, `"2⁻¹⁵"`) and `Quantity.exponent` is `None` for a scale that is no power of ten (CLT-54).
- `Quantity.prefix` is `"Pow10"`, `"Pow2"` or `"FullScale"` for a scale without a name (its number in the new `Quantity.prefix_param`: `-4`, `-15`, `16`) and `"Unknown"` for one of a newer version (its tag in `prefix_param`); `Quantity.exponent` is `None` for a binary prefix (`"Kibi"`), `Pow2` and `FullScale` (STD-59); new `Quantity.scale`, the prefix's scale as a float (`0.001`, `1024.0`, `1/65535`, `nan` for `Unknown`).
- `Quantity.dim` has `rad` and `bit` and counted bases by name (`{"Sample": 1, "s": -1}`), STD-60: a torque per angular velocity is `{"kg": 1, "m": 2, "s": -1, "rad": -2}`. A square root (V/√Hz) has halves: `{"kg": 1, "m": 2, "s": -2.5, "A": -1}`.
- Credit sinks on the stream protocol (API-34): a device with the same WireWeaver is needed; `Sink.progress` counts units (one per value, the bytes of a byte sink's payload), no longer bytes.

- `Delta`, `DeltaOfDelta` and `XorFloat` values are gone with the types (shrink_wrap): their replacement `Series<T>` of
  numbers takes and gives the same Python `list` (any iterable accepted for `encode`).
- **Breaking:** the `rtt` feature is no longer in `default-features`: building the crate directly with
  plain `cargo build`/`cargo check` no longer pulls in `probe-rs` (and its `hidapi` dependency). The `pip`-installed
  wheel is unaffected — `pyproject.toml`'s `[tool.maturin] features = ["rtt"]` enables it for the actual build.

- **Breaking:** credit sinks have no 4 GiB session limit any more (API-42), positions wrap on the wire at 2^28; a
  session over 256 MiB needs a device with the same change. `Sink.progress` is unchanged for Python.

### Features

- `exact_units::Fixed` values decode as `ww.Quantity` (CLT-54): `value` as stored, `prefix` (`"Micro"`, `"Ki"`), `storage` as the type names it (`"u64"`), `symbol`, `unit`, `to_si()`, new `fixed` (true for a `Fixed`) and `bounds` (`(1, 5000)` or `None`); `str()` is exact (`1730000000000000 µs`, `4 KiB`). `encode` takes a `Quantity`, converted exactly into the `Fixed`'s scale and storage or `ValueError` naming the type, or a number as stored. `Index`, `IndexFrom1` and `Seq` take their number alone too, checked against bounds and an `IndexFrom1`'s 0.
- `ww.requantize(value, factor, to, rounding, overflow="checked")` and `ww.Requantizer` for a series of values (CLT-54, STD-63): a stored number converted to another scale and storage with a named rounding (`"truncate"`, `"floor"`, `"ceil"`, `"nearest_even"`, `"nearest_away"`) and overflow policy (`"checked"` gives `None`, `"saturate"`, `"wrap"`), `exact_units::Requantizer` underneath, so the same number as the typed `Fixed::requantize`, bit for bit. The factor is a `Magnitude` as the model has it: its wire bytes or the `dict` `decode` gives for one. The requantize cases of the conformance corpus run in `tests/test_conformance.py`.
- A `Quantity` in a unit of the API's own crate declared with `unit!` (INT-13) has its symbol, `dim` and `to_si()` from the definition the API carries (`1500 rpm`, `{"rad": 1, "s": -1}`) and goes into an `AnyQuantity`; before it was known by name and docs only.
- `Quantity.convert(unit)` (STD-72): the quantity in another unit, given by its type name (`"Times<Newton, Second>"`) or as another quantity: exactly or `ValueError`, never the number read in another unit (the Mars Climate Orbiter case).
- The ww hub from Python and notebooks (TOOL-18): `python -m wire_weaver.hub` serves the hub (found by `connect()`'s hub routing the same way as a Rust `ww` executable, CLT-39: `sys.executable -m wire_weaver.hub` is registered at import), `connect()` takes `hub_device` (a device key through the hub, `WW_HUB`/`WW_HUB_OPENS` route the USB/RTT filters the same as the Rust client), and `wire_weaver.hub()` connects to the running hub's own API (`ww_hub_api`) through the dynamic client, starting one if none runs: `hub().registry.devices()`, `.clients()`, `for e in hub().registry.events: ...`. The wheel now carries `wire_weaver_client` with its `hub` feature and `ww_hub`.
- The package is now a mixed Python/Rust project (`maturin`'s `python-source`): the compiled extension lives at `wire_weaver._wire_weaver`, re-exported by `wire_weaver/__init__.py` plus the new `wire_weaver/hub.py`; `import wire_weaver as ww` is unchanged.
- `connect()` tells the device it is a notebook (`ClientKind::Notebook` in the link setup client meta, CLT-41).

- `PositionedStream.stats` has `lost_codec`, `codec_bytes_in` and `codec_bytes_out`: counted streams come compressed from devices that compress them (API-55), decoded on the way.

- Credit sinks resume (API-34): `Sink.cursor` (`(session, pos)`, where the device is), `Sink.resume(cursor)` continues a session after a restart of the program and returns the position where the device is, `Sink.open(session=n)` opens a session the program names; `ww.SessionLost` (a `WireWeaverError`) when the device lost the session.

- `Sink.send(value, units=n)` (API-34): a value that takes `n` positions of a credit sink.

- `encode` / `encode_args` of a `Series<T>` (CLT-29): a list of items is written with the bytes the generated
  code gives (`ww_self`'s dynamic `Series` writer); it was an error before.
- `PositionedStream.recv_batch()` / `Stream.recv_batch()` (API-41): the rest of the next batch, or the next one
  whole, of a batched stream, as a `dict` instead of one item at a time: `pos` (`PositionedStream` only), `t`
  (seconds of device time, a numpy array, `None` for an untimed stream) and the item type's own fields, each a
  numpy array over the batch's items, same keys and shape as `decode_columns()`. Built from the already-decoded
  items (`ww_self::SeriesColumn::from_items`), not a re-read of the batch's bytes. numpy is imported then, not a
  dependency.

- Batched observe (API-39): `observe({"name": {"samples": max_age_ms, "every": ms}})` observes every sample of a
  `+batched` property; `recv()` dicts get `"samples": {name: [(t, value), ...]}` (device times unwrapped, from the
  update's shared `sample_times`, API-49),
  `Observer.recv_batch()` gives them as numpy columns per property (`"batches": {name: {"t": .., ...}}`, keyed as a
  batched stream's `recv_batch()`).

- `ww_si::AnyQuantity` values (STD-37) decode to `ww.Quantity`, the same as the typed quantity of their unit, and take
  any `ww.Quantity` whose unit has a dimension on write; `dim` and `to_si()` work for a unit a device sent with its
  dimension and scale.
- `ww.Quantity` (CLT-31): a `ww_si` quantity (ww_si 0.2 and later) decodes to an object with `value`, `prefix`,
  `exponent`, `storage`, `symbol`, `unit`, `dim`, `docs`, `to_si()`, `float()` and `str()` (`3300 mV`); writes take a
  `Quantity` of the same unit or a number in the unit itself (an `int` as `I32` / `I64`, a `float` as `F64`), the
  `{"prefix": .., "value": {..}}` form still works. Decoded quantities used to be that dict.
- `Series<T>` (SW-60, CLT-29) values are a `list` of items; `decode_columns(data)` on a method, property or stream
  of a `Series` gives a `dict` of field path -> numpy array over all items, masked arrays for leaves some items
  don't have (another variant, `None`). numpy is imported then, not a dependency. See `docs/python.md#values`.
- Self-referential types (API-44): `load_api` takes APIs with trees and expressions (`RefBox`, a list of the type
  itself), values encode and decode as nested dicts and lists. An object nested deeper than a dynamic decoder reads
  (`ww_self::MAX_DECODE_DEPTH`), or one that contains itself, is a `ValueError` instead of a stack overflow.

- Generic types (API-43): `load_api` instantiates them, `Timed<Ampere>`, `Window<4>` encode and decode like any
  struct; signatures read `rw outer: Outer<3>`.

- `Node.observe(cfg)` (TOOL-11): observes a trait level's `+observe` properties without generated code, from
  introspection alone. Iterate the result (or call `recv()` / `try_recv()`) for a dict per update (`{"values": {name:
  value, ...}, "t": seconds or None, "missed": int, "bytes": int}`); `cfg` is a dict `{property_name: rate_ms}`
  (`rate_ms` a number for periodic, `None` for on-change), or `None` to observe every observable property on-change.
  `budget`, `dropped`, `configure(cfg)`. `Node.observable_properties()` lists a level's `+observe` properties by
  name and type. See `docs/python.md#observing`.
- Reading a `const` item asks the device once per connection, later reads return that value (API-36).
- Counted and reliable streams (CLT-23): a `PositionedStream` object with `open(*args, cursor=None, ack="receive")`
  (the stream function's arguments, its result returned and an `Err` raised as `ww.RemoteError`; resume from a saved `(session, pos)` cursor, `ack="explicit"` for `ack(pos)` after saving), `recv_event()`
  (dicts: items with `pos`, `units`, `t` in seconds, `run`; gaps with `at`, `units`, `cause`; `resumed`,
  `backfill_done`, `disconnected`, `closed`), `recv()` / iteration for values, `cursor`, `stats`, `delivery`,
  `close()`, a context manager. See `docs/python.md`.
- `Stream.open()` opens with `StreamOpen` (API-31); stream functions are named `plain` / `counted` / `reliable
  stream` in signatures.
- `Delta`, `DeltaOfDelta` and `XorFloat` (SW-50) are lists of `int` / `float` (any iterable accepted), a value out
  of range of the element type raises `ValueError`.
- Signatures of counted and reliable streams say so (`counted stream x: T`, API-30).
- A method's `#[errors(..)]` (API-32) is in its docs (`help()`, `.doc`): `Errors:` with each entry and its variant's
  doc line. A device returning an error outside the list logs a warning.
- The `#[errors(..)]` of stream functions and properties (API-32) is in their docs too; an error outside the list from
  opening a counted or reliable stream, or reading or writing a property, logs a warning.
- Optional items (API-16): signatures end in `(optional)`, or `(left out by this device)` for one the device leaves
  out; calling such an item raises without sending a request.
- `RemoteError.common` (STD-16): the `ww_error::CommonError` in a method's error (`{"InUse": {"by": "USART2"}}`),
  `None` for an error of the API's own. The message is the error variant's doc line with its fields filled in
  (`read() returned an error: In use by USART2`) instead of the value's repr, where the variant has one.
- `Method.decode_return(data, raise_err=True)` returns `T` or raises `RemoteError` as a call would.
- `UVlq32` / `UVlq64` numbers (STD-23) are Python `int`s, both ways.
- `MaxLen` (SW-19) lists and strings are checked when encoding: a longer value raises `ValueError` (`.. at most N
  allowed ..`).
- Credit sinks (`#[credit] sink!(..)`, API-28, credit counted in bytes): `Sink.send()` waits until the device has
  room for the value (one bigger than the device's buffer raises `ww.WireWeaverError`), `Sink.flush()` waits until it accepted everything, `close()` flushes; `Sink.credit`, `Sink.progress` and
  `Sink.set_credit_config(query_interval, stall_timeout)`.
- New Python module `wire_weaver` (built with maturin): talk to any WireWeaver device without generated code, the
  API tree is built at runtime from the device introspection data. `connect(...)` with USB or RTT device filters
  returns a `Device` whose traits are attributes, arrays are indexed with `[]`, methods are called with positional or
  keyword arguments (`Result` returns raise `RemoteError` on `Err`), properties are `read()` / `write()`, streams are
  iterated or used as context managers, sinks `send()`. `repr()` shows the resource tree with signatures and docs,
  `dir()` lists resources for tab completion.
- `load_api(path)` builds the API from its crate source: pass it to `connect(api=...)` for a device with
  introspection disabled, or use it offline to browse the API and `encode` / `decode` values.
- `list_devices()` lists connected USB devices.
- RTT (probe-rs) is built in by default (`rtt` feature), the wheel supports every transport.
- `just py` (from the workspace root) opens a Python console with `ww` imported and the device
  connected as `dev`, see `scripts/console.py --help`.

### Fixes

- Text written into a `Fixed`, `Point` or coded number raises `TypeError` naming `ww.Quantity`, not its struct fields (DOC-17).
- Decoding an enum value with a variant from a newer version (an `Unsized` enum, SW-16) gave `ValueError: unknown
  variant <unknown N>`; it now gives the string `"<unknown N>"`, as the dynamic decoder names it. Found by the
  conformance matrix (TEST-23).
- `connect()` decodes values of a type the device left out under a signature its snapshot doesn't have (a build from
  another revision of an unpublished crate, e.g. `ww_si::Volt`) without `load_api`, by taking the definition from the
  definition cache `~/.wire_weaver/definitions/` (EVO-9).

