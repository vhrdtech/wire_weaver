//! What a push of a level's sealed rows into its outbox costs (API-39, `Outbox::push_rows_from`), Cortex-M3: a batch
//! that fits the free room, one that drops an older batch of its size, one that drops many small ones, one that is
//! split because it is bigger than the outbox, and one of which not even a row fits. The level has a time and four
//! values of the motor demo's FOC signals ([foc_signals]), [N] rows a batch, in a few [Shape]s. Run under
//! `qemu_icount`: the first `mark_start`/`mark_end` pair is calibration, then one pair per case, in the order the bin
//! prints them (`bracket=..` lines, with what the push did and a hash of what the outbox holds). A fault exits QEMU
//! with an error instead of looping.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../foc_signals.rs"]
#[allow(dead_code)]
mod foc_signals;

use core::fmt::Write;
use core::ops::Range;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::{debug, hio};
use foc_signals as sig;
use static_cell::StaticCell;
use wire_weaver::shrink_wrap::Error;
use wire_weaver::shrink_wrap::series::{SeriesPolicy, SeriesStore};
use ww_si::{Ampere, Second, Volt};
use ww_stream::batch::{
    Batcher, Columns, DEFAULT_POLICY, LevelRow, Outbox, Scratch, column_bits, scratch_bytes,
};

/// Rows of a batch.
const N: usize = 32;
/// The value columns and their slots.
const ALL: Columns = 0b1111;
const SLOTS: [u16; 4] = [0, 1, 2, 3];
const SB: usize = scratch_bytes::<Second>(N);

type Row = (Second, Ampere, Ampere, Volt, i32);

/// [Row] with its [LevelRow], which the orphan rule doesn't allow on the tuple.
struct Foc(Row);

impl SeriesStore for Foc {
    type Store<const M: usize> = <Row as SeriesStore>::Store<M>;

    fn empty_store<const M: usize>() -> Self::Store<M> {
        Row::empty_store::<M>()
    }

    fn set<const M: usize>(store: &mut Self::Store<M>, i: usize, item: &Self) {
        Row::set::<M>(store, i, &item.0);
    }

    fn get<const M: usize>(store: &Self::Store<M>, i: usize) -> Self {
        Foc(Row::get::<M>(store, i))
    }
}

impl LevelRow for Foc {
    const COLUMNS: usize = 4;
    const TIME_BITS: (usize, usize) = column_bits::<Second>();
    const COLUMN_BITS: &'static [(usize, usize)] = &[
        column_bits::<Ampere>(),
        column_bits::<Ampere>(),
        column_bits::<Volt>(),
        column_bits::<i32>(),
    ];

    fn encode_column<P: SeriesPolicy + Copy, const M: usize, const B: usize>(
        store: &Self::Store<M>,
        rows: Range<usize>,
        column: Option<usize>,
        policy: P,
        scratch: &mut Scratch<B>,
        buf: Option<&mut [u8]>,
    ) -> Result<usize, Error> {
        match column {
            None => scratch.encode_column::<Second, P, M>(&store.0, rows, policy, buf),
            Some(0) => scratch.encode_column::<Ampere, P, M>(&store.1, rows, policy, buf),
            Some(1) => scratch.encode_column::<Ampere, P, M>(&store.2, rows, policy, buf),
            Some(2) => scratch.encode_column::<Volt, P, M>(&store.3, rows, policy, buf),
            Some(3) => scratch.encode_column::<i32, P, M>(&store.4, rows, policy, buf),
            Some(_) => Err(Error::OutOfBoundsWriteU8),
        }
    }
}

type Rows = Batcher<Foc, N>;

/// The values of a measured batch.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// The recorded signals.
    Foc,
    /// The first current changes its prefix, so its column is rebuilt item by item.
    Walk,
    /// Values without any order: the biggest columns, so the most writes of one while small batches make room.
    Noise,
}

/// Seals `n` rows from row `first` on.
fn seal(rows: &mut Rows, first: usize, n: usize, shape: Shape) {
    let mut noise = 0x9E37_79B9u32;
    let mut next = || {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        noise as i32
    };
    for i in first..first + n {
        let k = i % sig::I_A.len();
        if shape == Shape::Noise {
            rows.push(&Foc((
                Second::micro(next() as u32),
                Ampere::milli(next()),
                Ampere::milli(next()),
                Volt::milli(next()),
                next(),
            )));
            continue;
        }
        let i_a = if shape == Shape::Walk && i % N >= N / 2 {
            Ampere::micro(sig::I_A[k])
        } else {
            Ampere::milli(sig::I_A[k])
        };
        rows.push(&Foc((
            Second::micro(sig::T0_US.wrapping_add(i as u32 * sig::DT_US)),
            i_a,
            Ampere::milli(sig::I_B[k]),
            Volt::milli(sig::V_D[k]),
            i as i32,
        )));
    }
    rows.flush();
}

