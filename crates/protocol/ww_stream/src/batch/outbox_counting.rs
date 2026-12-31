//! [Outbox::push_rows_from] against the way it worked before: count a batch that may not fit, make room for exactly
//! that, then write it. The old way lives on here only, so that the bytes, the rows split off and the batches
//! dropped can be compared; and what the two do differently, with values that don't serialize, has its own tests.

use super::*;
use crate::batch::{Batcher, column_bits, scratch_bytes};
use crate::tests::Rng;
use wire_weaver::shrink_wrap::series::{
    CodecPolicy, DeltaPacked, RawPlain, Series, SeriesColumns, SeriesOwned, SeriesStore, Wired,
    WiredOpaque, count_store_series,
};
use wire_weaver::shrink_wrap::un::U4;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, WireAs};
use ww_si::{Ampere, Prefix, Second};

/// A [LevelRow] whose columns can be counted without writing them.
trait CountColumn: LevelRow {
    fn count_column<P: SeriesPolicy + Copy, const N: usize, const B: usize>(
        store: &Self::Store<N>,
        rows: Range<usize>,
        column: Option<usize>,
        policy: P,
        scratch: &mut Scratch<B>,
    ) -> Result<usize, Error>;
}

impl<const BYTES: usize> Scratch<BYTES> {
    /// The bytes [encode_column](Scratch::encode_column) writes, counted.
    fn count_column<C, P, const N: usize>(
        &mut self,
        store: &C::Store<N>,
        rows: Range<usize>,
        policy: P,
    ) -> Result<usize, Error>
    where
        C: SeriesStore + for<'i> SeriesColumns<'i>,
        P: SeriesPolicy + Copy,
    {
        if let Some(bytes) = count_store_series::<C, P, N>(store, rows.clone(), &policy)? {
            return Ok(bytes);
        }
        let filled = self.fill::<C, N>(store, rows);
        Series::with_policy(filled.items(), policy).encoded_len()
    }
}

impl<const BYTES: usize> Outbox<BYTES> {
    /// Bytes free for data with `entries` more entries.
    fn free(&self, entries: usize) -> usize {
        BYTES.saturating_sub(self.used + entries * OUTBOX_ENTRY_HEADER)
    }

