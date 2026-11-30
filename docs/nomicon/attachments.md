---
level: nomicon
---

# Trait attachments

Host code written for a reusable trait, such as a `ww_gpio::Bank` or a `ww_dfu::BootControl`, should not depend on
the device. It should not need to know which device it talks to, where the trait sits there, or how the device is
connected. An [[attachment]] is
what such code takes instead of a device.

## What an attachment holds

Every generated [[client]] struct has an `.attachment()` [[method]], at every level of the API tree. That is the root
struct, and the struct returned for a nested or array trait, whether the trait is global or project-local. It returns a
`wire_weaver_client::Attachment`, a self-contained handle that bundles:

- the `Commander`, already pointing at that exact [[resource]] path on that exact device;
- the source crate's name and version, and the trait's name, of whatever trait lives there.

Because it carries this identity, an [[attachment]] can go to code that has never heard of the device or of its
top-level [[API trait]]. That code needs to know only the global trait underneath.

## Using one

The reference for the pattern is `examples/all_gpio` in ww_stdlib. `device.port(0)` exists only because that device's
API declares `ww_impl!(port[]: ww_gpio::Bank)`: it is generated code of that API. `.attachment()` erases that
specificity:

```rust title="sketch: ww_stdlib examples/all_gpio/examples/high_level.rs"
let device = AllGpio::new().connect_blocking()?;

// the attachment point of a global trait
let attachment = device.port(0).attachment();
// a hand-written driver with better ergonomics than generated code
let mut bank = BankBlocking::new(attachment)?;

let bank_name = bank.name()?;
let mut pins = bank.all_pins()?;
for pin in &mut pins {
    println!("{}{}: {:?}", bank_name, pin.index(), pin.mode()?);
}
```

`BankBlocking::new` never sees `AllGpio` or `AllGpioApi`. It checks `trait_name()` and `source_crate()` of the
[[attachment]] and returns `Error::IncompatibleTrait` when they don't match. That runtime check makes it safe to accept an
attachment from the API of any device.

## The driver's side

The `ww_gpio_hl` crate of ww_stdlib is the model of a driver on top of generated code:

- `src/ww.rs` has small wrapper structs, `BankClient` and `GpioClient`, and calls `ww_impl!` on `ww_gpio::Bank` and
  `ww_gpio::Pin` with `client = "trait_client"`. The generated code depends on `ww_gpio` only, so it is written once
  and serves every device with a compatible bank.
- `src/blocking.rs` builds ergonomic, stateful types on it, such as `BankBlocking` and `PushPullOutputBlocking`, each
  constructed straight from an `Attachment`.
- `src/promise.rs` does the same for immediate-mode UIs. `src/asynchronous.rs` is an empty stub.

One `ww_gpio_hl` dependency drives the GPIO bank of any device, whatever its top-level trait is called, as long as it
implements `ww_gpio::Bank` somewhere in its tree. Reaching it takes one `.attachment()` call.
