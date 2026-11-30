---
level: advanced
---

# Stream compression

A UART that carries a shell or a TUI to a host moves text, and text repeats itself. The same prompt, the same
column headers and the same words come back in every line of a log. A device may forward such a byte [[stream]] over a
link slower than the UART. It then runs out of link long before it runs out of CPU.

This chapter makes a [[counted stream]] send its
items compressed, so the same link carries three to four times as much text. The API stays as it is: the device
chooses per stream, and the host decodes what it gets.

## Why history across events matters

A [[counted stream]] sends each item in an [[event]] of its own. Compressing each event alone gains little. One
chunk of 512 bytes holds few repeats, and a chunk of 64 bytes holds almost none. The repeats are between chunks: the
line a shell prints now looks like the one it printed a second ago.

So a [[compressed stream]] compresses each item with the items before it as its [[history]]. The device runs an
LZ4 encoder that keeps the last few kilobytes of items. Each event's data is one LZ4 block whose matches may copy
from them. The host keeps the same history, so it can resolve every copy.

The measurements use recordings of shell and TUI output cut into 512-byte chunks. With history across chunks, the
data shrinks 3.5 to 5 times. The same chunks compressed one at a time shrink about 2 times, and 64-byte chunks not
at all.

## The console example

The example in `examples/console_api` and `examples/console` is a device whose shell prints into a [[counted stream]].
Its API declares the [[stream]], a [[method]] that runs a command, and the chunk size. The chunk size is the most bytes
one [[event]] carries:

```rust
--8<-- "examples/console_api/src/lib.rs:api"
```

The commands print two kinds of text. `Dmesg` prints a boot log, lines of a timestamp and a message. `Top` draws a
full-screen view of tasks several times. Each frame starts with the escape codes that move the cursor home:

```rust
--8<-- "examples/console_api/src/lib.rs:command"
```

Nothing in the API says that `output` compresses. Compression is a choice of the device, made by the state it keeps
for the stream. A host learns about it when it opens the stream.

## The device side

A [[counted stream]]'s state is what the [[stream]]'s state function, `stream_<name>()`, returns. For a plain counted
stream it is a [`tx::Counted`], which numbers the items and counts the lost ones. Any type that implements
[`CountedState`] will do, because the generated code goes through that trait. [`Compressed`] is such a type. It
wraps a `Counted` together with an item codec, and puts every item through the codec unless the host asked for
the items as they are.

With the `lz4` feature of `ww_stream`, the codec is [`ww_lz4::Encoder`]. Its two parameters size its RAM. `HASH`
is the number of entries of a hash table, 2 bytes each. `BUF` is the size of a buffer that holds the [[history]] and
the item being compressed.

When the buffer is full it slides, and only the newest `KEEP` bytes of history survive. The console
takes 20 KiB:

```rust
--8<-- "examples/console/src/lib.rs:state"
```

State this big must not pass through the stack. It must not be a `static` built by a `const` initializer
either, because that keeps all 20 KiB as an initializer in flash. [`Compressed::init`] sets the state up in place
instead, in a slot such as a `StaticCell`'s, the way a firmware does it:

```rust
--8<-- "examples/console/examples/ratio.rs:boot"
```

The state function returns the compressed state, where a plain stream returns its `Counted`:

```rust
--8<-- "examples/console/src/lib.rs:stream_fn"
```

The producer doesn't change at all. `run` cuts the text into chunks and sends each with the generated
`output_send`, as for any counted stream. The state compresses the chunk on its way into the [[event]]:

```rust
--8<-- "examples/console/src/lib.rs:run"
```

Smaller settings trade ratio for RAM: `Encoder<1024, 2048>` takes 4 KiB and still gets 3.2 to 3.9 times on
512-byte chunks of shell output. On a bare-metal target, the `ram` feature of `ww_lz4` puts the encoder's hot code,
about 1.3 KiB, into RAM. That saves about 30 % of the cycles on a part whose flash has wait states.

## The host side

The host does nothing to get compressed items. When the device names a codec at the open, the client decodes each
[[event]] before its item reaches the [[stream]]'s queue. Generated [[clients]], the [[dynamic client]] and Python get the same
items as from a stream that doesn't compress.

A host can still ask for the items as they are, to look at the raw events while debugging. It may also want to
spare a busy device's CPU on a link that is fast enough anyway. [`ClientConfig::stream_compression`] with `false` asks for
that on every stream the client opens. `compression(false)` on one open asks for it on that stream alone. The
console's example opens `output` both ways and reads all that `run` prints:

