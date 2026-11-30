---
level: advanced
---

# Several wire lines

A wire break starts a new [[wire line]]: a `w2.0` device and a `w1.2` host refuse each other in link setup. Firmware
in the field updates slowly, so a host meets several lines, and a generated [[client]] speaks only one. On the
temperature logger, one driver, `Thermo` in [`tests/thermo/src/lib.rs`], runs against firmware of three lines:

1. One [[API crate]] holds every line in use, a root per module, and the shared items in a module of their own.
2. The host has a module per line, with the line's generated client and its conversions into the driver's types.
3. A [[facade]], an enum over the line clients, hides which line the device is on.
4. The [[connection]] speaks every line, so connecting and reconnecting pick the client of the device's line.

Scripts need none of this ([below](#scripts-and-tools-without-generated-code)).

## The temperature logger's lines

The figure, drawn from the logger's [[snapshot]] file names, shows a column per [[crate version]] and a row per line:

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/thermo/wire_lines.svg"
<figcaption>Each cell is the wire version that a crate version speaks on a line. A blue cell starts a new line or
revision; a dashed one records that the line was retired.</figcaption>
</figure>

Line 1 gained `calibrate` at w1.1 and `uptime` at w1.2, and line 2 gained `self_test` at w2.1. Until 1.0.0, the
API lived on the [[design line]] ([w0](versions.md#w0-the-design-line)), which left no snapshot.

## Several lines in one crate

One [[API crate]] holds every line in use. Each line is a module with its own `#[ww_api_root]`, and what several
lines use unchanged sits in `common`:

```text
thermo_api/
├── Cargo.toml        # the roots table
├── api_snapshots/    # every version's snapshots, one per root from 2.0.0 on
└── src/
    ├── lib.rs        # pub mod common; pub mod wire_v1 (retired, behind a feature); pub mod wire_v2; ..
    ├── common.rs     # types and traits more than one line uses as they are
    ├── wire_v1.rs    # line 1's root and its own types
    ├── wire_v2.rs    # line 2's root, everything else from common
    └── wire_v3.rs    # line 3's root, Batch and Health
```

The `roots` table in [`tests/thermo_api/Cargo.toml`] gives each root's [[wire version]] by its module path. A
retired line moves to `retired_roots`:

```toml
--8<-- "tests/thermo_api/Cargo.toml:roots"
```

A line's module takes the shared items with a `use`, as line 2's root does in [`tests/thermo_api/src/wire_v2.rs`]:

```rust
--8<-- "tests/thermo_api/src/wire_v2.rs:use_common"
```

The layout has these rules:

* A shared type is one Rust type on every line, so a host converts nothing between lines.
* A type moves into `common` once two lines use it unchanged, so retiring one line never takes it from another.
* The [[crate version]] covers Rust code only: 3.0.0 served w1.2, w2.1 and w3.0.
* A shared item names a revision per line, `#[since = "w1.2, w2.1"]`.
* Once the table exists, every root needs an entry; a single root keeps a crate-level `wire = ..`.
* The checker refuses two traits of one name in one root's tree, as `ww_self` names a trait by crate and name.

`ww api line new` adds a line, and `ww api line retire` removes one. The checker checks
[each root](checking_every_commit.md#a-crate-with-several-roots) against its own [[snapshots]]
([file names](snapshots.md#file-names)).

A crate with one root moves into this layout at its second line without touching the wire, as the logger did at
2.0.0. Keep the old snapshots, since each root is compared with its line's last one. The move changes every Rust
path, a breaking bump that the checker doesn't ask for yet (EVO-54).

## A module per line

The host names each root by its module path. Line 2's module, [`tests/thermo/src/v2.rs`], generates its [[client]]:

```rust
--8<-- "tests/thermo/src/v2.rs:facade_line"
```

`facade_line!` emits the line's `pub struct Client` and its `ww_codegen!` call; more options, such as `sub_levels`,
follow a comma. A bare `Thermo` is an error that lists the roots. `ww api scaffold thermo_api --root wire_v2::Thermo`
prints the firmware side.

A new line takes one more root, host module and [[facade]] variant. When it holds a value more finely or in a wider
type, the driver's type follows it. Line 3's `uptime` moved from seconds in a `u32` to milliseconds in a `u64`, so
the driver keeps milliseconds and older lines convert exactly.

## The driver's own types

The driver has its own types (`model.rs`), shaped like the newest line, so the application sees one `Sample`, not
three. Each line converts to and from them:

- Types of shared crates, such as `ww_si`, are one Rust type while the lines take one version of the crate. Most
  fields copy as they are:

    ```rust
    pub type Temp = Point<Celsius, Fixed<Kelvin, Milli, i32>>;
    pub type Rate = Fixed<Hertz, One, u16, Range<1, 1000>>;
    ```

- The `common` types convert once for every line (`tests/thermo/src/common.rs`). A line's own types, such as line
  1's `Sample`, convert in its module.
- An [[evolvable]] enum's `Unknown(u32)`, a variant newer than the [[client]], maps to `Error::UnknownVariant`.
- What only an older line has stays in the model: lines 2 and 3 answer line 1's `Mode::Triggered` with
  `Error::Unsupported`.

A change of scale or storage converts through `exact_units`, whose `to()` returns `None` without an exact form. The
driver refuses a value line 1 can't take before sending it, never rounding it:

```rust
// v1.rs: line 1 takes whole gain steps, the model hundredths
async fn set_gain(c: &Client, g: Gain) -> Result<()> {
    let whole = g
        .to::<ww_si::prefix::One, u8>()
        .and_then(|g| g.to_bounds().ok())
        .ok_or_else(|| not_representable(c, "gain", g))?;
    Ok(c.write_gain(whole).write().await?)
}
```

## The facade

The driver's type is an enum over the line [[clients]]. Each operation `match`es to a statically known call, with no
trait object or boxed future. `wire_weaver_client::facade!` writes it from the operations, each listed once with its
docs. It is async only, like each line's `std_client`.

```rust
wire_weaver_client::facade! {
    /// A `thermo_api` device on any line this driver knows.
    pub enum Thermo {
        V3(v3::Client),
        V2(v2::Client),
        V1(v1::Client),
    }

    /// The operations of [Thermo], a trait per line, implemented by that line's client.
    pub mod line;

    error = Error;

    /// Sets rate and mode. Line 1 has no single call for it: the rate first, then the mode.
    async fn configure(&self, rate: Rate, mode: Mode);
    async fn read_once(&self) -> Sample;
    async fn observe_gain(&self) -> stream GainUpdates<Gain>;
    async fn samples(&self) -> stream Samples<Sample>;
    async fn commands(&self) -> sink Commands<Command>;
    // ...
    /// From w2.1, lines 2 and 3.
    #[unsupported(V1, needs = "line 2 from w2.1")]
    async fn self_test(&self);
}
```

It emits:

- the [[facade]] enum, with a [[method]] per operation returning `Result<T, Error>`;
- the module `line`, with a trait per line (`line::V3`) and a function per operation, implemented for the line's
  client;
- for each [[stream]] and [[sink]], an enum over the lines' receivers or senders with `recv()` or `send(item)`;
- `cmd()`, `wire()`, `Thermo::config(..)` and `WwClient` ([below](#connecting-once-on-either-line)).

Each line writes its functions with the client as `c` and only its own generated types in scope. The functions take
no `self`, so `c.read_once()` is always the generated method:

```rust
// v3.rs
impl crate::line::V3 for Client {
    type GainUpdates = ObserverOf<api_client::thermo_api_wire_v3_thermo::ThermoUpdate, Gain, Gain, Error>;
    type Samples = SplitStreamOf<thermo_api::wire_v3::BatchOwned, model::Sample, Error>;
    type Commands = SinkOf<thermo_api::common::Command, model::Command, Error>;

    async fn read_once(c: &Client) -> Result<model::Sample> {
        sample(c.read_once().call().await?)
    }

    async fn samples(c: &Client) -> Result<Self::Samples> {
        Ok(SplitStreamOf::new(c.samples().call().await?, batch))
    }
    // ...
}
```

- A line that forgets an operation doesn't build (`not all trait items implemented, missing: samples`).
- `#[unsupported(V1, needs = "..")]` names the lines that can't have an operation. They get a default returning
  `facade::Unsupported`, with the operation, the device's [[wire version]] and the optional `needs`. The driver's
  error takes it with `From`. For a stream or a sink, such a line still names a receiver: `type Samples = Lacking;`.
- An emulation is written by hand, and its doc says what differs. Line 1's `configure` sets the rate, then the mode,
  so a refused rate leaves the mode alone. Where atomicity matters, the API needs an atomic method.
- A stream, an [[observed]] [[property]] or a sink differs per line, so each line names its receiver or sender type.
  It is an adapter over the line's handle and a conversion `fn`: `StreamOf`, `SplitStreamOf` for a [[batch]],
  `ObserverOf` or `SinkOf`. Your own type implements `Receives` or `Sends`.
- The generated client refuses an item newer than the device's revision with `Error::OlderProtocol`
  ([`#[since]`](versions.md#since-what-an-older-device-has)). The driver's `Error` turns it into `Unsupported`.
- A variant holds the whole line client, so a `match` on the facade reaches what only one line has.
- A mistake such as `&mut self` or a generic operation is a compile error naming the operation.

## Connecting once, on either line

Link setup refuses a device on any line but the client's own, so a [[facade]] lists its lines with
`ClientConfig::speaks`. Link setup then takes a device on any of them and gives the `Commander` that line's
[[introspection]] data. `WwClient::try_from_cmd` picks the [[client]] by the device's line. `facade!` writes both:

```rust
// what `facade!` emits for `Thermo`, in short
impl WwClient for Thermo {
    /// Every line this facade has a client of, in the order of its variants.
    fn default_config() -> ClientConfig {
        ClientConfig::default()
            .speaks(<v3::Client as LineClient>::line())
            .speaks(<v2::Client as LineClient>::line())
            .speaks(<v1::Client as LineClient>::line())
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, Error> {
        let wire = cmd.device_api_info().user_api_wire;
        if wire.map(|w| w.line) == Some(<v3::Client as LineClient>::line().wire.line) {
            return Ok(Self::V3(v3::Client::try_from_cmd(cmd)?));
        }
        // .. the same for V2 and V1
        Err(Error::NoClientForLine { .. })
    }
}
```

Link setup refused every other line, so the `Err` means a bug in the facade's clients. The connect fails cleanly
instead of panicking. A
single-line client's `try_from_cmd` always answers `Ok`, so only there is the panicking `from_cmd` sound.

A device on a line newer than all the driver knows fails link setup with `Error::IncompatibleDeviceProtocol`. It
names the host's lines and says to update the host. Two clients of one line, or a line of another API, fail the connect.

## Reconnecting onto another line

A DFU can move a device onto another line while the host keeps running. After `disconnect().keep_streams()` or a
lost link, `Thermo::reconnect()`, built on `Commander::reconnect_as::<Thermo>()`, picks the [[client]] of the new line:

```rust
let t = Thermo::config(|c| c.usb().serial_eq(serial)).connect().await?;
// .. the link goes (a DFU), or t.cmd().disconnect().keep_streams().await? first
let t = t.reconnect().await?; // may now be a different variant than before
```

- On the same line, it resumes [[streams]], [[sinks]] and [[observers]] like `Commander::reconnect`, after learning
  a [changed revision](../transport/keep_trying.md#another-revision-of-the-devices-api).
- On a different line, they end, since their [[resource]] paths assumed the old API. Use the returned `Thermo`.
- A single-line client never meets a line change: link setup refuses the device first.
- The plain `Commander::reconnect()` and the [[hub]]-supervised reconnect can't pick a client. They fail with
  `Error::ReconnectedOnAnotherLine`, naming both [[wire lines]].

The test `lines::reconnect_after_a_dfu_to_another_line` in `tests/thermo` covers this.

## Shared sub-traits

A [[sub-trait]] every line uses unchanged would get a client in each line's [[client]], one Rust type per line.
Examples are `ww_indication::Indication`, the status LED (on the bench, `common::Indication`), and the
[[API crate]]'s own `common::Channel`. Generate its client once with `client = "sub_level"`, and let each line's
client return it (`tests/shared_sub_level`):

```rust
mod indication_client {
    wire_weaver::ww_codegen!(
        ww_indication :: Indication for IndicationClient,
        client = "sub_level",
    );
}
pub use indication_client::IndicationClient;

mod api_v2 {
    wire_weaver::ww_codegen!(
        thermo_api :: wire_v2 :: Thermo for super::ClientV2,
        client = "std_client",
        sub_levels = [ww_indication::Indication => crate::IndicationClient],
    );
}
```

* `client = "sub_level"` generates `IndicationClient<'i>`, with the trait's [[methods]], levels and types beside it.
* A `sub_levels` entry maps a trait to its shared client. Wherever the line has the trait, flat or in an [[array]],
  its accessor returns the shared client: `indication()`, `probe().channel()`, `aux(i)`.
* Code over the trait is written once: `async fn blink(i: IndicationClient<'_>)` takes it from any line.
* An array element is [[observed]] by its own path ([observing arrays](../advanced/observe_arrays.md)), so the
  observe methods are the same everywhere.
* Calls go by path, so the device changes nothing. A `trait_client` can't take `sub_levels`.
* A `const` assert in each accessor fails the build when the line's trait differs from the shared client's, docs and
  `#[since]` aside. Generate a client per line then.
* `#[since]` works per line: the line client's `Commander` checks each call. A `w1.0` device refuses `reset` with
  `Error::OlderProtocol` naming `w1.1`, and a `w2.0` device names `w2.1`.

A `client = "trait_client"` reaches the trait by its global path instead. Resolving global paths costs the device
memory and CPU, and a device may not offer it. A driver of several lines goes through the shared client.

## Scripts and tools without generated code

A script, `ww` or a test bench usually has no generated [[client]]. The [[dynamic client]] (`DynClient`) and Python
read the API from the device's [[introspection]] data, so one script serves every line, as
`tests/thermo/tests/dynamic.rs` and `wire_weaver_wheel/tests/test_thermo_lines.py` (vhrdtech/ww_tools) show.

A `Fixed` reads as a quantity (`DynQuantity`, `ww.Quantity`), so 21.5 °C reads the same from 0.01 K in an `i16` and
0.001 K in an `i32`. Write quantities such as `ww.Quantity("0.25 K")`, not stored numbers. One without an exact form,
such as 1.5 for a gain of whole [[steps]], raises a `ValueError` before sending.

Find items by what the device has, not by the line number:

| What changed | How to find it |
|---|---|
| A moved item | By its old or new path: `uptime` or `health.uptime` |
| A replaced [[method]] | By its name: `configure` or `set_rate` |
| A changed [[stream]] item | By its shape: a `Batch` has `temps`, a `Sample` has `temp` |
| An enum variant | Among the type's variants |

`dev.wire` in Python and `DeviceApiInfo::user_api_wire` give the line where needed. A [[point]] reads through its
field `coord`, a quantity from the [[origin]], until these clients read points as such (CLT-65).

## Retiring a line

A line ends when no device runs it any more. `ww api line retire` takes its root out of the crate:

```sh
ww api line retire thermo_api wire_v1
```

- The root moves to `retired_roots` with its last [[wire version]]. Its module stays behind the feature
  `retired_wire_v1`, or `--delete` removes the file.
- Removing a root is a breaking crate bump, the bench's 4.0.0. `ww api save` records it in
  `thermo_api_4_0_0.wire_v1.Thermo@w1.2.removed` beside the line's kept [[snapshots]], so it isn't asked again.
- `ww api check` checks the remaining roots. A `common` type stays while a line uses it.
- A host that still meets the line's devices turns the feature on, and codegen takes the wire version from
  `retired_roots`:

    ```toml
    thermo_api = { workspace = true, features = ["retired_wire_v1"] }
    ```

  The bench does, so line 1 stays tested, and its checker test compares the root with the line's last snapshot.

## Testing every line

`tests/thermo/tests/lines.rs` runs one scenario through `Thermo` against simulated firmware of each line: every
operation behaves the same or names what the line lacks. The firmware, `tests/thermo_devices`, is built from the
[[API crate]]'s roots, so the [[dynamic client]] and Python tests use it too, behind a `ww` [[hub]].

- Simulate each line's first revision too (w1.0 and w2.0) to see `#[since]` items refused. A [[server]] builds at its
  root's current revision, so the bench keeps the published 2.0.0 in `tests/thermo_api_old`. A device built from the
  current crate with an older [[wire version]] is refused (CLT-61). Building a server at an earlier revision is SRV-58.
- That crate sits outside the workspace, which can't hold two packages of one name. Name the current one
  `-p thermo_api@4.0.0`, and build the old one through the host's workspace: its own `Cargo.lock` may lock
  `exact_units` elsewhere, and the checker then reports `ww_indication` as changed.
- An [[observed]] `get_set` [[property]] reports a host's write by itself. Changes by the firmware still need
  `mark_changed_<name>`.
- Devices of a newer line (4) and an older one (0, the [[design line]]) test the refusal.
- The checker test compares each line's root with the previous line's, each root with its first [[snapshot]], and
  the retired root with its last. The crate's `tests/evolution.rs` checks the [[crate version]] per root.

## Cost

Measured on the bench with three lines (10 Nov 2026):

- **Build time and size are no reason to drop a line.** A line adds 650 to 720 lines of generated [[client]] code.
  It adds 125 KiB to a stripped release binary of 10 megabytes. The driver rebuilds in about 1.1 s (dev) or 1.6 s
  (release). The [[API crate]] builds in no time.
- **Sharing a [[sub-trait]] pays.** One shared `ww_indication` client cut the generated code by 15%, from 2,575
  lines to 2,193. The binary shrank by 113 KiB.
- **The hand-written part grows.** The driver has 699 lines: 245 shared, 76 for `common` and 105 to 155 per line.
  With five crates and no `common`, the driver had 764 lines.
