//! Streams: numbers a firmware pushes and clients plot.
//!
//! - [Stream::push] is called from any context, never waits, and copies one item in a critical section. With the
//!   queue full the item is dropped and counted.
//! - While clients have the stream open, the server's poll sends what waits to each of them, a batch at a time, at the
//!   rate of [Item::batched](crate::Item::batched). A queue that is half full is sent earlier.
//! - With no client the poll empties the queue, so a client that opens the stream gets fresh items.
//! - Each batch tells the items dropped before it: `ww stream` and the client libraries show them as a gap.
//! - A close, a lost link and an unloaded module end it for that client. One that comes back with its position gets the
//!   gap told too.
//!
//! The registry sees a stream as a [StreamSource]. One over memory of another kind keeps its places with a [Backlog] and
//! writes its batches with [write_items].

use core::cell::{Cell, RefCell};

use critical_section::Mutex;
use shrink_wrap::series::{Level, RawPlain, Series, SeriesColumns};
use shrink_wrap::{BufWriter, Error};

use crate::value::{Shape, Value};

/// Items of one batch at most: a poll copies this many to the stack.
pub const BATCH_ITEMS_MAX: usize = 32;

/// A queue of `N` numbers in a `static`, filled by the firmware and emptied by the server's poll.
///
/// `T` is `bool`, a plain number or one with a unit. A queue holds what comes between two batches twice: 100 for 1000
/// items a second and a batch every 50 ms.
///
/// ```
/// use ww_registry::{Celsius, stream::Stream};
///
/// static TEMPERATURE: Stream<Celsius, 100> = Stream::new();
///
/// assert!(TEMPERATURE.push(21.5));
/// ```
pub struct Stream<T: Value, const N: usize> {
    backlog: Mutex<Cell<Backlog>>,
    items: Mutex<RefCell<[Option<T::Raw>; N]>>,
}

/// The oldest items of a stream that go into one event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Batch {
    /// Items, [BATCH_ITEMS_MAX] at most; 0 when nothing waits or not even one fits.
    pub items: usize,
    /// Items dropped right before the first of them.
    pub lost: u32,
    /// The queue is half full: the batch doesn't wait for its time.
    pub is_pressing: bool,
}

/// A stream without the type of its items.
///
/// Only the server's poll calls [waiting](Self::waiting), [write](Self::write), [remove](Self::remove) and
/// [clear](Self::clear), one after another, while the firmware may push at any time.
pub trait StreamSource: Sync {
    /// How clients see an item: a `bool` or a number.
    fn shape(&self) -> Shape;

    /// The next batch: the oldest items without a gap between them, as many as take `len_max` bytes at most.
    fn waiting(&self, len_max: usize) -> Batch;

    /// Write the oldest `items` items as a `Series` of them, what [write_items] does. They stay in the queue.
    ///
    /// # Errors
    ///
    /// When they don't fit.
    fn write(&self, items: usize, batch: &mut BufWriter<'_>) -> Result<(), Error>;

    /// Take a batch that was sent out of the queue.
    fn remove(&self, batch: Batch);

    /// Empty the queue. Gives the number of items that nobody got: those that waited and those dropped before them.
    fn clear(&self) -> u32;

    /// Items dropped since the start because the queue was full; stays at the largest number.
    fn dropped(&self) -> u32;
}

/// Which places of a stream's queue hold items, and where items are missing: the counting of a [Stream], for a
/// [StreamSource] over memory of another kind. Its owner keeps it under the same lock as the items.
///
/// A new one is all zeros.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Backlog {
    first: usize,
    len: usize,
    /// Items dropped since the last batch, and how many items that wait are older than them.
    gap: u32,
    before_gap: usize,
    dropped: u32,
}

impl Backlog {
    /// An empty queue.
    pub const fn new() -> Self {
        Backlog {
            first: 0,
            len: 0,
            gap: 0,
            before_gap: 0,
            dropped: 0,
        }
    }

    /// The place among `places` for a new item, `None` when all are taken: the item is dropped and counted.
    pub fn push(&mut self, places: usize) -> Option<usize> {
        if self.len < places {
            let place = self.place(self.len, places);
            self.len += 1;
            return Some(place);
        }
        self.dropped = self.dropped.saturating_add(1);
        // two gaps at once are told as one, at the older place
        if self.gap == 0 {
            self.before_gap = self.len;
        }
        self.gap = self.gap.saturating_add(1);
        None
    }

    /// The place among `places` of the item number `at`, counted from the oldest.
    pub fn place(&self, at: usize, places: usize) -> usize {
        // both are below the length, so one subtraction does for a division
        let place = self.first + at;
        place.checked_sub(places).unwrap_or(place)
    }

