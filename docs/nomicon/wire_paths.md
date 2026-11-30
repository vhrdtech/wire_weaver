---
level: nomicon
---

# Paths and request kinds

A [[request]] names a [[resource]] with a path and says what to do with it with a request kind. Both are enums with a
nibble as [[discriminant]], so the common ones are one nibble long.

## Three ways to name a resource

`PathKind` has three variants. They trade size against how much the [[client]] must know about the device:

| Path kind | The request carries | Use |
|---|---|---|
| `Absolute` | the resource indices from the API root | the usual case; the smallest |
| `GlobalCompact` | the trait's number in the `ww_global` registry, three nibble numbers for the crate's version, and the indices from the trait | a reusable trait with a registered number, on any device |
| `GlobalFull` | the crate's name and version, the trait's name, and the indices from the trait | any trait of any crate; the biggest, as it holds names |

A [[resource]] index is a `ResourceIndex`, the bytes of a `UNib32` typed so that it can't be mixed up with another
number. It takes 4 bits for 0 to 7, more for bigger ones. An index of 8 takes a full byte, `81`, which is why the [[request]]
above goes to a resource with a low number.

A [[server]] serves a global path wherever the matching trait sits in its API tree. It first checks that its own
version of the trait's crate is protocol compatible. This is what makes a global path work across API versions, for example
for a firmware update. [Addressing](addressing_paths.md) explains how the trait is found and how the paths are
chosen.

## What to do with a resource

`RequestKind` lists the operations. The [[discriminants]] are written out in the source, so every build numbers them the
same, whether it leaves features out or not.

| # | Kind | Does |
|--:|---|---|
| 0 | `Call` | Calls a method with its serialized arguments. |
| 1 | `MultiCall` | Calls one method on an array of traits, or several methods, in one request. |
| 2 | `Read` | Reads a property. |
| 3 | `MultiRead` | Reads one property on an array of traits, or several properties. |
| 4 | `Write` | Writes a property, or a down stream's item. |
| 5 | `MultiWrite` | Writes several. |
| 6 | `StreamSideband` | Open, close and flow messages of a stream. |
| 7 | `Introspect` | Asks for the API model, see [the API model](model_bundle.md). |
| 8 | `StreamOpen` | Opens a counted or reliable stream, optionally resuming it from a cursor. |
| 9 | `Observe` | Sets how a trait level's properties are sent. |
| 10, 11 | `SinkWrite`, `SinkWriteUnits` | Writes an item to a credit sink at a position. |
| 12 | `Cancel` | Cancels an earlier request of this connection. |

Arguments and values travel as `TailBytes`: bytes already serialized by the generated code on either side, which
the crate does not look into.

## Features a firmware leaves out

Two cargo features of the crate add [[request]] kinds that a small firmware may not serve. Both are on with `std`.

- `multi` adds the four multi requests (`MultiCall`, `MultiRead`, `MultiWrite` with `MultiIndex` and `MultiArgs`),
  for a [[server]] with `multi_req = true`.
- `streams` adds `SinkWrite`, `SinkWriteUnits`, `StreamItem` [[events]], and the `Ack`, `Resend` and `Query` [[sideband]]
  messages of counted and [[reliable streams]] and [[credit sinks]].

Plain [[streams]], [[observe]] and [[introspection]] are in every build. `Cancel` exists only with `std`.

A build without a feature reads a request of that kind as `RequestKind::Unknown` and the generated server answers
`OperationNotSupported`. A newer [[client]]'s request kind an older server doesn't know is handled the same way. What
leaving the features out saves is measured in [What a server costs in flash](../articles/flash_budget.md).

## Which resources a multi request covers

`MultiIndex` selects the [[resources]]: a `Range` of indices, a `List`, or a `Mask32` of 32 bits. `MultiArgs` says
whether every one gets the same serialized arguments (`Same`) or each its own (`Different`). The shape of a multi
[[request]] and its reply is in [Multi requests](../api/multi_requests.md).
