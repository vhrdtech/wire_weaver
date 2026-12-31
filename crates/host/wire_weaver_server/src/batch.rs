//! Batched streams served from a local trait (CLT-89): the trait gives one item at a time, the connection packs
//! them into batches as a device's batcher does (API-41) and sends one batch per event. A batch is sent when it
//! holds [BatchLimits::items_max] items, when its first item is as old as the host's granted max age, when the
//! next item doesn't continue it (a counted or reliable stream's jump, drop or clock restart), and when the items
//! end. A batch longer than the link's message limit goes out in the longest parts that fit.
//!
//! [Pumps::add_batched](crate::Pumps::add_batched) and
//! [Pumps::add_positioned_batched](crate::Pumps::add_positioned_batched) add such a pump.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::stream::{Stream, StreamExt};
use wire_weaver::call::Error as CallError;
use wire_weaver::grow::GrowBuffer;
use wire_weaver::shrink_wrap::Error as ShrinkWrapError;
use wire_weaver::stream::{Positioned, TimePoint, Timed};
use ww_client_server::stream::StreamHead;
use ww_client_server::ww_si::Micros;
use ww_device::Instant;
use ww_stream::batch::{DEFAULT_BATCH, MAX_BATCH, MaxAgeBounds};

use crate::pump::{Polled, Pump};

/// How a server batches the items of its batched streams:
/// [Serves::batch_limits](crate::Serves::batch_limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchLimits {
    /// Items of one batch, at most: a batch this full is sent.
    pub items_max: usize,
    /// The max ages a host may ask for, and what it gets when it asks for none.
    pub max_age: MaxAgeBounds,
}

impl BatchLimits {
    /// [DEFAULT_BATCH] items, [MaxAgeBounds::DEFAULT], as a device's batcher.
    pub const DEFAULT: BatchLimits = BatchLimits {
        items_max: DEFAULT_BATCH,
        max_age: MaxAgeBounds::DEFAULT,
    };

    /// Batches of at most `items_max` items (1 to [MAX_BATCH]), max ages within `max_age`.
    pub const fn new(items_max: usize, max_age: MaxAgeBounds) -> Self {
        let items_max = if items_max == 0 {
            1
        } else if items_max > MAX_BATCH {
            MAX_BATCH
        } else {
            items_max
        };
        BatchLimits { items_max, max_age }
    }

    /// The max age a host asking for `requested` gets: the generated `max_age_<name>` handler.
    pub fn grant(&self, requested: Option<Micros<u32>>) -> Micros<u32> {
        Micros::new(self.max_age.grant(requested.map(|age| age.get())))
    }

    /// When a stream granted `max_age` sends its batches.
    pub fn seal(&self, max_age: Micros<u32>) -> BatchSeal {
        BatchSeal {
            items_max: self.items_max,
            max_age: Duration::from_micros(u64::from(max_age.get())),
        }
    }
}

impl Default for BatchLimits {
    fn default() -> Self {
        BatchLimits::DEFAULT
    }
}

/// When one stream's batch is sent: full, or as old as its max age.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchSeal {
    /// Items of a full batch.
    pub items_max: usize,
    /// Age of a batch's first item at which the batch is sent.
    pub max_age: Duration,
}

/// The items of a counted or reliable timed batched stream in the wire's form, each through [timed_positioned].
pub fn timed_items<T, Tm, S>(
    items: S,
) -> impl Stream<Item = Result<Positioned<Timed<T, Tm>>, CallError>> + Unpin + use<T, Tm, S>
where
    Tm: TimePoint,
    S: Stream<Item = Result<Positioned<T, Tm::Full>, CallError>> + Unpin,
{
    items.map(|item| item.and_then(timed_positioned::<T, Tm>))
}

