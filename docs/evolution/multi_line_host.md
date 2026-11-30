---
level: advanced
---

# Several wire lines

A wire break starts a new [[wire line]]: a `w2.0` device and a `w1.2` host refuse each other in link setup. Firmware
in the field doesn't update all at once, so a host application often has to talk to devices of several lines for a
while. Generated clients are static, one per line, so the host bundles one client per line and picks one when it
connects. This chapter shows how, on the temperature logger: one host driver, `Thermo` in [`tests/thermo/src/lib.rs`],
runs the same code against firmware of any of its three lines. Scripts and tools without generated code are covered
[at the end](#scripts-and-tools-without-generated-code).

The shape in short:

1. One API crate holds every line still in use, one root per module, and what several lines share in a module of
   its own.
2. The host has a module per line, with its generated client and its conversions into the driver's own types.
3. A **facade**, an enum over the line clients, hides which line the device is on.
4. The connection speaks every line the driver knows. Link setup takes the device on whichever line it is, and the
   facade picks the matching client. A reconnect picks the client again, so a firmware update onto another line
   doesn't end the session.

## The temperature logger's lines

The logger went through three lines and seven released crate versions. The figure is drawn from the names of its
snapshot files, a column per crate version and a row per line:

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/thermo/wire_lines.svg"
<figcaption>Each cell is the wire version that a crate version speaks on a line. A blue cell starts a new line or
revision; a dashed one records that the line was retired.</figcaption>
</figure>

In words: 1.0.0 was the first release, line 1 at w1.0. 2.0.0 started line 2 at w2.0 beside it. 2.1.0 and 2.2.0 gave
line 1 `calibrate` (w1.1) and `uptime` (w1.2), and 2.3.0 gave line 2 `self_test` (w2.1). 3.0.0 started line 3 at
w3.0, and 4.0.0 retired line 1. Before 1.0.0, the API lived on the [design line](versions.md#w0-the-design-line);
this history keeps no snapshot of that time.

## Several lines in one crate

Rather than a crate per line, one API crate holds every line still in use. Each line is a module with its own
`#[ww_api_root]`, and the types and traits that several lines use unchanged sit in a module of their own:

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

Each root's wire version is an entry of the `roots` table in [`tests/thermo_api/Cargo.toml`], by its module path. A
retired line moves to `retired_roots`:

```toml
--8<-- "tests/thermo_api/Cargo.toml:roots"
```

A line's module takes what it shares from `common` with a `use`, as any Rust module does. Line 2's root, in
[`tests/thermo_api/src/wire_v2.rs`], starts like this:

```rust
--8<-- "tests/thermo_api/src/wire_v2.rs:use_common"
```

A few rules follow from this layout:

* A shared type is one Rust type on every line, so a host of several lines converts nothing between them.
* A type goes into `common` once more than one line uses it unchanged, not only when every line does. When line 2 is
  retired, line 3 must not lose what it took from line 2's module.
* The crate version is for Rust code only, so one crate version serves firmware of every line it holds. At 3.0.0,
  one crate served firmware of w1.2, w2.1 and w3.0.
* An item of a shared type was added in a revision of each line it is on: `#[since = "w1.2, w2.1"]` names one revision
  per line, and each root takes its own line's.
* Every root needs an entry once the table exists. A crate-level `wire = ..` stays for a crate with one root.
* Two traits of one name in one root's tree are refused, since the API model names a trait by crate and name.

`ww api line new` adds a line to such a crate, and `ww api line retire` removes one.
[Checking every commit](checking_every_commit.md#a-crate-with-several-roots) shows how the checker treats the roots,
and [Snapshots](snapshots.md#file-names) how their files are named.

An API that started with one root at the crate root moves into this layout when its second line comes, without
touching the wire. The logger did so in 2.0.0, when line 1 moved into `wire_v1` beside the new `wire_v2`. Keep the old
snapshots in `api_snapshots/`: each root is compared with the last snapshot of its line. The move changes every Rust
path, so it is a breaking crate bump, which the checker doesn't ask for yet (EVO-54).

## A module per line

The host takes the crate once and names each root by its module path. Line 2's module, in
[`tests/thermo/src/v2.rs`], generates its client like this:

```rust
--8<-- "tests/thermo/src/v2.rs:facade_line"
```

`facade_line!` emits the line's `pub struct Client` and its `ww_codegen!` call; more `ww_codegen!` options go after
a comma, such as `sub_levels` ([shared sub-traits](#shared-sub-traits)). With several roots in the crate, a bare
`Thermo` or no name at all is an error that lists them. `ww api scaffold thermo_api --root wire_v2::Thermo` prints
the firmware side.

Adding a line is one more root in the API crate, one more module in the host and one more variant of the facade enum.
When the new line holds a value more finely or in a wider type than the driver's types do, the driver's type follows
the new line, and the older lines' modules convert into it exactly. Line 3's `uptime` went from whole seconds in a
`u32` to milliseconds in a `u64`, so the driver keeps milliseconds.

## The driver's own types

The application should not see three `Sample` types. The driver has its own types (`model.rs`), shaped like the
newest line, and each line converts to and from them.

- Types from shared crates are the same Rust type in every line, as long as the lines take one version of that
  crate. All of `ww_si` (`Fixed`, `Point`, `Seq`, `IndexFrom1`) is in this group, so most fields are copied as they
  are:

    ```rust
    pub type Temp = Point<Celsius, Fixed<Kelvin, Milli, i32>>;
    pub type Rate = Fixed<Hertz, One, u16, Range<1, 1000>>;
    ```

- The API crate's `common` types are one Rust type for every line that uses them, so one conversion serves all of
  them (`tests/thermo/src/common.rs`); a `From<DeviceError<RateError>>` can only exist once anyway. Only what a line
  defines itself (line 1's `Sample` and `Mode`) is converted in that line's module.
- An evolvable enum read from the device has an `Unknown(u32)` variant for variants newer than the client. The
  conversion maps it to an error of the driver (`Error::UnknownVariant`).
- What an older line has and the newest one dropped stays in the model and is marked as such: `Mode::Triggered` is
  line 1 only, and lines 2 and 3 answer it with `Error::Unsupported`.

A change of scale or storage is a conversion through `exact_units`. `to()` returns `None` when the value has no exact
form, so a value line 1 can't take is refused before anything is sent, never rounded:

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

The driver's type is an enum over the line clients, `match`ed per operation. Everything is enum dispatch: each arm
is a statically known call, with no trait object, no boxed future and nothing hidden to step through in a debugger.
`wire_weaver_client::facade!` (CLT-64) writes it from the operations, listed once with their docs. It is async
only: each line's client is the async `std_client`.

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

- the enum, the facade itself, with one method per operation returning `Result<T, Error>`;
- the module `line` with a trait per line, named after its variant (`line::V3`), one associated function per
  operation, which the line implements for its client;
- for each `stream` and `sink` operation an enum of its own over the lines' receivers or senders (`Samples { V3(..),
  V2(..), V1(..) }`), with `async fn recv()` or `async fn send(item)` that `match`es the same way;
- `cmd()`, `wire()`, `Thermo::config(..)` and `WwClient`, with every line's `speaks` and a `try_from_cmd` that picks
  the variant of the device's line (see [below](#connecting-once-on-either-line)).

Each line writes its functions with the client as `c`, with only that line's generated types in scope:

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

The trait's functions take no `self`, so `c.read_once()` is always the generated method, even where it has the
operation's name.

- Every line writes every operation, and the compiler checks it: a line that forgets one doesn't build
  (`not all trait items implemented, missing: samples`).
- An operation a line can't have is named for that line in `#[unsupported(V1, V2, needs = "..")]`, after or before
  its docs. Only the lines named there get a default, which answers `wire_weaver_client::facade::Unsupported`: the
  operation's name, the device's wire version and `needs` (optional, else "another line"). The driver's error takes
  it with `From`; line 1 writes no `self_test`. For a stream or a sink such a line still names its receiver,
  `type Samples = Lacking;`.
- An emulation is written by hand, and its doc comment says what differs. Line 1 has no `configure`, so its
  function makes two calls, rate first so a refused rate leaves the mode alone. That is not atomic: if atomicity
  matters, the API needs an atomic method.
- A stream, an observed property or a sink is a different type on each line, so each line names its receiver or
  sender as an associated type: a line's `Stream<A>`, `Observer<U, A>` or `Sink<A>` with its conversion, a plain
  `fn`, in one of `wire_weaver_client::facade`'s adapters (`StreamOf`, `SplitStreamOf` for a batch given item by
  item, `ObserverOf`, `SinkOf`), or a type of its own implementing `Receives` or `Sends`.
- Errors of each line fold into the driver's one `Error`. A call to an item newer than the device's revision is
  refused by the generated client before it is sent (`Error::OlderProtocol`, see [`#[since]`](versions.md#since-what-an-older-device-has)); the
  driver turns that into `Error::Unsupported`, which names the operation.
- A variant holds the line's whole client: `match` on the facade reaches what only one line has.
- A mistake in the operations (`&mut self`, a generic operation, a plain `fn`, a line in `#[unsupported]` the enum
  doesn't have) is a compile error naming the operation and what is wrong.

## Connecting once, on either line

Link setup refuses a device on any line but the client's own, so a facade must tell it every line it speaks.
`ClientConfig::speaks` adds a line from a generated client's `client_line()`. Link setup then takes a device on any
of them, sends that line's client version and gives the `Commander` that line's introspection data. The facade picks
its client in `WwClient::try_from_cmd` by the line the device reported (CLT-62). `facade!` writes both:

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

Link setup already refused any other line, so the `Err` is a bug in the facade's own set of clients, not something
to reach through the device: `try_from_cmd` says so rather than `unreachable!`, and the connect call that reaches it
fails cleanly.

A single-line client (one `impl WwClient` per generated client, never a facade) implements `try_from_cmd` too,
answering `Ok` unconditionally (`Ok(Self { cmd })`): `try_from_cmd` is the one method every `WwClient` provides,
`from_cmd`'s default panics on its `Err` and is sound to call only where that can't happen, as here.

A device on a line the driver doesn't know (one newer than all of them) is refused in link setup with
`Error::IncompatibleDeviceProtocol`, which names every line the host speaks and says to update the host. Two clients
of one line, or a line of another API, are refused when connecting.

## Reconnecting onto another line

A device can leave its line behind: a DFU flashes new firmware while the host program keeps running. After
`disconnect().keep_streams()` or a lost link, `Thermo::reconnect()` (CLT-63, `facade!`'s own method, built on
`Commander::reconnect_as::<Thermo>()`) picks the client of whichever line the device is on now, the same way
`try_from_cmd` did at the first connect — link setup refuses any line the connection doesn't speak, so this only
ever sees a line the facade already has a client of.

```rust
let t = Thermo::config(|c| c.usb().serial_eq(serial)).connect().await?;
// .. the link goes (a DFU), or t.cmd().disconnect().keep_streams().await? first
let t = t.reconnect().await?; // may now be a different variant than before
```

- On the **same line**, this resumes streams, sinks and observers exactly like the plain `Commander::reconnect`
  (CLT-36, CLT-40) and returns an equivalent `Thermo`; another revision of the line's API is learned again first, and
  what no longer holds on it ends ([CLT-81](../transport/keep_trying.md#another-revision-of-the-devices-api)).
- On **another line** this facade also speaks, old streams, sinks and observers end instead of resuming: their
  resource paths assumed the old line's API, so nothing of that handle still applies. Use what `reconnect()`
  returns from here on, not the value it was called on — its calls still assume the old line.
- A single-line client (no facade) never reaches a line change here: its connection speaks one line, so link setup
  itself refuses a device on any other one before a reconnect gets this far.
- Calling the plain `Commander::reconnect()` (no `T`, so it can't pick a client) on a connection whose device came
  back on another line fails instead, with the new `Error::ReconnectedOnAnotherLine`, naming both wire lines; the
  hub-supervised reconnect (CLT-40) gives up the same way, since it has no `T` either.

Test `tests/thermo` `lines::reconnect_after_a_dfu_to_another_line`.

## Shared sub-traits

A sub-trait every line uses unchanged, a `ww_stdlib` one (`ww_indication::Indication`, the status LED; the bench
has a stand-in of it, `common::Indication`) or one of the API crate's own (`common::Channel`), would get a client of its own in each line's generated client: one Rust
type per line for the same trait, and the driver forwards every call per line. Generate its client once instead,
with `client = "sub_level"`, and let each line's client return it (CLT-68, `tests/shared_sub_level`; `Thermo`'s
`indication()` is one `match` returning it from any line):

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

* `client = "sub_level"` generates the struct itself (`IndicationClient<'i>`, named by the plain identifier after
  `for`), with the trait's methods, its nested levels and its types, in a module beside it.
* Each `sub_levels` entry names a trait by its crate and module path and the shared client for it. Wherever that
  line's tree has the trait, flat or as an array, at any depth, the accessor (`indication()`, `probe().channel()`,
  `aux(i)`) returns the shared client and no per-line client is generated for it. Code over the trait is written
  once: `async fn blink(i: IndicationClient<'_>)` takes it from any line.
* Under a resource array (`aux[i]`) the accessor returns the same `ChannelClient<'_>`: an element of an array is
  observed by its own path ([API-63](../advanced/observe_arrays.md)), so the observe methods are
  the same everywhere.
* The calls go by path, as every other call of the line: nothing changes on the device, and global trait paths are
  not needed. A `trait_client` can't take `sub_levels`, its paths start at its own trait.
* A `const` assert in each accessor checks that the line has the trait the shared client was generated from: the
  trait's signature, with docs and `#[since]` left out. It fails to compile when the API crate takes another version
  of the trait than the driver does (two versions of `ww_indication`), and the message says to generate a client per
  line for it, which is then right: the trait really differs.
* `#[since]` still works per line. Loaded on its own, a shared trait has no line, so its `#[since = "w1.1, w2.1"]`
  means nothing to the shared client; its calls go through the line client's `Commander`, which checks each call's
  path against that line's own API, `#[since]` included. A `w1.0` device refuses `reset` with
  `Error::OlderProtocol` naming `w1.1`, a `w2.0` device naming `w2.1`.

A `client = "trait_client"` of the trait reaches it by its global path instead, wherever the device has it. That
needs the device to resolve global paths, which costs it memory and some CPU and is the device's choice, so a
driver of several lines reaches its sub-traits by path, through the shared client.

## Scripts and tools without generated code

A script, `ww` or a test bench usually has no generated client at all: the dynamic client
(`wire_weaver_client::DynClient`) and Python read the API from the device's own introspection data, so one script
talks to every line with no client per line. `tests/thermo/tests/dynamic.rs` and
`wire_weaver_wheel/tests/test_thermo_lines.py` (vhrdtech/ww_tools) run the bench's scenario this way.

- **Values in another scale or storage need no code.** A `Fixed` is read as a quantity with its unit and scale
  (`DynQuantity`, `ww.Quantity`), so 21.5 °C reads the same from 0.01 K in an `i16` and 0.001 K in an `i32`. A
  quantity written into a line's type converts exactly or is refused before anything is sent: `ww.Quantity("1.5",
  "Ratio")` into a gain of whole steps, or 0.001 K into 0.01 K steps, raises `ValueError` naming the type. Write
  quantities (`ww.Quantity("0.25 K")`, `DynQuantity::to_value`), not stored numbers, which differ per line.
- **Look items up by what the device has, not by its line number.** A moved item is found at its old or new path
  (`uptime` or `health.uptime`), a replaced method by its name (`configure` or `set_rate`), a changed stream item by
  its shape (a `Batch` has `temps`, a `Sample` has `temp`), an enum variant in the type's variants. `dev.wire` (Python)
  and `DeviceApiInfo::user_api_wire` give the line when a choice really depends on it.
- A `Point` (`Point<Celsius, Fixed<Kelvin, ..>>`) is read through its one field, `coord`, a quantity from the
  origin: the dynamic client and Python don't read a point as such yet (CLT-65).

## Retiring a line

A line's end comes when no device runs it any more. `ww api line retire` (TOOL-33) takes its root out of the crate:

```sh
ww api line retire thermo_api wire_v1
```

- The root leaves `[package.metadata.wire_weaver.roots]` and its last wire version goes to
  `[package.metadata.wire_weaver.retired_roots]`. Its module stays in the source behind a feature nothing enables,
  `#[cfg(feature = "retired_wire_v1")] pub mod wire_v1;`; with `--delete` the file goes instead.
- Removing a root is a breaking crate bump, made in `Cargo.toml` (the bench's 3.0.0 to 4.0.0). `ww api save` then
  records the removal next to the line's last snapshot, `thermo_api_4_0_0.wire_v1.Thermo@w1.2.removed`, so a later
  version isn't asked for the bump again. The line's snapshots stay as its history.
- `ww api check` checks the remaining roots only. A type in `common` stays while another line uses it; what only the
  retired line used goes with its module.
- A host that still meets the last devices of the line turns the feature on, and codegen takes the root's wire
  version from `retired_roots`:

    ```toml
    thermo_api = { workspace = true, features = ["retired_wire_v1"] }
    ```

  The bench's driver and simulated firmware do, so the host side of line 1 stays tested. Its checker test loads the
  retired root by name and compares it with the line's last snapshot: the kept module is still what devices run.

## Testing every line

`tests/thermo/tests/lines.rs` runs one scenario against simulated firmware of each line through the same `Thermo`
and checks that every operation behaves the same, or fails with an error naming what the device's line lacks. The
simulated firmware is a crate of its own, `tests/thermo_devices`, built from the API crate's roots, so the dynamic
client's test and Python's (`thermo_pytest_devices` hosts every line behind a ww hub) use the same devices.

- Simulate the first revision of each line too (here w1.0 and w2.0), to see `#[since]` items refused. A server is
  always built at its root's revision, so such firmware comes from the API crate as it was then: the bench keeps
  the published crate of its lines' first revisions in `tests/thermo_api_old`, outside the workspace (a workspace
  can't hold two packages of one name), as old firmware still in the field: `thermo_api` 2.0.0, at w1.0 and w2.0.
  A device built from the current crate claiming an older wire is refused (CLT-61). Building a server at an earlier
  revision of its root is SRV-58.
- Old crates of the same name make `-p thermo_api` ambiguous for Cargo: name the current one with its version,
  `-p thermo_api@4.0.0`.
- An observed `get_set` property reports a host's write by itself: the generated code marks it changed after the
  setter returns `SetResult::Set` (SRV-57). Changes the firmware makes on its own still need `mark_changed_<name>`.
- A device of a line the driver has no client of checks the refusal and its message: a newer line (4) and an older
  one (0, the design line).
- The checker test compares the roots with each other (line 2 against line 1, line 3 against line 2: each a new
  line), each line's root with the snapshot of its first revision (a new revision), and the retired root with its
  last snapshot. The crate version is the API crate's own `tests/evolution.rs`, per root.
- Build and check an old API crate kept outside the workspace through the host's workspace, never on its own: a
  `cargo check` inside it writes its own `Cargo.lock`, which may lock `exact_units` at another commit. The checker
  then loads `ww_si` types from two revisions and reports a shared trait (`ww_indication`) as changed.

## Cost

Measured on the bench, three lines, on one PC in one session (10 Nov 2026):

- **Build time and size are no reason to drop a line.** An extra line adds about 650 to 720 lines of generated
  client code and about 125 KiB to a stripped release binary of about 10 MB that already carries tokio and the client
  runtime. A rebuild of the driver crate takes about 1.1 s (dev) and 1.6 s (release) with all three lines. The API
  crate itself builds in no time, as `#[ww_api_root]` and `#[ww_trait]` expand to nothing.
- **Shared sub-traits cost one client.** With `ww_indication` through one shared client instead of one per line,
  the generated code is 15% shorter (2,193 lines instead of 2,575) and the binary 113 KiB smaller.
- **The hand-written part is what grows.** The driver is 699 lines for three lines: 245 shared by every line
  (facade, errors, model), 76 converting the `common` types once, and 105 to 155 per line, most of it the bodies of
  the operations. A line that shares more with the others (lines 2 and 3) is cheaper; one with its own types and
  emulations (line 1) is the most. With five crates and no `common` it was 764 lines, and 1,074 with a hand-written
  boxed facade before `facade!`.
