//! Streams: numbers a firmware pushes and clients plot. The queue is here, serving it is SRV-124.
//!
//! # Contract
//!
//! - [Stream::push] is called from any context, never waits, and copies one item in a critical section. With the
//!   queue full the item is dropped and counted.
//! - The registry sees a stream as a [StreamSource]. While clients have it open, the poll takes the items that
//!   wait, at most [StreamSource::take]'s batch at a time, and sends them to each of them. With no client the poll
//!   empties the queue, so a client that opens it gets fresh items.
//! - Closing, a lost link and an unloaded module end it; [StreamSource::dropped] goes to clients with the counters
//!   of the stream.

use core::cell::RefCell;

use critical_section::Mutex;
use shrink_wrap::BufWriter;
use ww_device::mount::flat::Refusal;

use crate::cell::too_long;
use crate::value::{Shape, Value};

/// A queue of `N` items in a `static`, filled by the firmware and emptied by the server's poll.
pub struct Stream<T: Value, const N: usize> {
    queue: Mutex<RefCell<Queue<T::Raw, N>>>,
}

struct Queue<R, const N: usize> {
    items: [Option<R>; N],
    first: usize,
    len: usize,
    dropped: u32,
}

/// A stream without the type of its items.
pub trait StreamSource: Sync {
    /// How clients see an item.
    fn shape(&self) -> Shape;

    /// Write up to `items_max` items that wait, oldest first, one after another as a list's elements are, and take
    /// them out of the queue. Gives their number; an item that doesn't fit stays.
    ///
    /// # Errors
    ///
    /// [Refusal::TooLong] when not even one fits.
    fn take(&self, items_max: usize, items: &mut BufWriter<'_>) -> Result<usize, Refusal>;

    /// Items dropped since the start because the queue was full; stays at the largest number.
    fn dropped(&self) -> u32;
}

impl<T: Value, const N: usize> Stream<T, N> {
    /// An empty queue.
    pub const fn new() -> Self {
        const { assert!(N > 0, "a queue of one item at least") };
        Stream {
            queue: Mutex::new(RefCell::new(Queue {
                items: [None; N],
                first: 0,
                len: 0,
                dropped: 0,
            })),
        }
    }

    /// Queue an item, as a plain number for a type with a unit. `false`: the queue was full, the item is dropped
    /// and counted.
    pub fn push(&self, raw: T::Raw) -> bool {
        critical_section::with(|cs| {
            let mut queue = self.queue.borrow_ref_mut(cs);
            let at = (queue.first + queue.len) % N;
            let has_room = queue.len < N;
            match queue.items.get_mut(at) {
                Some(place) if has_room => {
                    *place = Some(raw);
                    queue.len += 1;
                }
                _ => queue.dropped = queue.dropped.saturating_add(1),
            }
            has_room
        })
    }

    /// The oldest item, still in the queue.
    fn peek(&self) -> Option<T::Raw> {
        critical_section::with(|cs| {
            let queue = self.queue.borrow_ref(cs);
            (queue.len > 0)
                .then(|| queue.items.get(queue.first).copied().flatten())
                .flatten()
        })
    }

    /// Take the oldest item out.
    fn remove(&self) {
        critical_section::with(|cs| {
            let mut queue = self.queue.borrow_ref_mut(cs);
            if queue.len > 0 {
                queue.first = (queue.first + 1) % N;
                queue.len -= 1;
            }
        });
    }
}

impl<T: Value, const N: usize> Default for Stream<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Value, const N: usize> StreamSource for Stream<T, N> {
    fn shape(&self) -> Shape {
        T::SHAPE
    }

    // the poll is the only reader, so the item peeked is the one removed
    fn take(&self, items_max: usize, items: &mut BufWriter<'_>) -> Result<usize, Refusal> {
        let mut taken = 0;
        while taken < items_max
            && let Some(raw) = self.peek()
        {
            let before = items.save_state();
            if let Err(e) = T::write(&raw, items) {
                items.restore_state(before);
                return if taken > 0 {
                    Ok(taken)
                } else {
                    Err(too_long(e))
                };
            }
            self.remove();
            taken += 1;
        }
        Ok(taken)
    }

    fn dropped(&self) -> u32 {
        critical_section::with(|cs| self.queue.borrow_ref(cs).dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Items come out in their order, a full queue drops the new one and counts it, a short buffer leaves the rest.
    #[test]
    fn a_full_queue_drops_and_counts() {
        static TEMP: Stream<u16, 3> = Stream::new();
        assert_eq!(
            [1, 2, 3, 4].map(|x| TEMP.push(x)),
            [true, true, true, false]
        );
        assert_eq!(TEMP.dropped(), 1);

        let mut buf = [0u8; 5];
        let mut wr = BufWriter::new(&mut buf);
        assert_eq!(TEMP.take(8, &mut wr), Ok(2));
        assert_eq!(wr.finish().expect("two items fit"), [1, 0, 2, 0]);
        assert!(TEMP.push(5));
        let mut wr = BufWriter::new(&mut buf);
        assert_eq!(TEMP.take(1, &mut wr), Ok(1));
        assert_eq!(wr.finish().expect("an item fits"), [3, 0]);
        assert_eq!(
            TEMP.take(1, &mut BufWriter::new(&mut [0u8])),
            Err(Refusal::TooLong)
        );
        let mut wr = BufWriter::new(&mut buf);
        assert_eq!(TEMP.take(8, &mut wr), Ok(1));
        assert_eq!(wr.finish().expect("an item fits"), [5, 0]);
    }
}