/// The item of a counted or reliable timed batched stream in the wire's form: its time, the low bits of the full
/// point the trait gives, moved into the item (no head has a time). An item without a time is an error: the
/// stream's last.
///
/// # Errors
///
/// An item without a time.
pub fn timed_positioned<T, Tm: TimePoint>(
    item: Positioned<T, Tm::Full>,
) -> Result<Positioned<Timed<T, Tm>>, CallError> {
    item.try_map_timed(|t, value| match t {
        Some(t) => Ok((None, Timed::new(Tm::low(t), value))),
        None => Err(CallError::internal(
            "an item of a timed batched stream without a time",
        )),
    })
}

/// The item of a plain timed batched stream in the wire's form: the low bits of the full point the trait gives.
pub fn timed_plain<T, Tm: TimePoint>(item: Timed<T, Tm::Full>) -> Timed<T, Tm> {
    Timed::new(Tm::low(item.t), item.value)
}

/// A batched stream's pump: `S` the boxed stream of its items, each with its head when the stream is counted or
/// reliable, `F` the serializer of a batch's event, `E` of the event after the items end.
pub(crate) struct Batches<S, W, F, E> {
    items: Option<S>,
    seal: BatchSeal,
    /// The batch being filled or sent.
    batch: Vec<W>,
    /// The head of the batch's first item, None for a plain stream.
    head: Option<StreamHead>,
    /// When the batch's first item came.
    opened: Option<Instant>,
    /// The batch is complete: it is sent, in parts if it must, before another item is taken.
    sealed: bool,
    /// The item that didn't continue the sealed batch: the next one's first.
    carry: Option<(Option<StreamHead>, W)>,
    /// The live run starts here: a batch of the backfill run ends before it.
    live_from: Option<u64>,
    ser: F,
    /// Sent once after the items ended.
    end: Option<E>,
}

impl<S, W, F, E> Batches<S, W, F, E> {
    pub(crate) fn new(items: S, seal: BatchSeal, ser: F, end: Option<E>) -> Self {
        Batches {
            items: Some(items),
            seal,
            batch: Vec::with_capacity(seal.items_max),
            head: None,
            opened: None,
            sealed: false,
            carry: None,
            live_from: None,
            ser,
            end,
        }
    }

    /// No batch goes on across `live_from`, where the live run starts after a backfill run.
    pub(crate) fn split_at(mut self, live_from: Option<u64>) -> Self {
        self.live_from = live_from;
        self
    }

    /// When the open batch is due by age, None without one or once it is sealed.
    fn due(&self) -> Option<Instant> {
        if self.sealed {
            return None;
        }
        self.opened.map(|at| at + self.seal.max_age)
    }

    /// Put `item` into the batch, the first of a new one when it is empty; seal it when full.
    fn take(&mut self, head: Option<StreamHead>, item: W, now: Instant) {
        if self.batch.is_empty() {
            self.head = head;
            self.opened = Some(now);
        }
        self.batch.push(item);
        if self.batch.len() >= self.seal.items_max {
            self.sealed = true;
        }
    }

    /// Whether an item with `head` continues the open batch: always on a plain stream; on a positioned one the next
    /// position in the same run, one unit, nothing lost and no clock restart before it.
    fn continues(&self, head: Option<&StreamHead>) -> bool {
        match (&self.head, head) {
            (None, None) => true,
            (Some(first), Some(next)) => {
                next.pos == first.pos + self.batch.len() as u64
                    && Some(next.pos) != self.live_from
                    && next.units == 1
                    && next.lost.is_none()
                    && next.ext.is_none()
            }
            _ => false,
        }
    }

    /// The head of the batch's first `n` items.
    fn head_of(&self, n: usize) -> Option<StreamHead> {
        self.head.map(|first| StreamHead {
            units: n as u64,
            ..first
        })
    }

