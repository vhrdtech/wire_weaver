---
level: advanced
---

# Chorus: one request to many nodes

On a shared medium, such as CAN, RS-485 or UDP multicast, every node keeps its point-to-point API. Chorus adds what
one link to one device can't say. A host or a node can:

* send a request to every node, to a group of nodes, or to one node;
* write a different value to each member of a group, in one frame;
* collect one reply from every node it reached;
* stage writes that all nodes apply together at a sync, or act at a shared time;
* publish a value to whoever listens.

Chorus messages travel on `ww_link`'s Data1 channel, beside the point-to-point requests of Data0. The crate
`ww_chorus` holds the message envelope. The bus address, meaning the source, the destination and the priority,
travels in the medium's own header: the CAN ID on CAN. A message carries none of it.

## Roles are traits with global ids

Nodes on one bus often run different firmware. What they share are traits. A request names a trait by its id in the
`ww_global` ledger, the same id that `GlobalCompact` paths use point-to-point. It names an item by its resource
path inside that trait. Each node resolves the id to its own path, so nodes of different firmware answer one request
with the handlers they already have. A trait with an id below 64 takes one byte on the wire.

## The bus API

A bus API crate declares what the nodes of one bus share. Its root is a `#[chorus_bus]` trait:

```rust
--8<-- "tests/chorus_bus_api/src/lib.rs:bus"
```

* The roles are the root's `ww_impl!` items. Each role is a trait with a `ww_global` id, and a trait is a role once.
* The groups come from `group!`. `group!(leg[4]: Joint, members = 3)` declares four groups of three joints each.
  Each member has a rank, 0 to 2 here. A request to a group names no trait, since the group's role fixes it.
  Group ids count up from 0 in declaration order: `leg` takes 0 to 3 and `spine` takes 4. On CAN, group `g` is
  the destination address `0x60 + g`. A bus has 30 group addresses, so a bus API declares 30 groups at most.
* The sync points come from `sync!`. `sync!(step: joint.torque, joint.limits.max)` names the role properties whose
  writes wait for the sync point's next `Sync` message. Each node then applies them together.

The roles are ordinary traits:

```rust
--8<-- "tests/chorus_bus_api/src/lib.rs:roles"
```

The root's wire version lives in its crate's `Cargo.toml`, as for any API root. The groups and sync points go into
the API model (`ApiBundle::bus`). The evolution checker keeps them [append-only](../evolution/rules_api.md#a-bus-api).

## Messages

A `ChorusMessage` starts with its kind, one nibble, followed only by what that kind needs.

| Kind          | Sent by   | What it does                                                               |
|---------------|-----------|----------------------------------------------------------------------------|
| `Call`        | requester | calls a method with the same arguments on every node reached               |
| `Read`        | requester | reads a property: every node reached answers with its value, a roll call   |
| `Write`       | requester | writes the same value of a property on every node reached                  |
| `WriteEach`   | requester | writes one value per group member, in rank order                           |
| `Sync`        | requester | applies the writes staged for a sync point                                 |
| `At`          | requester | runs another request when the node's shared time reaches `t`               |
| `Publish`     | node      | a node's own update of an item at the top level of a trait, never answered |
| `PublishPath` | node      | the same, for an item deeper in a trait                                    |
| `Value`       | node      | a reply: the request ran, with the value it returned                       |
| `Refused`     | node      | a reply: the request did not run, or failed, with a `ChorusError`          |
| `Heartbeat`   | node      | a node's sign of life to All, for [discovery](#discovery-roles)            |

A request carries a `seq`, the requester's id for it. With `seq` 0 no node replies. With any other value, every node
that runs the request answers with `Value` or `Refused` of the same `seq`, sent to the requester alone. Replies are
keyed by the node and the `seq`, so the requests of different requesters don't collide.

A request's `target` is one of four forms:

| Target      | Used for                                                | Carries                   |
|-------------|---------------------------------------------------------|---------------------------|
| `GroupItem` | an item at the top level of the group's trait           | the item's resource index |
| `GroupPath` | an item deeper in the group's trait                     | the item's path           |
| `Item`      | an item at the top level of a trait, to all or one node | the trait's id, the index |
| `Path`      | an item deeper in a trait, to all or one node           | the trait's id, the path  |

`WriteEach` holds the values of ranks 0, 1, 2 and so on, one after another. A node takes its own value at
`rank × size`, so the property's type has a fixed size. A node without a rank in the group, or without a value for
its rank, refuses with `NoSlot`.

`At` holds another request. A node whose shared clock is not locked refuses it with `ClockNotLocked`, since acting at
an unknown time is worse than not acting.

## Bytes on the wire

The bytes below come from the `ww_chorus` tests, which check each message against them. Trait id 50 stands for a
joint trait with a low `ww_global` id. The payload of a classic CAN frame is 8 bytes.

| Message                                          | Bytes                           | Size |
|--------------------------------------------------|---------------------------------|------|
| `freeze()` to every joint, no reply              | `00 1a 60`                      | 3 B  |
| the same, trait id 517                           |                                 | 4 B  |
| torques to one leg of three joints (`WriteEach`) | `30 01` and 6 B of values       | 8 B  |
| torques to 12 joints by trait (`WriteEach`)      | `30 1a 61` and 24 B of values   | 27 B |
| `Sync` of sync point 0, sync number 5            | `40 00 05`                      | 3 B  |
| temperature roll call (`Read`, `seq` 5)          | `15 1a 63`                      | 3 B  |
| one joint's reply to it                          | `85 12 34`                      | 3 B  |
| a reply without a value                          | `85`                            | 1 B  |
| `TraitNotHere`                                   | `95 10`                         | 2 B  |
| a request error: operation not supported         | `95 03 00 01`                   | 4 B  |
| a call to one node with 2 B of arguments         | `05 1a 64 aa bb`                | 5 B  |
| a call to item 2.1 of the trait                  | `05 3a 62 10 02`                | 5 B  |
| a joint's state, published                       | `6a 63` and 6 B of state        | 8 B  |
| the same, item 2.1                               | `7a 62 10` and 6 B, then `02`   | 10 B |
| `freeze()` at 1 s on the shared clock            | `50 23 40 42 0f 00 00 1a 60 03` | 10 B |
| a heartbeat: up 1 h, `Advisory`, `Operational`  | `a0 00 e1 04 cd ab 34 12`       | 8 B  |

The hot messages fit one classic CAN frame. A group request saves the trait id, which is why torques to one leg fit
too. Torques to every joint need a CAN FD frame or a multi-frame transfer.

## Discovery roles

Two roles of `ww_chorus_api` serve discovery (CBUS-2): every node serves `BusNode` (`ww_global` id 56), and the host
or one node serves `Allocator` (id 57). A node serves them itself, without generated dispatch, through
`ww_chorus::discovery::NodeDiscovery`.

```rust
--8<-- "ww_chorus_api/src/lib.rs:roles"
```

A `Heartbeat` message is a node's sign of life, sent to All about once a second. Its bytes are in the table above.
[Discovery on CAN](../transport/can.md#discovery) shows the addresses, node ids by plug-and-play, the roster of a
host, two boards on one node id, the bit-rate change of a whole bus, and what a security review of it looks at.

## What comes next

This page covers the wire model. A node's dispatch of Chorus requests to its handlers (CBUS-3) and the generated bus
client that collects replies (CBUS-4) build on it.

* [Traits](traits.md) shows the `ww_impl!` items that roles are.
* [Rules for an API](../evolution/rules_api.md#a-bus-api) lists what a bus API may change.
