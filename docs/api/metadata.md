---
level: advanced
---

# Effects and the API model

An [[effect]] says what using a [[method]], a writable [[property]] or a [[sink]] does. A GUI uses it to know which buttons it may press freely. An agent or a script uses it to know what to confirm first, and the [[hub]] to know which calls only read. [What a call does](../basic/effects.md) introduces effects on the bench supply; this page is the reference.

[[Effects]], [claims, pins and labels](claims.md) and [[tracks]] ([Tracks](tracks.md)) are typed attributes next to the items. The macros check them when they load the API, so a typo is a compile error of the [[API crate]]. The device carries them in its [[introspection]] data as data, not as doc text, so the hub, `ww` and GUIs read them without parsing prose.

Nothing changes on the device: the [[server]] code stays the same. Adding, changing or removing any of these attributes is wire compatible. Only the introspection data and with it the API hash change, as for a doc comment. `ww api check` reports them as compatible changes. `#[staged]`, also stored there, is the exception: it changes when a write takes effect, so the server and the client change with it ([Staged and timed writes](../advanced/staged.md)).

## `#[effect(..)]`: what an item does

Every [[method]], writable [[property]] and [[sink]] says what using it does. It names one or more [[effects]], on the item or on its trait:

```rust
#[ww_trait]
#[effect(edit)] // the default of every item below without its own
pub trait Settings {
    #[effect(read)]
    fn summary() -> Summary<'i>;
    /// Writes the settings to flash.
    #[effect(persist)]
    fn save();
    /// Back to the factory settings, in flash.
    #[effect(persist, destructive)]
    fn reset_to_defaults();
    /// Takes the `edit` of the trait.
    property!(rw window: Millis<u16>);
}
```

| Effect | Meaning |
|---|---|
| `read` | changes no state; combines with no other effect |
| `edit` | changes state that can be undone or overwritten: a setpoint, a mode, a volatile buffer |
| `persist` | writes non-volatile storage: wears flash, survives a reboot |
| `destructive` | loses data: an erase, a cleared log, a factory reset |
| `permanent` | an irreversible hardware change: OTP, fuses, readout protection |
| `outbound` | reaches outside the system: sends a frame on a bus, publishes, calls out |
| `actuate` | switches power or outputs, moves things: a rail, a relay, a motor enable, an LED |
| `reset` | reboots the device or drops the link |
| `job` | starts work that outlives the call: a capture, a scan, an update |
| `unprotect` | turns a protection off: a level may go on without its host |

- Required: a method, a writable (`rw`, `wo`) property or a sink without an effect of its own or of its trait is a
  compile error naming it.
- On a trait definition (after `#[ww_trait]`) the attribute is the default for that trait's items; one on an item
  wins. It doesn't reach the items of traits nested with `ww_impl!`, and it can't go on a `ww_impl!`.
- Reads by their kind need none: a property read, a `ro` or `const` property, a [[stream]] open (`stream!`, a
[[stream function]]) are `read`. On a property, `#[effect]` describes its write. A stream whose opening does more (powers a
  sensor) may say so: `#[effect(actuate)] stream!(..)`. A `ro` property or a const can't have one.
- `read` is the API author's promise, and nothing checks it. A FIFO that a read empties is no `read`: make it a method
  with `edit`, or claim it with `#[claim(observe)]`.

Who reads them:

- The [[hub]] treats a call of a `read` method as a read. Like a property read, it stays open under another
  program's exclusive or shared [[claim]]. With per-peer rights (SRV-37), a [[peer]] with only the right to [[observe]] may call such
  methods.
- An `Authorize` hook gets each item's [[effects]] and metadata in `Resource::items`, a read by kind included
  (`resource.effects()` for the item itself). A [[server]]'s hook runs for every [[request]], and `Authorized`'s for
  every call in the same process ([Authorization](../advanced/service_access.md#authorization)). A hook can hold an
  `outbound` or `destructive` call until a person approves it
  ([Waiting for an answer](../advanced/service_access.md#waiting-for-an-answer)), and read the call's arguments as
  text first ([What a request carries](../advanced/service_access.md#what-a-request-carries)).
- A device with a [lock](../advanced/lock.md) refuses an item with `persist`, `destructive`, `permanent` or `reset` until a
  person at the device opens it.
- `ww info --effects` lists the device's items that change something, by effect; `ww api tree` shows the attribute
  in front of each item, rustdoc of a `#[ww_trait]` notes it.

### As MCP tool annotations

A tool that exposes API items to a language model through MCP maps the [[effects]] to its tool annotations:

| MCP annotation | From the effects |
|---|---|
| `readOnlyHint` | `true` for `read` alone |
| `destructiveHint` | `true` with `destructive`, `permanent` or `reset`, with a bit the tool doesn't know, or with none declared; `false` otherwise (an `edit` can be written back) |
| `idempotentHint` | `true` for `read`; otherwise left out (`false`), the effects don't say |
| `openWorldHint` | `true` with `outbound`, `false` otherwise |

`actuate` and `permanent` have no MCP annotation of their own: a host asks before such a call, as `ww` and GUIs
should.

## In the API model

`ww_self::Meta` holds the attributes: `claim: Option<ClaimMode>`, `shares: Vec<Shares>`, `labels: Vec<String>`,
`effects: Effects`, `track: Option<Track>`. It sits on `ApiItem::meta`, the item's own attributes, and on
`ApiLevel::meta`, a trait definition's `#[claim]`, `#[effect]` and `#[track]`. Both are `Option` and [[evolvable]], so
the attributes that come later are new fields there, such as device-level metadata (API-57).

`Effects` is a set of bits, one per [[effect]] in the table's order, with `read` as bit 0. The codegen stores on each
item its own effects or its trait's, and nothing for a read by kind. The [[introspection]] data therefore grows only where
an item changes something. A new effect takes the next bit. A reader keeps a bit it doesn't know
(`Effects::unknown`) and treats the item as the most restrictive case.

- `ApiItemOwned::claim_mode(&bundle)` answers how a `ww_impl!` can be claimed: its own `#[claim]`, else its trait's.
- `ApiItemOwned::label(index)` gives its [[label]], and `ApiItemOwned::effects()` its effects.
- `staged: bool` marks a `#[staged]` property, whose write waits for a commit
  ([Staged and timed writes](../advanced/staged.md)). Unlike the attributes above, a client must know it.
- `lifecycle: Option<LifecycleDecl>` holds a level's `#[lifecycle(..)]`, how it is held and brought to rest, and
  `safe: Option<SafeDecl>` a property's `#[safe(..)]`, the value it takes then. `ApiItemOwned::lifecycle(&bundle)`
  answers like `claim_mode`.
- `Track` is a `TrackLayout`, the `dims` names and `flags`. The codegen stores on each [[stream]] its own or its
  trait's, and nothing on a stream without either (model format 0.6.0).

`ww api tree` shows the attributes in front of the item, and rustdoc of a `#[ww_trait]` notes them.

## Track: how a stream is recorded

A `#[track]` attribute names the layout in which a [[recorder]] records a [[stream]], and `Meta::track` holds it. The layouts and the recording rules have a page of their own. [Claims, pins and labels](claims.md), the next page, comes first, then [Tracks](tracks.md).