#[inline(never)]
fn mark_start() {
    unsafe { core::arch::asm!("nop", options(nostack, preserves_flags)) }
}

#[inline(never)]
fn mark_end() {
    unsafe { core::arch::asm!("nop", "nop", options(nostack, preserves_flags)) }
}

struct Bench {
    out: hio::HostStream,
    n: usize,
    rows: &'static mut Rows,
    scratch: &'static mut Scratch<SB>,
}

impl Bench {
    /// Fills a fresh outbox with `older` batches of `older_rows` rows and `older_columns`, then measures the push of
    /// one batch of [N] rows with every column.
    fn case<const BYTES: usize>(
        &mut self,
        name: &str,
        outbox: &mut Outbox<BYTES>,
        (older, older_rows, older_columns): (usize, usize, Columns),
        shape: Shape,
    ) {
        outbox.clear();
        for i in 0..older {
            seal(self.rows, i * older_rows, older_rows, Shape::Foc);
            outbox
                .push_rows_from(
                    &mut self.rows.consumer(),
                    older_columns,
                    &SLOTS,
                    self.scratch,
                )
                .unwrap_or_else(|_| panic!("older batch"));
        }
        let before = outbox.len();
        seal(self.rows, 0, N, shape);
        let mut consumer = self.rows.consumer();
        mark_start();
        let done = outbox.push_rows_from(&mut consumer, ALL, &SLOTS, self.scratch);
        mark_end();
        let done = done.unwrap_or_else(|_| panic!("push"));
        consumer.discard_sealed();
        let mut hash = 0x811c_9dc5u32;
        let mut add = |bytes: &[u8]| {
            for b in bytes {
                hash = (hash ^ *b as u32).wrapping_mul(0x0100_0193);
            }
        };
        for b in outbox.batches() {
            add(b.time);
            b.columns().for_each(|c| add(c.bytes));
        }
        writeln!(
            self.out,
            "bracket={} {name} k={before} older batches={} rows={} dropped={} lost={} used={} hash={hash:08x}",
            self.n,
            done.batches,
            done.rows,
            done.dropped,
            done.lost,
            outbox.used_bytes(),
        )
        .unwrap();
        self.n += 1;
    }
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {}
}

#[entry]
fn main() -> ! {
    static ROWS: StaticCell<Rows> = StaticCell::new();
    static SCRATCH: StaticCell<Scratch<SB>> = StaticCell::new();
    static BIG: StaticCell<Outbox<1024>> = StaticCell::new();
    static MEDIUM: StaticCell<Outbox<900>> = StaticCell::new();
    static SMALL: StaticCell<Outbox<160>> = StaticCell::new();
    static TINY: StaticCell<Outbox<32>> = StaticCell::new();
    let mut bench = Bench {
        out: hio::hstdout().unwrap(),
        n: 0,
        rows: Batcher::init_rows(ROWS.uninit(), DEFAULT_POLICY),
        scratch: SCRATCH.init(Scratch::new()),
    };
    let big = Outbox::init(BIG.uninit());
    let medium = Outbox::init(MEDIUM.uninit());
    let small = Outbox::init(SMALL.uninit());
    let tiny = Outbox::init(TINY.uninit());
    mark_start();
    mark_end();
    // the worst case fits; only the batch itself does; one older batch of the same size goes; many small ones go
    bench.case("fits, empty outbox", big, (0, 0, 0), Shape::Foc);
    bench.case("fits the free room", big, (2, N, ALL), Shape::Foc);
    bench.case("full, drops same size", big, (8, N, ALL), Shape::Foc);
    bench.case("full, drops one-row batches", big, (60, 1, 0b1), Shape::Foc);
    bench.case("full, drops same size, walk", big, (8, N, ALL), Shape::Walk);
    bench.case(
        "full, noise drops one-row batches",
        medium,
        (60, 1, 0b1),
        Shape::Noise,
    );
    bench.case("split", small, (0, 0, 0), Shape::Foc);
    bench.case("full, then split", small, (6, 1, 0b1), Shape::Foc);
    bench.case("split, walk", small, (0, 0, 0), Shape::Walk);
    bench.case("split, noise", small, (0, 0, 0), Shape::Noise);
    bench.case("no row fits", tiny, (0, 0, 0), Shape::Foc);
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