    /// The batch's first `n` items left: the rest is a batch whose first item is the next position, with nothing
    /// lost before it.
    fn sent(&mut self, n: usize) {
        self.batch.drain(..n);
        if let Some(head) = self.head.as_mut() {
            head.pos += n as u64;
            head.lost = None;
            head.ext = None;
        }
        if self.batch.is_empty() {
            self.sealed = false;
            self.head = None;
            self.opened = None;
        }
    }
}

impl<S, W, F, E> Batches<S, W, F, E>
where
    F: FnMut(Option<&StreamHead>, &[W], &mut [u8]) -> Result<usize, ShrinkWrapError>,
{
    /// Serialize the sealed batch into `buf`: whole, or the longest start of it that fits, the rest sent next. An
    /// item too long alone is skipped (its error returned), as a plain pump skips it.
    fn send(&mut self, buf: &mut GrowBuffer) -> Result<usize, ShrinkWrapError> {
        let n = self.batch.len();
        let head = self.head_of(n);
        let err = match buf.write(|buf| (self.ser)(head.as_ref(), &self.batch, buf)) {
            Ok(len) => {
                self.sent(n);
                return Ok(len);
            }
            Err(e) => e,
        };
        // the longest start that fits: `fits` items do, `too_long` don't
        let (mut fits, mut too_long) = (0, n);
        while too_long - fits > 1 {
            let mid = fits + (too_long - fits) / 2;
            let head = self.head_of(mid);
            let items = &self.batch[..mid];
            if buf
                .write(|buf| (self.ser)(head.as_ref(), items, buf))
                .is_ok()
            {
                fits = mid;
            } else {
                too_long = mid;
            }
        }
        if fits == 0 {
            self.sent(1);
            return Err(err);
        }
        let head = self.head_of(fits);
        let items = &self.batch[..fits];
        let len = buf.write(|buf| (self.ser)(head.as_ref(), items, buf))?;
        self.sent(fits);
        Ok(len)
    }
}

