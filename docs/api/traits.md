---
level: advanced
---

# Traits in depth

[Channels](../basic/channels.md) groups the thermometer's inputs into a [[sub-trait]] served as an [[array]]. This page
covers the rest. It shows traits from other crates, traits a firmware leaves out, attributes for evolution, and the
trait that rustdoc shows.

A trait is a block of an API: a set of [[methods]], [[properties]], [[streams]] and nested traits. The API root itself is one
(`#[ww_api_root]`), and `ww_impl!(name: Trait)` puts another trait into it, once or as an array. A trait from the
same file groups related items. A trait from another crate reuses an API that many devices share. Examples are a GPIO
bank and a firmware updater from the [[standard library]] ([overview](../std_library/overview.md)).

```rust
#[ww_api_root]
trait MyDevice {
    ww_impl!(motor: MotorControl);   // a trait from this crate
    ww_impl!(gpio[]: ww_gpio::Bank); // an array of a trait from another crate
}
```

You write WireWeaver traits in Rust syntax, but you don't implement them like Rust traits. `ww_codegen!` reads the
trait from its source file and generates the [[server]]'s dispatch and the [[client]]'s functions. `#[ww_trait]` leaves
a Rust trait of the same name in place. It only describes the API, so that `cargo doc` and docs.rs show it, see
[In rustdoc](#in-rustdoc) below.

## Grouping items

A trait defined in the same file as the API root groups related items:

```rust
#[ww_trait]
trait MyDevice {
    ww_impl!(motor_control: MotorControl);
    ww_impl!(led_control: LedControl);
}

#[ww_trait]
trait MotorControl {
    #[effect(actuate)]
    fn turn_on();
    #[effect(actuate)]
    fn turn_off();
}

#[ww_trait]
trait LedControl {
    #[effect(actuate)]
    fn led_on();
    #[effect(actuate)]
    fn set_brightness(value: f32);
}
```

On the [[server]], [[handlers]] of nested items carry the trait item's name as a prefix (`motor_control_turn_on`). The
generated [[client]] reaches them through it (`device.motor_control().turn_on()`). On the wire, each level adds one
index to an item's [[resource]] path ([Resources addressing](../nomicon/addressing_paths.md)), so there are 4 paths
here:

1. [0, 0] - `turn_on`
2. [0, 1] - `turn_off`
3. [1, 0] - `led_on`
4. [1, 1] - `set_brightness`

When every byte counts, keep the tree shallow and put the most used items first: indices `0..=7` take 4 bits on the
wire.

## Optional trait attachments

A `ww_impl!` marked `#[optional]` (or `#[optional(group)]`) is a block that some builds of a firmware leave out, such
as one behind a Cargo feature. A [[server]] leaves it out with `ww_codegen!(.., omit = ["diag"])` or
`omit_if(not(feature = "pin-diag")) = ["diag"]`. You then write no [[handlers]] for it. [[Clients]] see in the
device's [[introspection]] data that it is left out, instead of getting `Unimplemented` from every item. See
[Optional items](optional_items.md#optional-traits).

```rust
#[ww_api_root]
trait Board {
    #[optional]
    ww_impl!(diag: ww_pin_diag::PinDiag);
}
```

## Reusing traits from other crates

A trait published in a crate is defined once, and many devices implement it. The [[standard library]] holds such
traits: GPIO banks, I2C, UART, firmware updates, logs, counters, board info, memory access, CAN and more
([overview](../std_library/overview.md)). A device API puts such a trait in with `ww_impl!` and the trait's
path. The crate that provides it (`ww_gpio` here) is a normal Cargo dependency of the [[API crate]], as in ww_stdlib's
`examples/all_gpio_api`:

```rust
#[ww_api_root]
pub trait AllGpioApi {
    ww_impl!(port[]: ww_gpio::Bank);
    // and device specific items next to the common ones
}
```

The dependency can be a path, git or crates.io one (`ww_gpio = { git = ".." }`, `ww_gpio = "0.2"`). The macros
read the trait's source where Cargo put it:

- A path dependency is read in place.
- A git or crates.io dependency is read in Cargo's own copy under `CARGO_HOME` (`git/checkouts/`, `registry/src/`).
  The macros take the exact version that the built crate's `Cargo.lock` pins.

Cargo fetches the dependencies before it compiles anything, so a build needs no extra step. A tool that reads an API
crate that was never built (`ww api ...`) asks for `cargo fetch` first.

An API crate that Cargo fetched itself has only its publisher's `Cargo.lock` at hand. One your project depends on is
such a crate, and so is a docs.rs build. Its crates.io
dependencies are then read at the newest matching version Cargo has. A tool or test run in a workspace follows the
workspace's `Cargo.lock`, not the one in the crate's checkout. `ww api check` and the [[evolution checker]] are such
tools.

Host code written for `ww_gpio::Bank` then works with any device that has a bank somewhere in its API. The device,
the path and the [[transport]] don't matter: see [Trait attachments](../nomicon/attachments.md). A host can also call a trait
by its crate's name and version instead of its path, on a device whose API it doesn't know. It can, for example,
reboot any device into its updater: see [global trait addressing](../nomicon/addressing_global_full.md).

### Reading source from a build script

A build script cannot read a dependency's source. Cargo does not tell a build script which `Cargo.lock` the build
uses, and it may run the script before it compiles the package's dependencies. When the package is a git dependency
of another workspace, the lock in its checkout pins other commits than the build does. A walk that guessed would
read the wrong source, or fail on a checkout that Cargo never fetched.

So in a build script, the crate walker reads only the script's own package. A walk that would leave it fails with a
typed error, `ww_snapshots::rustc::LeavesBuildScript`, that names the macro to use instead. That holds for a
dependency's source (`wire_weaver_core::load_dep`, `dependency_dir`, a type from another crate) and for reading a lock
(`ww_snapshots::cargo::CargoSources`). The macros run inside rustc, which knows the crates Cargo compiled:

- `ww_codegen!` generates an API's code from a dependency.
- `ww_api::source_bundle!()` embeds a crate's bundle with the definitions of other crates in-line (see
  [Snapshots](../evolution/snapshots.md#embedding-a-bundle-made-from-the-source)).
- `ww_api::snapshot_set!()` embeds the snapshots of the crates in the lock (see
  [Snapshots](../evolution/snapshots.md#embedding-snapshots-in-an-application)).

A build script that walks a crate whose types are all its own still works, for example to pass the bundle to
`wire_weaver_core::gen_server`.

## Resource attributes for evolution

Two attributes on a [[resource]] tell the [[evolution checker]] and [[clients]] where it comes from:

* `#[since = "w2.4"]` names the wire revision that added it. A host refuses to call it on a device of an older
  revision, before sending anything ([`#[since]`](../evolution/versions.md#since-what-an-older-device-has)).
* `#[moved_from(w2.1, Thermo::self_test)]` names the place it had on an earlier line, as `Trait::resource`. It marks
  a resource that moved across a line break: into a sub-level, another trait, or under another name. The checker
  verifies that it is the same resource, and reports a move instead of a removal and an addition. A resource that
  moved over several breaks keeps one attribute per earlier line.

```rust
#[ww_trait]
pub trait Health {
    /// Added on line 3.
    #[since = "w3.0"]
    property!(ro uptime: Millis<u64>);
    /// `self_test` of the root on line 2, `check` on line 1.
    #[moved_from(w2.1, Thermo::self_test)]
    #[moved_from(w1.0, Thermo::check)]
    #[effect(read)]
    fn self_test() -> Result<(), SelfTestError>;
}
```

Within a line a resource can't move, as its position is its id. [Moving a resource to another
place](../evolution/rules_api.md#moving-a-resource-across-a-line-break) has the rules.

Structs, enums and unit markers take `#[moved_from(old_crate::path::Name)]` too, naming the crate and path a type had
before it moved or was renamed ([Moving or renaming a type](../evolution/rules_api.md#moving-or-renaming-a-type)).

An enum takes `#[full_enum("reason")]` when every number of its `ww_repr` is given out on purpose. The checker then
doesn't warn that the enum can't get another variant ([The last number of an
enum](../evolution/rules.md#the-last-number-of-an-enum)). The attribute changes neither the Rust type nor its bytes. It
doesn't compile without a reason or on anything but an enum.

## The device's short name

An application that lists devices of one product names them with a short word and a number: `pw0` and `pw1` for two
Portwright boards. The API root declares that word, the device's short name, so every host uses the same one:

```rust
--8<-- "tests/short_name_api/src/lib.rs:root"
```

A short name has 1 to 16 characters. It uses lower-case letters and digits only and starts with a letter, so `pw0`
reads as the name and a number. A name such as `p-w`, `pw_2`, or `PW` is a compile error. The short name is optional,
and an application without one falls back to the product's name.

A [[client]] reads the short name from the device's introspection data (`ApiBundle::short_name`). A USB device also
carries it in its API id, so a host knows it before opening the device ([The device's identity in
strings](../advanced/usb_inside.md#the-devices-identity-in-strings)). The hub's device list passes it on in
`DeviceEntry::short_name`. The short name is not part of the wire, and declaring, changing, or removing it is
compatible.

## In rustdoc

`#[ww_trait]` and `#[ww_api_root]` turn the trait into a Rust trait of the same name and visibility. It holds every
resource and its doc comment, so an [[API crate]]'s documentation on docs.rs or from `cargo doc` shows the whole API.
[[Methods]] keep their signature. The other [[resources]] become functions that return a marker type from
`ww_api::api_doc`:

```rust
pub trait Uart {
    fn rx<'i>() -> Stream<RxChunk<'i>>;               // stream!(rx: RxChunk<'i>);
    fn tx() -> Sink<[u8]>;                            // sink!(tx: [u8]);
    fn configure(config: UartConfig) -> Result<UartConfig, Error>;
}
pub trait Bank {
    fn pin(index: UNib32) -> impl Pin;                // ww_impl!(pin[]: Pin);
}
pub trait Pin {
    fn pull() -> Property<Pull, Error>;               // property!(rw pull: Pull, Error);
}
```

The macro adds the access mode, [[array]] index, flow control, `#[since]` and `#[moved_from]` as the last paragraph of
each resource's docs. `reserved!` doesn't show up. Nothing implements the trait, since `ww_codegen!` generates the
[[handlers]] (see [server side](methods.md#server-side)). Docs can still link to it (`[Uart]`, `[Uart::rx]`).

Because it is a real trait, the compiler checks it in the API crate. Every type must be valid Rust, with lifetimes
written out: `RefVec<'i, &'i str>`, not `RefVec<'i, str>`. A trait used from another crate through `ww_impl!` must
be `pub`.

## Where to go next

- [Arrays](arrays.md), the next page, serves a trait or a [[property]] once per index.
- [Trait attachments](../nomicon/attachments.md) shows host code for a reusable trait on any device.
