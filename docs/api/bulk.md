---
level: advanced
---

# Bulk transfer: the same bytes to many nodes

A firmware update of 20 boards on one CAN bus sends the same image 20 times when each board gets it over its own
connection. A [[bulk transfer]] sends it once. The host cuts the bytes into chunks, and every node that needs them
listens to the same chunks. The host then asks the nodes what they miss, and sends only those chunks again.

The transfer uses [Chorus messages](chorus.md), so a node takes part without a connection to the host. It can go to
one node, to a group, or to all nodes. Every node ends with a verdict of its own.

## How a transfer runs

1. The host sends an `Announce` with an offer. The offer has the size of the whole, the size of a [[chunk]], a CRC-32
   checksum, the id of the trait whose nodes take it, and a few bytes that this trait defines, such as a version.
2. Every node that hears it answers with a `Report`. A node that does not have the trait refuses, and the host leaves
   it out.
3. The host sends a burst of chunks, and then a `Query`. Each node reports the first chunk it misses, and which of the
   chunks after that one it has.
4. The host sends the missing chunks again, together with the next new ones. It repeats steps 3 and 4 until the nodes
   have everything.
5. Each node checks the whole against the checksum and reports whether it is right.

A node sends nothing on its own, and each report says all there is to know. A lost query or a lost report therefore
costs one more question, and no node needs a timer for the transfer.

A node takes one transfer at a time. While it has one, it answers `Busy` to every other offer, also to one from the same
host, and the first transfer goes on. The host asks a busy node again for 12 seconds, and then gives it the verdict
`Failed` with the reason `Busy`. To send different images to two kinds of boards, run the transfers one after the other
or send each to a group of its own.

### Nodes that are late, slow, or gone

One node must not hold up the others. The host sends at the pace of the nodes that keep up, and treats the rest like
this:

- A node that joins after the start, or falls far behind, has the status `Behind`. It gets its chunks when the others
  are done.
- When half of the nodes or more have no room for the chunks they receive, the host slows down for all of them.
- A node that does not answer for 10 seconds gets the verdict `Silent`. A node that answers but gets no further for 30
  seconds gets the verdict `Stuck`. You can change both times.
- A node that restarts can begin again. After the third restart in a row that gets no further than the ones before, its
  verdict is `Stuck` too.

## Sending from a host

[`BulkTransfer`] needs the CAN bus, a target, the data, and a configuration:

```rust
--8<-- "tests/chorus/tests/it/bulk.rs:host"
```

The result has a [`NodeStatus`] for each node: `Done`, `Failed` with the reason, `Silent`, or `Stuck`. The host only
knows nodes that answered, so a node that is switched off is missing from the list. Name the nodes that have to take
part with `expect`, and such a node appears as `Silent`. `progress()` returns a channel that shows the state of every
node while the transfer runs.

### Leaving room for other traffic

A bulk transfer has the lowest priority on the bus, so any other message that is ready goes first. The host also
limits the time that the transfer occupies. By default the transfer takes half of the bus, and `share` changes this.
The host counts the reports of the nodes in this share too. It hands over the next chunk only when the last one is with
the CAN interface, so the transfer slows down on a busy bus, and other messages of this host do not wait behind chunks.

The [load budget](chorus.md#bus-load) of a bus API says how busy the bus already is. The function
`can::bulk::room` takes this budget and the highest load that you allow, and returns the share that is left for the
transfer.

### Stopping and resuming

You can drop the future of `run` at any time, and the nodes keep what they have. The transfer goes on from there when
you call `run` again. The time in between does not count against any node. The transfer also goes on when another
program sends the same offer, because each node compares the size, the chunk size, the checksum, the trait, and the
version bytes with the ones it knows. A program with another node id has to wait until the first one was silent for 10
seconds.

`abort` ends the transfer for good. The nodes forget it, and the next one starts from the first chunk. If you drop a
transfer without `abort`, the nodes are busy for a different one for 10 seconds.

## Receiving on a node

The node has two parts. `BulkReceiver` keeps account of the chunks and answers the host. It does no input or output,
and it stores no chunks, only one bit for each of the next 128. You write the other part, a `BulkWriter`, which puts
the chunks where they belong:

```rust
--8<-- "tests/chorus/tests/it/bulk.rs:writer"
```

Chunks can arrive in any order within the window of 128. A chunk that `write` took does not come again. Flash
memory is often slower than the bus. A writer that has no room returns `Written::Busy`, and the host sends the chunk
again later. `write` must therefore not wait for the flash. Put the chunk in a queue, and write it in a task of its
own.

When `write` took the last chunk, the receiver calls `check`, which may return `Pending` for as long as the work takes.
The receiver calls it again at each question of the host. If the host leaves during the check, the node stays in the
state `Checking` until a host asks again.

!!! warning "A checksum is not a signature"

    The checksum finds bytes that went wrong. It does not tell who sent them, and any device on the bus can send a
    transfer. Verify a signature over the image before you run it.

`with_bulk` gives both parts to the server, after `with_chorus` and the calls for discovery and time:

```rust
--8<-- "tests/chorus/tests/it/bulk.rs:server"
```

The receive buffer of the server must hold a chunk and 8 bytes more. A chunk has 128 bytes on classic CAN and 240
bytes on CAN FD, unless the host sets `chunk_size`. `with_bulk` belongs to `ww_device`'s feature `chorus`. A node
that does not use it has no code for transfers and ignores them.

## How long it takes

The tables show a transfer of 32 KiB in a simulation, with half of the bus as its share. The nodes write a chunk
without delay. In the rows with loss, each node and the host lose about one frame in 2000, chosen at random.

On classic CAN at 500 kbit/s:

--8<-- "docs/generated/chorus/bulk_classic.md"

On CAN FD at 500 kbit/s, with 2 Mbit/s for the data:

--8<-- "docs/generated/chorus/bulk_fd.md"

A lost frame costs its whole chunk. With more nodes, more chunks are missing somewhere, but the host sends each of
them again only once for all nodes that miss it.

## Why this scheme

Other protocols solve the same problem on other media:

| Protocol | How it repairs a loss | Why not here |
|---|---|---|
| UFTP, for files over IP multicast | Receivers register, and then report the blocks they miss. | It is the closest to this one. Its messages are made for IP packets, and do not fit frames of 8 bytes. |
| LoRaWAN fragmented data block transport (TS004) | The sender adds coded fragments, from which a receiver computes the missing ones. | It suits a radio on which nodes can hardly answer. The decoding costs memory and time on each node. |
| NORM (RFC 5740), for IP multicast | A receiver that misses something waits a random time and then asks for it, unless another one already did. | It suits thousands of receivers. Each one needs timers, and the load on the bus is hard to predict. |

A CAN bus has at most 63 nodes, loses few frames, and lets every node answer. Asking all nodes after each burst is
cheap there. The node then needs a small bitmap and no timers, and the host alone decides how much of the bus is used.
