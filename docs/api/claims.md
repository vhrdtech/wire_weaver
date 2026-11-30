---
level: advanced
---

# Claims, pins and labels

Several programs can share one device through the [[hub]], which holds the devices of a user and serves every [[client]]. Most of the time that is what you want: a GUI shows a bus while a script sends frames on it. Sometimes one program needs a [[resource]] to itself for a while, such as a test sequence that reconfigures a bus or a firmware update.

The example is the bench supply. A script that sets up a test drives an output channel, and no other script should change its limits or switch it meanwhile. The API marks the channels as claimable and names them for a person:

```rust
--8<-- "examples/bench_supply_api/src/lib.rs:claim"
```

A program that wants a channel *[[claims]]* it through the hub. Until the program releases the claim, the hub refuses other programs' calls and [[property]] writes at or under that path. It answers them with `CommonError::InUse`, naming who holds the claim, before they reach the device. [Claims on resources](../advanced/hub_claims.md) describes the hub's `claims` API.

## Claim modes

What a [[claim]] takes depends on the mode the API gives the [[resource]]:

| Attribute | Claims | Others' calls and writes | Others' reads, streams, observing |
|---|---|---|---|
| `#[claim]`, `#[claim(exclusive)]` | one client at a time | refused | open |
| `#[claim(shared)]` | several clients together (tools that cooperate on a bus); an exclusive claim of it or an overlapping resource is refused until the last one lets go | refused for clients without a claim | open |
| `#[claim(observe)]` | one client at a time | refused | refused too: for a resource where reading has an effect (a FIFO that a read empties, a capture another client would restart) |

- On a trait definition, after `#[ww_trait]`, every `ww_impl!` of that trait anywhere in an API is claimable in that
  mode. The macros read it from the source like the rest of the trait. The [[standard library]] marks its bus and pin
  traits this way, all `exclusive`. They are `ww_can_bus` (`Can`, `CanGroup`, `CanTimeTriggered`, `CanXl`), `ww_uart::Uart`,
  `ww_i2c::I2c`, `ww_spi::Spi`, `ww_gpio::Bank`, `ww_dfu` (`BootControl`, `Stage`, `StageBulk`) and
  `ww_pin_diag::PinDiag`.
- On a `ww_impl!`, that one place is claimable in that mode, whatever its trait says. For an [[array]]
  (`ww_impl!(port[]: ..)`) each element is claimed on its own (`port[2]`).
- The root of a device is always claimable, exclusively: claiming it takes the whole device (a firmware update
  does).
- Claims nest along the path: a claim on `can` conflicts with one on `can.interface[0]` held by another program.
- [[Methods]], [[properties]], [[streams]] and consts can't be marked, because a claim is on a resource. Put the
  attribute on the `ww_impl!`, or the trait, they belong to.

A program connected to a device directly, without the [[hub]], holds the whole device anyway, so claims only matter through the hub.

## `#[shares(..)]`: pins and peripherals a resource uses

Two [[resources]] can be different paths in the API and still use the same hardware. A UART's pins are also pins of a
GPIO bank, and two buses may share a DMA controller. `#[shares(..)]` on a `ww_impl!` names them, so the [[hub]]
refuses a [[claim]] that overlaps one held on another resource:

- `pins = "PA9, PA10"`: pin names as the board knows them; `PA0-PA15` is a range (same prefix, a number at the end
  of both, at most 256 pins). A name that only looks like a range (`VDD-IO`, `PA1-PB2`) is kept as it is.
- `peripherals = "USART1, DMA1"`: peripherals or any other named thing (`5V rail`), compared by name.
- `index = N` on a resource [[array]]: the line is about element `N`; without it, about every element. Write one
  `#[shares]` per element.

Pins and peripherals belong to a board, not to a reusable trait, so `#[shares]` goes on the `ww_impl!` in the
board's API, not on a trait definition.

## `#[label(..)]`: what a person calls it

`#[label("CAN1, DB-9 on the front")]` on any item is the [[label]], the name a person recognises on the bench. The
item may be a `ww_impl!`, [[method]], [[property]], [[stream]] or const. `ww` shows the label, an `InUse` error names
the claimed [[resource]] by it, and GUIs put it next to the item. A resource [[array]] takes one label per element, by index: `#[label("CAN1", "CAN2")]`; any other item
takes one.

## Where to go next

[Tracks](tracks.md), the next page, says how a [[recorder]] lays out each [[stream]].
