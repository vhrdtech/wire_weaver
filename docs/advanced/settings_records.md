---
level: advanced
---

# What the store writes

A store writes two layers. The inner one is the [[settings record]]: the bytes of one group, which only
`Settings` reads. The outer one is the item: a record wrapped with a key, a [[sequence number]] and a checksum. The `Store`
places items in the pages of its flash. This page shows both on the settings example, then how the store moves through its
pages as they fill up.

## The record of a group

A record starts with a short header and holds only the fields that differ from their default:

| Part | Size | What it holds |
|---|---|---|
| format | 1 byte | the record format, 1 |
| writer | 3 numbers of 4 bits or more | the version of the crate that wrote the record |
| newest | 3 numbers of 4 bits or more | the highest version whose data is in the record |
| slots | the rest | each field not at its default, as a slot number and the field's own bytes |

The test encodes the user group of the example with nothing set, with one field set and with both:

```text
--8<-- "docs/generated/settings/record.txt"
```

The first four bytes are the header in every row: format 1, then `01 00 10`, the versions 0.1.0 and 0.1.0 in
nibbles. With nothing set, the header is the whole record. With `meter_window` set, the field's value 250 appears as
the bytes `fa 00`, a `u16` in little-endian order. The bytes around it say which slot holds it and how long it is.

The slots are an [OptionAnyVec](../serdes/sparse_slots.md). Each of its
entries is a blob: a length, then the field's bytes. The length lets a firmware step over a slot it doesn't
know and copy it unchanged into its next record, or drop a retired one. A plain
[`sparse`](../serdes/sparse.md) struct can't do that, because its values carry no
length. The price is a length of one or two nibbles and a byte boundary per stored field.

## Items in a page

The store cuts its range of flash into pages, each one erase unit of the flash. A page in use starts with a header of
12 bytes: a magic number, the page's [[sequence number]] and a CRC of the two. Items follow one after another. Each item
is a header of 12 bytes and the record, padded with `0xff` up to the next [[flash word]]:

| Item part | Size | What it holds |
|---|---|---|
| length | 2 bytes | the record's length |
| key | 1 byte | the group's key |
| tag | 1 byte | `0xa5`, marks an item |
| seq | 4 bytes | counts the writes of this key |
| CRC | 4 bytes | CRC-32C over the 8 bytes before it and the record |
| record | the length | the record |

A flash word is the smallest unit the flash programs at once, and differs between parts. That makes the space an
item takes differ too. The test measures the example's records with `record::encode`. It then asks [`ww_settings::Store`] what an
item takes and how many fit a page, for four kinds of flash (word size in bytes / page size). Each cell is the item's
bytes / the items per page:

--8<-- "docs/generated/settings/sizes.txt"

A small record costs a whole word on the STM32H7, whose words are 32 bytes. On SPI NOR flash, which programs single
bytes, it costs a few bytes. Even the factory group with a full serial number takes under 50 bytes on the parts with
small words.

## Going around the pages

The store appends items to the current page. The current record of a key is its valid item with the highest
[[sequence number]], wherever that item is. When the next item doesn't fit the current page any more, the store moves on
to the next page. It erases that page first if it must.

Before it writes there, the store looks at the page after the new one. It copies the current records on that page
into the new page. That page then holds no current record any more, so it can be erased later. This copying is
[[compaction]].

The figure shows a store of three 2 KiB pages after the factory group was written once and the user group many
times. It is drawn from the flash of a test, as a dump of the chip would show it:

<figure class="vz-figure" markdown="0">
--8<-- "docs/generated/settings/pages.svg"
<figcaption>Pages 0 and 1 hold only old records. Page 2 starts with a copy of the factory record, moved off page 0
when the store moved onto page 2, so page 0 can be erased next. The last write was cut by a power loss; the user
record before it is current.</figcaption>
</figure>

With every field set, the user group of the example fits 84 items into a 2 KiB page of the STM32G0. The store
therefore moves to the next page and erases one every 84th write or so. Each page is erased once per round, so the pages wear
evenly.

## Reading a store off a chip

A dump of the store's flash range holds everything the figure shows. `ww settings dump` decodes such a dump on a PC,
with no device attached. It shows every page and item, valid, cut or neither, and the current record of every key.
It checks its result against a real `Store` run over the same bytes. The word and page size are not in the dump, so the command takes
them as arguments; [the command line reference](../reference/cli/files.md#ww-settings) shows an example.

## Where to go next

- [Flash for the store](settings_flash.md): how many pages to give a store, and what an erase stops on a chip.
- [Power cuts](settings_power_cuts.md): why a cut write or erase never loses the current record.