impl<S, W, F, E> Pump for Batches<Pin<Box<S>>, W, F, E>
where
    S: Stream<Item = (Option<StreamHead>, W)> + ?Sized,
    F: FnMut(Option<&StreamHead>, &[W], &mut [u8]) -> Result<usize, ShrinkWrapError>,
    E: FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
{
    fn poll_event(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut GrowBuffer,
        now: Instant,
    ) -> Poll<Option<Polled>> {
        loop {
            if self.sealed {
                return Poll::Ready(Some(Polled::Event(self.send(buf))));
            }
            if let Some((head, item)) = self.carry.take() {
                self.take(head, item, now);
                continue;
            }
            let Some(items) = self.items.as_mut() else {
                if self.batch.is_empty() {
                    return Poll::Ready(self.end.take().map(|end| Polled::Event(buf.write(end))));
                }
                self.sealed = true;
                continue;
            };
            match items.as_mut().poll_next(cx) {
                Poll::Ready(Some((head, item))) => {
                    if self.batch.is_empty() || self.continues(head.as_ref()) {
                        self.take(head, item, now);
                    } else {
                        self.carry = Some((head, item));
                        self.sealed = true;
                    }
                }
                Poll::Ready(None) => self.items = None,
                Poll::Pending => {
                    if self.due().is_some_and(|at| now >= at) {
                        self.sealed = true;
                        continue;
                    }
                    return Poll::Pending;
                }
            }
        }
    }

    fn wake(&self) -> Option<Instant> {
        self.due()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::task::Waker;

    type Ser = fn(Option<&StreamHead>, &[u8], &mut [u8]) -> Result<usize, ShrinkWrapError>;
    type End = fn(&mut [u8]) -> Result<usize, ShrinkWrapError>;

    /// A batch as `[pos or 0xff, items...]`; too long past `buf`.
    fn ser(
        head: Option<&StreamHead>,
        items: &[u8],
        buf: &mut [u8],
    ) -> Result<usize, ShrinkWrapError> {
        let len = items.len() + 1;
        if len > buf.len() {
            return Err(ShrinkWrapError::OutOfBoundsWriteRawSlice);
        }
        buf[0] = head.map_or(0xff, |h| h.pos as u8);
        buf[1..len].copy_from_slice(items);
        Ok(len)
    }

    fn seal(items_max: usize, max_age: Duration) -> BatchSeal {
        BatchSeal { items_max, max_age }
    }

    fn head(pos: u64) -> StreamHead {
        StreamHead {
            pos,
            units: 1,
            lost: None,
            t: None,
            ext: None,
        }
    }

    /// The events `pump` sends at `now`, polled until it waits or ends.
    fn drain<S>(
        pump: &mut Batches<Pin<Box<S>>, u8, Ser, End>,
        now: Instant,
        buf_len: usize,
    ) -> Vec<Vec<u8>>
    where
        S: Stream<Item = (Option<StreamHead>, u8)> + ?Sized,
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut buf = GrowBuffer::new(buf_len);
        let mut events = vec![];
        loop {
            match pump.poll_event(&mut cx, &mut buf, now) {
                Poll::Ready(Some(Polled::Event(Ok(len)))) => {
                    events.push(buf.bytes()[..len].to_vec())
                }
                Poll::Ready(Some(Polled::Event(Err(_)))) => events.push(vec![]),
                Poll::Ready(Some(Polled::Changed)) => unreachable!("a batch pump has no watch"),
                Poll::Ready(None) | Poll::Pending => return events,
            }
        }
    }

    fn plain(items: Vec<u8>) -> Pin<Box<dyn Stream<Item = (Option<StreamHead>, u8)>>> {
        Box::pin(stream::iter(items.into_iter().map(|i| (None, i))))
    }

    #[test]
    fn full_batches_then_the_rest_at_the_end() {
        let mut pump: Batches<_, u8, Ser, End> = Batches::new(
            plain(vec![1, 2, 3, 4, 5]),
            seal(2, Duration::from_millis(100)),
            ser,
            None,
        );
        let events = drain(&mut pump, Instant::from_micros(0), 64);
        assert_eq!(events, [vec![0xff, 1, 2], vec![0xff, 3, 4], vec![0xff, 5]]);
    }

    type Item = (Option<StreamHead>, u8);
    type QueuedPump = Batches<Pin<Box<Queue>>, u8, Ser, End>;

    /// Items pushed by the test, pending while there are none.
    #[derive(Clone, Default)]
    struct Queue(Rc<RefCell<VecDeque<Item>>>);

    impl Queue {
        fn push(&self, head: Option<StreamHead>, item: u8) {
            self.0.borrow_mut().push_back((head, item));
        }
    }

    impl Stream for Queue {
        type Item = Item;

        fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.0.borrow_mut().pop_front() {
                Some(item) => Poll::Ready(Some(item)),
                None => Poll::Pending,
            }
        }
    }

    fn queued(items_max: usize, max_age: Duration) -> (Queue, QueuedPump) {
        let queue = Queue::default();
        let pump = Batches::new(
            Box::pin(queue.clone()),
            seal(items_max, max_age),
            ser as Ser,
            None,
        );
        (queue, pump)
    }

    fn ms(ms: u64) -> Instant {
        Instant::from_millis(ms)
    }

    #[test]
    fn items_under_max_age_apart_are_one_batch_sent_at_its_age() {
        let (queue, mut pump) = queued(32, Duration::from_millis(100));
        for (at, item) in [(0, 1), (30, 2), (60, 3), (90, 4)] {
            queue.push(None, item);
            assert!(
                drain(&mut pump, ms(at), 64).is_empty(),
                "nothing sent at {at} ms"
            );
            assert_eq!(
                pump.wake(),
                Some(ms(100)),
                "due when the first item is 100 ms old"
            );
        }
        assert!(drain(&mut pump, ms(99), 64).is_empty(), "not due yet");
        assert_eq!(drain(&mut pump, ms(100), 64), [vec![0xff, 1, 2, 3, 4]]);
        assert_eq!(pump.wake(), None, "no batch open");
        queue.push(None, 5);
        assert!(
            drain(&mut pump, ms(150), 64).is_empty(),
            "a new batch opens"
        );
        assert_eq!(
            pump.wake(),
            Some(ms(250)),
            "due 100 ms after its first item"
        );
    }

    #[test]
    fn a_jump_drop_or_clock_restart_starts_a_new_batch() {
        let (queue, mut pump) = queued(32, Duration::from_millis(100));
        queue.push(Some(head(0)), 10);
        queue.push(Some(head(1)), 11);
        // a jump of the position
        queue.push(Some(head(5)), 15);
        // units the device dropped before it
        queue.push(
            Some(StreamHead {
                lost: Some(2),
                ..head(8)
            }),
            18,
        );
        queue.push(Some(head(9)), 19);
        let events = drain(&mut pump, ms(0), 64);
        assert_eq!(
            events,
            [vec![0, 10, 11], vec![5, 15]],
            "sealed by the next item"
        );
        assert_eq!(drain(&mut pump, ms(100), 64), [vec![8, 18, 19]]);
    }

    #[test]
    fn a_batch_too_long_goes_out_in_parts_and_an_item_too_long_alone_is_skipped() {
        let mut pump: Batches<_, u8, Ser, End> = Batches::new(
            plain(vec![1, 2, 3, 4, 5]),
            seal(32, Duration::from_millis(100)),
            ser,
            None,
        );
        // three items and the head byte fit
        let events = drain(&mut pump, ms(0), 4);
        assert_eq!(events, [vec![0xff, 1, 2, 3], vec![0xff, 4, 5]]);
        let mut pump: Batches<_, u8, Ser, End> = Batches::new(
            plain(vec![1, 2]),
            seal(32, Duration::from_millis(100)),
            ser,
            None,
        );
        assert_eq!(
            drain(&mut pump, ms(0), 1),
            vec![Vec::<u8>::new(); 2],
            "each item skipped"
        );
    }

    #[test]
    fn the_rest_of_a_positioned_batch_continues_its_positions() {
        let (queue, mut pump) = queued(32, Duration::from_millis(100));
        for pos in 0..5 {
            queue.push(Some(head(pos)), pos as u8);
        }
        assert!(
            drain(&mut pump, ms(0), 4).is_empty(),
            "the batch waits for its age"
        );
        assert_eq!(
            drain(&mut pump, ms(100), 4),
            [vec![0, 0, 1, 2], vec![3, 3, 4]],
            "the second part starts at position 3"
        );
    }

    #[test]
    fn the_end_event_follows_the_last_batch() {
        let end: End = |buf| {
            buf[0] = 0xee;
            Ok(1)
        };
        let mut pump: Batches<_, u8, Ser, End> = Batches::new(
            plain(vec![1, 2, 3]),
            seal(32, Duration::from_millis(100)),
            ser,
            Some(end),
        );
        assert_eq!(
            drain(&mut pump, ms(0), 64),
            [vec![0xff, 1, 2, 3], vec![0xee]]
        );
    }

    #[test]
    fn limits_grant_within_bounds() {
        let limits = BatchLimits::new(0, MaxAgeBounds::new(1_000, 10_000, 50_000));
        assert_eq!(limits.items_max, 1, "at least one item");
        assert_eq!(limits.grant(None).get(), 10_000);
        assert_eq!(limits.grant(Some(Micros::new(10))).get(), 1_000);
        assert_eq!(limits.grant(Some(Micros::new(90_000))).get(), 50_000);
        assert_eq!(
            limits.seal(Micros::new(20_000)).max_age,
            Duration::from_millis(20)
        );
        assert_eq!(
            BatchLimits::new(usize::MAX, MaxAgeBounds::DEFAULT).items_max,
            MAX_BATCH
        );
    }
}