```rust
--8<-- "examples/console/examples/ratio.rs:read"
```

[`StreamStats`] says what compression saved. `codec_bytes_in` counts the bytes of event data that came over the
link, and `codec_bytes_out` the bytes they decoded to; Python's `stats` has the same keys. A raw open decodes
nothing, so only `received` counts its bytes. The example prints both for each command and
chunk size:

```text
--8<-- "docs/generated/console/ratio.txt"
```

The boot log takes 3.7 times fewer bytes on the link in 512-byte chunks, and still 2.7 times fewer in 64-byte ones.
`top` compresses less, because each frame changes its numbers, but its repeated layout still saves more than half. The
counts are of event data only: each event also carries a [[head]] of a few bytes, raw or compressed.

On an STM32G0 at 64 MHz, compression costs 38 to 50 cycles per byte with the encoder in RAM. From flash it costs 57
to 75 cycles per byte. A UART at 6 Mbaud delivers 600 kB/s. The encoder then takes 36 to 47 % of that CPU, and the link needs
only 120 to 170 kB/s.

## Staying in step

The host can decode an [[event]] only while its [[history]] matches the device's. Every event the encoder saw must
therefore reach the host. When one doesn't, the device and the host start over. The device sends the next event
without copies from before, and marks it as a [[codec restart]]. The device restarts:

- at every open and every resume of the [[stream]];
- after an event it couldn't send, because the encoder saw that item and the host never will. The next event also
  reports its units as lost by the device;
- every 32 KiB of items, so that a loss on the link, which the device can't see, costs at most that much.

The figure shows a loss on the link between two restarts.

<figure class="vz-figure" markdown="0">
--8<-- "docs/figures/compressed_restart.svg"
<figcaption>Event 4 is lost on the link. Event 5 arrives, but its history reaches into event 4, so the host drops
it and reports both as one gap. Event 6 is a restart, and the host decodes again.</figcaption>
</figure>

A host that sees a jump in the positions knows that an event was lost on the link. It drops the events after it
until the next restart and reports their units as a `Gap { cause: Link }`, counted in `lost_codec` of
[`StreamStats`]. Some units the producer drops before they reach the stream, such as a full receive ring reported
with `lost()`. Those never went through the encoder, so the history stays as it is.

The restart interval is [`Compressed::restart_every`]. After each restart, the next few events compress worse,
because the [[history]] is empty. At 32 KiB that costs a few percent of the ratio. The 35 KiB of `top` in the example
went through one such restart.

## On the wire

Compression adds one bit to the open, one field to its answer and one mark to the [[event]]'s [[head]]:

| Where | What |
|---|---|
| `RequestKind::StreamOpen { raw }` | `true` asks for the items as they are. |
| `StreamOpened { codec }` | The codec of this session's events: `StreamCodec::Lz4 { history }`, with how far back its blocks reach, or `None` when the events carry items as they are. |
| `HeadExt::codec_restart` | Set on the event where the history starts over. |

Each event's data is one [LZ4 block](https://github.com/lz4/lz4/blob/dev/doc/lz4_Block_format.md), with no frame
and no checksum, because the link checks its own messages. It decodes with the bytes of the items before it as the
dictionary. `LZ4_decompress_safe_usingDict` of the C library and `decompress_into_with_dict` of `lz4_flex` decode it
that way.

An item that doesn't shrink goes as a block of literals only, a few bytes longer than the item. An event therefore needs
no flag that says whether it is compressed. After 1 KiB of items that didn't shrink, such as random or already
compressed data, the encoder stops trying and retries every 4 KiB.

The device decides because it is the side that knows what it can afford: the RAM for the [[history]] and the CPU
for the encoder. The host is the capable side and decodes whatever it is given. A host that offered codecs on
every open would cost a small device more flash and instructions than the one bit that asks for `raw`.

## A codec from a newer version

A new codec is a new variant of `StreamCodec`. A host built before it reads the variant as
`StreamCodec::Unknown`. It closes the [[stream]] and opens it again with `raw`, so it gets the items as they are
instead of failing the open.

`StreamCodec` is a final structure, and the device writes it before the result of the [[stream function]]. A host
therefore can't skip the fields of a codec it doesn't know. The rest of that first answer is lost to an older host. It
doesn't need it, because the answer to the `raw` open carries the result again.

Batched and [[reliable streams]] don't compress yet, and neither do [[sinks]] from the host to the device.

[Streams that lose nothing](lossless.md), the next page, covers the counted and reliable streams, which account for every item.