    /// [push_rows_from](Outbox::push_rows_from) as it was.
    fn push_rows_counting<R, const N: usize, S, const B: usize>(
        &mut self,
        batcher: &mut S,
        columns: Columns,
        slots: &[u16],
        scratch: &mut Scratch<B>,
    ) -> Result<OutboxPush, Error>
    where
        R: CountColumn,
        S: RowsSource<R, N>,
    {
        let columns =
            columns & Self::all_columns(R::COLUMNS.min(slots.len())) & batcher.held_columns();
        let entries = 1 + columns.count_ones() as usize;
        let policy = batcher.rows_policy();
        let mut done = OutboxPush::default();
        let mut droppable = self.len();
        loop {
            let mut never_fits = false;
            let pushed = batcher.encode_rows(|store, rows| {
                let total = rows.len();
                // the bytes of the first `m` rows
                let exact = |m: usize, scratch: &mut Scratch<B>| -> Result<usize, Error> {
                    let rows = rows.start..rows.start + m;
                    let mut bytes = R::count_column(store, rows.clone(), None, policy, scratch)?;
                    for c in Self::columns_in(columns) {
                        bytes += R::count_column(store, rows.clone(), Some(c), policy, scratch)?;
                    }
                    Ok(bytes)
                };
                let mut m = total;
                if R::max_bytes(total, columns) > self.free(entries) {
                    let whole = rows.clone();
                    if let Ok(bytes) =
                        self.write_once::<R, _, N, B>(store, whole, columns, slots, policy, scratch)
                    {
                        return Ok(Some((total, bytes, ())));
                    }
                    let need = exact(total, scratch)?;
                    while self.free(entries) < need && droppable > 0 {
                        done.dropped += self.remove_oldest().unwrap_or(0);
                        droppable -= 1;
                    }
                    if need > self.free(entries) {
                        // the most rows that fit: `lo` do, `hi` don't
                        let (mut lo, mut hi) = (0, total);
                        while hi - lo > 1 {
                            let mid = lo + (hi - lo) / 2;
                            if exact(mid, scratch)? <= self.free(entries) {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        if lo == 0 {
                            never_fits = self.used == 0;
                            return Ok(None);
                        }
                        m = lo;
                    }
                }
                let part = rows.start..rows.start + m;
                let bytes =
                    self.write_once::<R, _, N, B>(store, part, columns, slots, policy, scratch)?;
                Ok(Some((m, bytes, ())))
            });
            match pushed {
                Ok(Some(rows)) => {
                    done.batches += 1;
                    done.rows += rows.encoded.items;
                    done.lost += rows.encoded.lost_before;
                }
                Ok(None) if never_fits => {
                    let (rows, lost_before) = batcher.discard_sealed();
                    done.lost += rows as u64 + lost_before;
                }
                Ok(None) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }

    /// Writes rows `rows` as one level batch into the room there is, or nothing.
    fn write_once<R: LevelRow, P: SeriesPolicy + Copy, const N: usize, const B: usize>(
        &mut self,
        store: &R::Store<N>,
        rows: Range<usize>,
        columns: Columns,
        slots: &[u16],
        policy: P,
        scratch: &mut Scratch<B>,
    ) -> Result<usize, Error> {
        let (used, entries) = (self.used, self.entries);
        let mut bytes = 0;
        for column in core::iter::once(None).chain(Self::columns_in(columns).map(Some)) {
            let k = column.map_or(TIME, |c| slots[c]);
            let start = self.used + OUTBOX_ENTRY_HEADER;
            let written = match self.buf.get_mut(start..) {
                Some(buf) => {
                    R::encode_column::<P, N, B>(store, rows.clone(), column, policy, scratch, buf)
                }
                None => Err(Error::OutOfBoundsWriteU8),
            };
            let len = match written {
                Ok(len) => len,
                Err(e) => {
                    self.used = used;
                    self.entries = entries;
                    return Err(e);
                }
            };
            let h = &mut self.buf[self.used..start];
            h[0..2].copy_from_slice(&k.to_le_bytes());
            h[2..4].copy_from_slice(&(rows.len() as u16).to_le_bytes());
            h[4..6].copy_from_slice(&(len as u16).to_le_bytes());
            self.used = start + len;
            self.entries += 1;
            bytes += len;
        }
        self.batches += 1;
        if self.batches == 1 {
            self.oldest_end = self.used;
        }
        Ok(bytes)
    }
}

/// [LevelRow] and [CountColumn] of a tuple: its field 0 is the time.
macro_rules! level_row {
    ($row:ty, $time:ty, $($c:literal: $field:tt $value:ty),+) => {
        impl LevelRow for $row {
            const COLUMNS: usize = [$($c),+].len();
            const TIME_BITS: (usize, usize) = column_bits::<$time>();
            const COLUMN_BITS: &'static [(usize, usize)] = &[$(column_bits::<$value>()),+];

            fn encode_column<P: SeriesPolicy + Copy, const N: usize, const B: usize>(
                store: &Self::Store<N>,
                rows: Range<usize>,
                column: Option<usize>,
                policy: P,
                scratch: &mut Scratch<B>,
                buf: &mut [u8],
            ) -> Result<usize, Error> {
                match column {
                    None => scratch.encode_column::<$time, P, N>(&store.0, rows, policy, buf),
                    $(Some($c) => {
                        scratch.encode_column::<$value, P, N>(&store.$field, rows, policy, buf)
                    })+
                    Some(_) => Err(Error::OutOfBoundsWriteU8),
                }
            }
        }

        impl CountColumn for $row {
            fn count_column<P: SeriesPolicy + Copy, const N: usize, const B: usize>(
                store: &Self::Store<N>,
                rows: Range<usize>,
                column: Option<usize>,
                policy: P,
                scratch: &mut Scratch<B>,
            ) -> Result<usize, Error> {
                match column {
                    None => scratch.count_column::<$time, P, N>(&store.0, rows, policy),
                    $(Some($c) => scratch.count_column::<$value, P, N>(&store.$field, rows, policy),)+
                    Some(_) => Err(Error::OutOfBoundsWriteU8),
                }
            }
        }
    };
}

/// Quantities whose prefix may change in a batch (written item by item then), and a plain number.
type Quantities = (Second, Ampere, u16);
level_row!(Quantities, Second, 0: 1 Ampere, 1: 2 u16);

/// Tagged and packed columns.
type Mixed = (u32, Option<i32>, bool, u64);
level_row!(Mixed, u32, 0: 1 Option<i32>, 1: 2 bool, 2: 3 u64);

/// A value that may not serialize: a nibble kept as a `u8`.
type Nibbles = (u32, i32, Wired<U4, u8>);
level_row!(Nibbles, u32, 0: 1 i32, 1: 2 Wired<U4, u8>);

/// A wire type of its own, 4 bytes for a one-byte handle.
struct Wide(u32);

impl wire_weaver::shrink_wrap::SerializeShrinkWrap for Wide {
    const ELEMENT_SIZE: wire_weaver::shrink_wrap::ElementSize =
        <u32 as wire_weaver::shrink_wrap::SerializeShrinkWrap>::ELEMENT_SIZE;
    const MAX_SIZE: Option<wire_weaver::shrink_wrap::MaxSize> =
        <u32 as wire_weaver::shrink_wrap::SerializeShrinkWrap>::MAX_SIZE;

    fn ser_shrink_wrap(
        &self,
        wr: &mut wire_weaver::shrink_wrap::BufWriter<'_>,
    ) -> Result<(), Error> {
        wr.write_u32(self.0)
    }
}

impl<'i> wire_weaver::shrink_wrap::DeserializeShrinkWrap<'i> for Wide {
    const ELEMENT_SIZE: wire_weaver::shrink_wrap::ElementSize =
        <u32 as wire_weaver::shrink_wrap::SerializeShrinkWrap>::ELEMENT_SIZE;

    fn des_shrink_wrap<'di>(
        rd: &'di mut wire_weaver::shrink_wrap::BufReader<'i>,
    ) -> Result<Self, Error> {
        rd.read_u32().map(Wide)
    }
}

impl WireAs<u8> for Wide {
    fn from_plain(value: u8) -> Result<Self, Error> {
        Ok(Wide(value as u32 * 0x0101_0101))
    }

    fn into_plain(self) -> Result<u8, Error> {
        Ok(self.0 as u8)
    }
}

/// An opaque column: counting it needs memory to serialize a value into, which a firmware's count didn't have.
type Handles = (u32, i32, WiredOpaque<Wide, u8>);
level_row!(Handles, u32, 0: 1 i32, 1: 2 WiredOpaque<Wide, u8>);

const SLOTS: [u16; 3] = [3, 5, 8];
const N: usize = 32;
const SB: usize = scratch_bytes::<Second>(N);

fn quantities(k: u32, rng: &mut Rng) -> Quantities {
    let prefix = if rng.chance(4) {
        Prefix::Micro
    } else {
        Prefix::Milli
    };
    let noise = rng.next() as i32 >> rng.range(0, 31);
    (Second::micro(k * 40), Ampere::new(prefix, noise), k as u16)
}

fn mixed(k: u32, rng: &mut Rng) -> Mixed {
    let some = !rng.chance(10);
    (
        k * 40,
        some.then_some(rng.next() as i32 >> rng.range(0, 31)),
        rng.chance(50),
        rng.next() >> rng.range(0, 63),
    )
}

/// Batches of random rows and columns into an outbox of `BYTES`, the new way and the old one side by side, with
/// batches sent and columns dropped in between: the same results and the same bytes after every step.
fn same_as_counting<R: CountColumn, P: SeriesPolicy + Copy, const BYTES: usize>(
    policy: P,
    row: fn(u32, &mut Rng) -> R,
    seen: &mut Seen,
) {
    let mut rng = Rng::new(BYTES as u64);
    let mut new = (
        Batcher::<R, N, P>::new_rows(policy),
        Outbox::<BYTES>::new(),
        Scratch::<SB>::new(),
    );
    let mut old = (
        Batcher::<R, N, P>::new_rows(policy),
        Outbox::<BYTES>::new(),
        Scratch::<SB>::new(),
    );
    let mut k = 0;
    for step in 0..if cfg!(miri) { 4 } else { 40 } {
        // one row to more than a batch
        for _ in 0..rng.range(1, [2, 8, N as u64 + 4][step % 3]) {
            let item = row(k, &mut rng);
            new.0.push(&item);
            old.0.push(&item);
            k += 1;
        }
        new.0.flush();
        old.0.flush();
        let columns = rng.range(1, (1 << R::COLUMNS) - 1);
        let got = new
            .1
            .push_rows_from(&mut new.0.consumer(), columns, &SLOTS, &mut new.2)
            .expect("every value serializes");
        let want = old
            .1
            .push_rows_counting(&mut old.0.consumer(), columns, &SLOTS, &mut old.2)
            .expect("every value serializes");
        assert_eq!(got, want, "outbox of {BYTES}, step {step}");
        seen.note(&got, new.0.has_sealed());
        for _ in 0..rng.range(0, 2) {
            assert_eq!(new.1.remove_oldest(), old.1.remove_oldest());
        }
        if rng.chance(20) {
            let gone = SLOTS[rng.range(0, 2) as usize];
            new.1.retain_columns(|k| k != gone);
            old.1.retain_columns(|k| k != gone);
        }
        new.1.assert_index();
        assert_eq!(
            (new.1.used, new.1.entries, new.1.batches, new.1.oldest_end),
            (old.1.used, old.1.entries, old.1.batches, old.1.oldest_end),
            "outbox of {BYTES}, step {step}"
        );
        assert!(
            new.1.buf[..new.1.used] == old.1.buf[..old.1.used],
            "outbox of {BYTES}, step {step}: other bytes"
        );
        assert_eq!(new.0.stats(), old.0.stats(), "outbox of {BYTES}");
    }
}

/// What the runs came across, so that the comparison is known to have covered it.
#[derive(Debug, Default)]
struct Seen {
    whole: usize,
    dropped: usize,
    split: usize,
    lost: usize,
}

impl Seen {
    fn note(&mut self, done: &OutboxPush, waits: bool) {
        self.whole += (done.batches == 1 && !waits) as usize;
        self.dropped += (done.dropped > 0) as usize;
        self.split += (done.batches > 1 || (done.batches == 1 && waits)) as usize;
        self.lost += (done.lost > 0) as usize;
    }
}

/// Every codec policy a firmware picks from, both kinds of rows, outboxes from too small for a row to room for
/// several batches.
#[test]
fn written_as_when_it_was_counted() {
    let mut seen = Seen::default();
    macro_rules! sizes {
        ($($bytes:literal)*) => {$(
            same_as_counting::<_, _, $bytes>(DeltaPacked, quantities, &mut seen);
            same_as_counting::<_, _, $bytes>(CodecPolicy::SMALLEST, quantities, &mut seen);
            same_as_counting::<_, _, $bytes>(DeltaPacked, mixed, &mut seen);
            same_as_counting::<_, _, $bytes>(RawPlain, mixed, &mut seen);
        )*};
    }
    sizes!(13 14 16 18 20 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48);
    sizes!(50 53 57 61 64 67 71 79 83 97 101 113 127 128 131 149 163 181 199 211 229 251 256 283 311 347 389);
    sizes!(431 487 512 557 613 701 809 1024 2048);
    assert!(
        seen.whole > 0 && seen.dropped > 0 && seen.split > 0 && seen.lost > 0,
        "{seen:?}"
    );
}

/// The rows of a column.
fn decode<T: Clone + for<'i> SeriesColumns<'i>>(bytes: &[u8]) -> Vec<T>
where
    SeriesOwned<T>: DeserializeShrinkWrapOwned,
{
    SeriesOwned::<T>::from_ww_bytes_owned(bytes)
        .expect("decodes")
        .into_inner()
}

/// Rows of [Nibbles] through a batcher and an outbox as a server does it: what doesn't serialize is discarded.
struct NibbleLevel<const BYTES: usize> {
    batcher: Batcher<Nibbles, N, CodecPolicy>,
    outbox: Outbox<BYTES>,
    scratch: Scratch<SB>,
    next: u32,
}

impl<const BYTES: usize> NibbleLevel<BYTES> {
    fn new() -> Self {
        NibbleLevel {
            batcher: Batcher::new_rows(CodecPolicy::SMALLEST),
            outbox: Outbox::new(),
            scratch: Scratch::new(),
            next: 0,
        }
    }

    /// Pushes a batch of `rows` rows, noisy in the column before the nibble, which is `nibble(row)`. Returns the
    /// error, and the samples missed as the generated server counts them.
    fn batch(&mut self, rows: u32, nibble: impl Fn(u32) -> u8) -> (Option<Error>, u64) {
        let mut rng = Rng::new(self.next as u64 + 1);
        for i in 0..rows {
            let item = (self.next, rng.next() as i32, Wired::new(nibble(i)));
            self.batcher.push(&item);
            self.next += 1;
        }
        self.batcher.flush();
        let pushed = self.outbox.push_rows_from(
            &mut self.batcher.consumer(),
            0b11,
            &SLOTS,
            &mut self.scratch,
        );
        self.outbox.assert_index();
        match pushed {
            Ok(done) => (None, done.dropped + done.lost * 2),
            Err(e) => {
                let (rows, lost) = self.batcher.discard_sealed();
                let missed = e.pushed.dropped + (e.pushed.lost + rows as u64 + lost) * 2;
                (Some(e.error), missed)
            }
        }
    }

    /// Samples waiting in the outbox; every batch in it reads back.
    fn waiting(&self) -> u64 {
        self.outbox
            .batches()
            .map(|b| {
                let rows = decode::<u32>(b.time).len();
                for c in b.columns() {
                    assert_eq!(c.items as usize, rows);
                }
                assert!(
                    b.column(SLOTS[1])
                        .is_none_or(|c| { decode::<U4>(c.bytes).iter().all(|v| v.value() < 16) })
                );
                2 * rows as u64
            })
            .sum()
    }
}

/// A value that doesn't serialize, in a batch that fits: its batch goes, no other.
#[test]
fn bad_value_with_room_drops_only_its_batch() {
    let mut level = NibbleLevel::<1024>::new();
    assert_eq!(level.batch(8, |i| i as u8), (None, 0));
    assert_eq!(
        level.batch(8, |i| if i == 5 { 200 } else { 1 }),
        (Some(Error::SubtypeOutOfRange), 16)
    );
    assert_eq!(level.waiting(), 16, "the batch before it waits still");
    assert_eq!(level.batch(8, |_| 15), (None, 0));
    assert_eq!(level.waiting(), 32);
}

/// The same with a full outbox: older batches may go for the columns before the value, every one is counted, the
/// push ends, and good batches go on after it.
#[test]
fn bad_value_with_a_full_outbox_counts_what_it_drops() {
    let mut level = NibbleLevel::<256>::new();
    let mut pushed = 0;
    let mut missed = 0;
    let mut dropped_for_it = false;
    for round in 0..60 {
        // good ones fill the outbox, then a bad one, then bad ones only, then good ones again
        let bad = matches!(round, 20 | 30..40);
        let rows = 1 + round % 16;
        pushed += 2 * rows as u64;
        let before = level.outbox.len();
        let (error, lost) = level.batch(rows, |i| if bad && i == rows / 2 { 16 } else { 7 });
        assert_eq!(
            error,
            bad.then_some(Error::SubtypeOutOfRange),
            "round {round}"
        );
        if bad {
            assert!(lost >= 2 * rows as u64, "round {round}: its own rows");
            dropped_for_it |= level.outbox.len() < before;
        } else {
            assert_eq!(
                level.outbox.batches().last().map(|b| b.rows as u32),
                Some(rows),
                "round {round}: a good batch waits"
            );
        }
        missed += lost;
        assert_eq!(level.waiting() + missed, pushed, "round {round}");
    }
    assert!(
        dropped_for_it,
        "a bad batch made room for its first columns"
    );
}

/// A batch that must be split before its bad value is reached: the rows before it go, the rest is lost, counted.
#[test]
fn bad_value_behind_a_split_loses_the_rest() {
    let mut level = NibbleLevel::<100>::new();
    let (error, missed) = level.batch(32, |i| if i == 31 { 99 } else { 3 });
    assert_eq!(
        (error, missed),
        (None, 0),
        "the first rows fit, the rest waits"
    );
    let mut sent = level.waiting();
    let mut lost = 0;
    // the server sends what waits and polls again, until the value is reached
    for _ in 0..32 {
        while level.outbox.remove_oldest().is_some() {}
        let (error, missed) = level.batch(0, |_| 0);
        lost += missed;
        sent += level.waiting();
        if error.is_some() {
            break;
        }
    }
    assert!(sent > 0 && lost > 0);
    assert_eq!(sent + lost, 64);
    assert!(!level.batcher.has_sealed());
}

/// A batch with an opaque column that doesn't fit makes room or is split like any other. Counting it failed on a
/// firmware, and the whole batch was lost.
#[test]
fn opaque_column_is_split_like_any_other() {
    let mut batcher = Batcher::<Handles, N, _>::new_rows(CodecPolicy::SMALLEST);
    let mut outbox = Outbox::<96>::new();
    let mut scratch = Scratch::<SB>::new();
    for k in 0..N as u32 {
        batcher.push(&(k, k as i32, WiredOpaque::new(k as u8)));
    }
    batcher.flush();
    let mut rows = Vec::new();
    while batcher.has_sealed() {
        let done = outbox
            .push_rows_from(&mut batcher.consumer(), 0b11, &SLOTS, &mut scratch)
            .expect("every value serializes");
        assert!(
            done.rows > 0 && done.lost == 0 && done.dropped == 0,
            "{done:?}"
        );
        while let Some(batch) = outbox.oldest() {
            rows.extend(decode::<u32>(batch.time));
            outbox.remove_oldest();
        }
    }
    assert_eq!(rows, (0..N as u32).collect::<Vec<_>>());
}