    /// The next batch out of `places`, of `items_max` items at most.
    pub fn batch(&self, places: usize, items_max: usize) -> Batch {
        let is_after_gap = self.gap > 0 && self.before_gap == 0;
        let together = match self.gap > 0 && !is_after_gap {
            true => self.before_gap,
            false => self.len,
        };
        Batch {
            items: together.min(items_max).min(BATCH_ITEMS_MAX),
            lost: if is_after_gap { self.gap } else { 0 },
            is_pressing: self.len > 0 && self.len >= places / 2,
        }
    }

    /// Take `batch` out of `places`.
    pub fn remove(&mut self, places: usize, batch: Batch) {
        let items = batch.items.min(self.len);
        self.first = self.place(items, places);
        self.len -= items;
        if self.gap > 0 && self.before_gap == 0 {
            // what was dropped since the batch was made comes after all that waits: the queue was full
            self.gap = self.gap.saturating_sub(batch.lost);
            self.before_gap = self.len;
        } else {
            self.before_gap = self.before_gap.saturating_sub(items);
        }
    }

    /// Forget what waits and the gap in it, and give the number of both.
    pub fn clear(&mut self) -> u32 {
        let waiting = u32::try_from(self.len).unwrap_or(u32::MAX);
        let gone = waiting.saturating_add(self.gap);
        *self = Backlog {
            dropped: self.dropped,
            ..Backlog::new()
        };
        gone
    }

    /// Items dropped since the start; stays at the largest number.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }
}

/// The most items, up to `items_max`, whose batch takes `len_max` bytes at most.
pub fn items_that_fit<R: for<'i> SeriesColumns<'i>>(items_max: usize, len_max: usize) -> usize {
    let fits = |items: &usize| Series::<R>::max_bytes(*items).is_some_and(|len| len <= len_max);
    (1..=items_max.min(BATCH_ITEMS_MAX))
        .rev()
        .find(fits)
        .unwrap_or(0)
}

/// Write `items` as a batch: the bytes of a `Series` with every number at its full width, the cheapest to write.
///
/// # Errors
///
/// When they don't fit.
pub fn write_items<'a, R: for<'i> SeriesColumns<'i> + 'a>(
    items: impl Iterator<Item = &'a R> + Clone,
    batch: &mut BufWriter<'_>,
) -> Result<(), Error> {
    let Ok(count) = u32::try_from(items.clone().count()) else {
        return Err(Error::LenTooLong);
    };
    batch.write_unib32(count)?;
    if count > 0 {
        let column = items.map(|item| (item, false));
        R::write_group(column, batch, &RawPlain, Level::Outermost)?;
    }
    batch.align_byte();
    Ok(())
}

impl<T: Value, const N: usize> Stream<T, N> {
    /// An empty queue.
    pub const fn new() -> Self {
        const { assert!(N > 0, "a queue of one item at least") };
        Stream {
            backlog: Mutex::new(Cell::new(Backlog::new())),
            items: Mutex::new(RefCell::new([None; N])),
        }
    }

    /// Queue an item, as a plain number for a type with a unit. `false`: the queue was full, the item is dropped
    /// and counted.
    pub fn push(&self, raw: T::Raw) -> bool {
        critical_section::with(|cs| {
            let backlog = self.backlog.borrow(cs);
            let mut now = backlog.get();
            let place = now.push(N);
            backlog.set(now);
            let mut items = self.items.borrow_ref_mut(cs);
            match place.and_then(|place| items.get_mut(place)) {
                Some(item) => {
                    *item = Some(raw);
                    true
                }
                None => false,
            }
        })
    }

    fn backlog(&self) -> Backlog {
        critical_section::with(|cs| self.backlog.borrow(cs).get())
    }

    fn change<R>(&self, change: impl FnOnce(&mut Backlog) -> R) -> R {
        critical_section::with(|cs| {
            let backlog = self.backlog.borrow(cs);
            let mut now = backlog.get();
            let result = change(&mut now);
            backlog.set(now);
            result
        })
    }
}

