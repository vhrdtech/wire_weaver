# ww_chorus

> Chorus, the bus API on Data1: requests to all nodes, a group or one node, and their replies

Chorus is only about the bus: what one node says to many, without a session. Everything between one host and one
device, such as calls, properties, streams and firmware updates, goes over `ww_client_server`, on a bus too:

| Data channel | Protocol | Carries |
|---|---|---|
| Data0 | `ww_client_server` | requests of a host to one device |
| Data1 | Chorus | messages to all nodes, a group or one node, their replies, publications, discovery and the bus's time |
| Data2 | `ww_client_server` | answers, events and stream items of one device |

At equal priority, the lower channel goes first on CAN.

On a shared medium (CAN, RS-485, UDP multicast), Chorus adds what one link to one device cannot say:

- send to all nodes, or to a group;
- send a value to each group member in one frame;
- collect one reply from every node;
- apply staged values together at a sync, or act at a shared time;
- publish to whoever listens.

A request names a trait by its id in the `ww_global` ledger and an item by its resource path in the trait. Nodes
with different firmware then answer it with the handlers they already have. A request to a group carries no trait
id, since the bus API binds each group to one trait. The bus address (source, destination, priority) travels in the
medium's own header, the CAN ID on CAN.

```rust
use ww_chorus::{ChorusMessage, ChorusTarget};
use ww_chorus::wire_weaver::shrink_wrap::{UNib32, prelude::*, tail_bytes::TailBytes};
use ww_client_server::ResourceIndex;
use ww_version::GlobalTypeId;

// `freeze()`, item 0 of the trait with id 50, on every node that has it, with no reply
let freeze = ChorusMessage::Call {
    seq: UNib32(0),
    target: ChorusTarget::Item { trait_gid: GlobalTypeId::new(50), item: ResourceIndex::new(UNib32(0)) },
    args: TailBytes(&[]),
};
let mut buf = [0u8; 8];
assert_eq!(freeze.to_ww_bytes(&mut buf).unwrap(), &[0x00, 0x1a, 0x60]);
```

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for the bus API page (`api/chorus.md`).
