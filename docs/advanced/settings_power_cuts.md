---
level: advanced
---

# Power cuts

A device loses power whenever someone pulls its plug, and nothing tells it in advance. The store must therefore
survive a power cut at any point. The cut may come in the middle of programming a word, half way through an erase,
or between the two halves of a [[compaction]]. This page states what the store guarantees, how it keeps the promise, and how the tests
check it.

## What the store guarantees

At any point of any write or erase, a power cut leaves a store for which these hold:

- `load` returns, for each key, either the record from before the interrupted write or the one being written. It
  returns nothing else, and no error.
- The next write works, and first finishes what the interrupted one left half done, such as a [[compaction]].
- Loading never writes. A device that boots in a loop, in a brown-out say, wears and erases nothing.
- Every [[flash word]] is programmed once between erases, and only a word that reads erased is programmed. ECC flash,
  such as the STM32G0's and STM32H7's, refuses or corrupts a second program of a word.

## How it keeps them

Every item carries a [[sequence number]] per key and a CRC. The current record of a key is the valid item with the
highest sequence number, wherever it is. A cut write leaves an item that fails its CRC. The store skips it a word at
a time, and the item before it stays current. The figure of [What the store writes](settings_records.md#going-around-the-pages)
shows such a cut item at the end of page 2.

The next item goes after the space that the header of the last one claims, also when that item was cut. Reading the
flash alone can't tell where the free space starts: a word programmed with all ones reads like an erased one. The
STM32G0 refuses to program it again, and on flash without ECC it can be the end of a record.

Every page carries a sequence number in a header with its own CRC, which says which page is current. A cut header
write leaves a page that is not used, and that is erased again before it is.

An erase is the dangerous step, because it destroys records. The store never erases a page that holds a current
record: [[compaction]] copies the current records off a page before that page is erased. A cut erase can therefore leave
only older records and copies of current ones, whatever bytes it cleared and in whatever order. A cut copy leaves the
page it copied from untouched, and the next write finishes the copy first.

The layout and its rules are in the `ww_settings::store` module documentation.

## How the tests check it

The tests in `crates/device/ww_settings/tests/power_cut.rs` run a store several times around its pages on a simulated flash. They
cut the power at every word written and every byte erased. After each cut they power the flash on again, check the
guarantees above, and cut again while the store recovers. They do this for three kinds of flash:

- like the STM32G0: words of 8 bytes with ECC, pages of 2 KiB;
- like the STM32H7: words of 32 bytes with ECC;
- like the STM32F4: words of 4 bytes, sectors of 16 KiB.

The tests in `crates/device/ww_settings/tests/store.rs` also cut a write between any two of its words.

The simulated erase clears its bytes front to back, back to front, or at random, since a datasheet doesn't promise an
order. `just test-power-cut` runs every step in a release build, except on the large STM32F4-like sectors, which it
samples. `just test` runs a sample everywhere: the first and last 16 steps of each write and every 11th.

## ECC flash needs an ECC-aware driver

On the STM32G0 and STM32H7, a word whose programming was cut holds data and check bits that don't match. Reading
such a word doesn't return data: it raises a fault. With a plain flash driver, the next boot's load faults on the
word, the device resets, and the load faults again. The store would skip the item, but never gets to see it.

The flash driver has to return such a word as zeros instead, which the store skips like any damaged item. [ECC-safe
flash](ecc_flash.md) is that driver.

## Why a store of its own

`sequential-storage`, an existing store for NOR flash, fails the same tests. Its `map` can end permanently
corrupted, or return an older value. That happens when a cut stops an erase at a bad moment. The marker at the end of the
page then already reads erased, but the marker at its start doesn't. The crate assumes that the start of a page clears first, which a
sector erase doesn't promise.

## Where to go next

- [ECC-safe flash](ecc_flash.md): the driver that turns a [[torn word]] into zeros.
- [The rules for settings stored on a device](../evolution/rules_settings.md): how a group may
  change between firmware versions.