impl<T: Value, const N: usize> Default for Stream<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> StreamSource for Stream<T, N>
where
    T: Value<Raw: for<'i> SeriesColumns<'i>>,
{
    fn shape(&self) -> Shape {
        T::SHAPE
    }

    fn waiting(&self, len_max: usize) -> Batch {
        let batch = self.backlog().batch(N, BATCH_ITEMS_MAX);
        Batch {
            items: items_that_fit::<T::Raw>(batch.items, len_max),
            ..batch
        }
    }

    // the poll is the only one that takes items out, so those that wait stay as they are between two sections
    fn write(&self, items: usize, batch: &mut BufWriter<'_>) -> Result<(), Error> {
        let backlog = self.backlog();
        let mut copy: [Option<T::Raw>; BATCH_ITEMS_MAX] = [None; BATCH_ITEMS_MAX];
        for (at, item) in copy.iter_mut().enumerate().take(items) {
            let place = backlog.place(at, N);
            *item = critical_section::with(|cs| {
                self.items.borrow_ref(cs).get(place).copied().flatten()
            });
        }
        write_items(copy.iter().flatten(), batch)
    }

    fn remove(&self, batch: Batch) {
        self.change(|backlog| backlog.remove(N, batch));
    }

    fn clear(&self) -> u32 {
        self.change(Backlog::clear)
    }

    fn dropped(&self) -> u32 {
        self.backlog().dropped()
    }
}

#[cfg(test)]
mod tests {
    use shrink_wrap::prelude::*;

    use super::*;

    /// Take the next batch of `stream`: its items and those lost before them.
    fn next<const N: usize>(stream: &Stream<u16, N>, len_max: usize) -> (Vec<u16>, u32) {
        let batch = stream.waiting(len_max);
        let mut buf = [0u8; 128];
        let mut wr = BufWriter::new(&mut buf);
        stream.write(batch.items, &mut wr).expect("it fits");
        let bytes = wr.finish().expect("it fits");
        assert!(bytes.len() <= len_max, "{} bytes", bytes.len());
        let items = Series::<u16>::from_ww_bytes(bytes).expect("a series");
        stream.remove(batch);
        (items.iter().collect(), batch.lost)
    }

    /// Items come out in their order, a full queue drops the new one, and the next batch after the gap tells it.
    #[test]
    fn a_full_queue_drops_and_counts() {
        static TEMP: Stream<u16, 3> = Stream::new();
        assert_eq!(
            [1, 2, 3, 4, 5].map(|x| TEMP.push(x)),
            [true, true, true, false, false]
        );
        assert_eq!(TEMP.dropped(), 2);
        let two = Series::<u16>::max_bytes(2).expect("a bound");
        assert_eq!(next(&TEMP, two), (vec![1, 2], 0), "a short buffer");
        assert!(TEMP.push(6));
        assert_eq!(next(&TEMP, 128), (vec![3], 0), "up to the gap");
        assert_eq!(next(&TEMP, 128), (vec![6], 2));
        assert_eq!(next(&TEMP, 128), (vec![], 0));
        assert_eq!(TEMP.waiting(1).items, 0, "nothing waits");
        assert!(TEMP.push(7));
        assert_eq!(TEMP.waiting(1).items, 0, "not even one fits");
        assert_eq!(TEMP.clear(), 1);
        assert_eq!(TEMP.dropped(), 2, "nobody wanted that one");
    }

    /// An item dropped while a batch is on its way is told by a later one.
    #[test]
    fn a_drop_between_two_steps_is_counted() {
        static TEMP: Stream<u16, 2> = Stream::new();
        for x in 1..=3 {
            TEMP.push(x);
        }
        assert_eq!(next(&TEMP, 128), (vec![1, 2], 0));
        assert!(TEMP.push(4) && TEMP.push(5));
        let batch = TEMP.waiting(128);
        assert_eq!((batch.items, batch.lost), (2, 1));
        assert!(!TEMP.push(6), "full until the batch is sent");
        TEMP.remove(batch);
        assert!(TEMP.push(7));
        assert_eq!(next(&TEMP, 128), (vec![7], 1));
    }

    /// The bytes of a batch are those of the `Series` a generated server sends.
    #[test]
    fn a_batch_is_a_series() {
        fn check<R>(items: &[R])
        where
            R: for<'i> SeriesColumns<'i>,
        {
            let (mut ours, mut theirs) = ([0u8; 128], [0u8; 128]);
            let mut wr = BufWriter::new(&mut ours);
            write_items(items.iter(), &mut wr).expect("it fits");
            let series = Series::with_policy(items, RawPlain);
            assert_eq!(
                wr.finish().expect("it fits"),
                series.to_ww_bytes(&mut theirs).expect("it fits")
            );
        }
        check::<f32>(&[]);
        check(&[20.0f32, 21.5, f32::NAN]);
        check(&[-1i16, 0, i16::MAX]);
        check(&[u64::MAX, 1]);
        check(&[true, true, false]);
    }
}
