//! Per-stream queue between the event loop and a plain stream's (or sink's, or property observer's) handle, bounded
//! in bytes of data (CLT-23): a program that stops reading keeps the host's memory bounded. Data that doesn't fit
//! is dropped (the newest) and reported once, as [RawStreamEvent::Dropped], before the next event that gets in.
//!
//! Events cost memory without data in them too, so their number is bounded as well (CLT-126), by [events_max]. Data
//! may take half of the places. Sideband may take all: a queue that sideband alone filled, with no data dropped, is
//! a device that floods, and [SendError::Flood] ends its link. With data dropped the program reads slowly, and the
//! sideband that belongs to that data is dropped and counted with it. Events made on the host always get in.

use std::collections::VecDeque;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

pub(crate) use tokio::sync::mpsc::error::TryRecvError;
use tracing::warn;
use ww_client_server::StreamSideband;

use crate::{DEFAULT_STREAM_QUEUE_BYTES, RawStreamEvent};

struct Shared {
    inner: Mutex<Inner>,
    notify: tokio::sync::Notify,
    cond: Condvar,
}

struct Inner {
    queue: VecDeque<RawStreamEvent>,
    bytes: usize,
    limit: usize,
    /// Dropped since the last event that got in: events, bytes
    dropped: Option<(u64, u64)>,
    dropped_total: u64,
    /// Data was dropped since the queue was last below half of its places: the program reads slowly
    is_lossy: bool,
    /// [bulk_queue]: bytes of data that may still come
    bulk_left: Option<usize>,
    tx_alive: bool,
    rx_alive: bool,
}

/// How many events of `size` bytes each a queue of `limit` bytes of data holds: what the events themselves take is
/// bounded by the same limit. A limit below the default counts as the default here: a small one is chosen for the
/// age or the size of the data, and must not cost a device its link for a few sideband events.
pub(crate) const fn events_max(limit: usize, size: usize) -> usize {
    let limit = if limit < DEFAULT_STREAM_QUEUE_BYTES {
        DEFAULT_STREAM_QUEUE_BYTES
    } else {
        limit
    };
    limit / size
}

/// Why an event didn't get in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SendError {
    /// The receiver is gone.
    Gone,
    /// The device sent more than `limit` events (or bytes of a [bulk_queue]) that can't be dropped.
    Flood { limit: usize },
}

/// A queue for one transfer of up to `total` bytes that must not lose any (introspection data): the device that
/// sends more is refused with [SendError::Flood], also when the program reads along.
pub(crate) fn bulk_queue(total: usize) -> (EventSender, EventReceiver) {
    let (tx, rx) = event_queue(total);
    tx.0.lock().bulk_left = Some(total);
    (tx, rx)
}

/// A queue holding up to `limit` bytes of data.
pub(crate) fn event_queue(limit: usize) -> (EventSender, EventReceiver) {
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            queue: VecDeque::new(),
            bytes: 0,
            limit,
            dropped: None,
            dropped_total: 0,
            is_lossy: false,
            bulk_left: None,
            tx_alive: true,
            rx_alive: true,
        }),
        notify: tokio::sync::Notify::new(),
        cond: Condvar::new(),
    });
    (EventSender(shared.clone()), EventReceiver(shared))
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self) {
        self.notify.notify_waiters();
        self.cond.notify_all();
    }
}

impl Inner {
    fn places(&self) -> usize {
        events_max(self.limit, size_of::<RawStreamEvent>())
    }

    /// Whether `ev` with `len` bytes of data gets in: false when it is to be dropped.
    fn admit(&mut self, ev: &RawStreamEvent, len: usize) -> Result<bool, SendError> {
        let places = self.places();
        let is_full = self.queue.len() >= places;
        if let Some(left) = &mut self.bulk_left {
            let is_local = !matches!(ev, RawStreamEvent::Data(_) | RawStreamEvent::Sideband(_));
            if is_full && !is_local {
                return Err(SendError::Flood { limit: places });
            }
            *left = left
                .checked_sub(len)
                .ok_or(SendError::Flood { limit: self.limit })?;
            return Ok(true);
        }
        match ev {
            RawStreamEvent::Data(_) => {
                Ok((len == 0 || self.bytes + len <= self.limit) && self.queue.len() < places / 2)
            }
            RawStreamEvent::Sideband(_) if !is_full => Ok(true),
            RawStreamEvent::Sideband(_) if !self.is_lossy => {
                Err(SendError::Flood { limit: places })
            }
            // the end of the stream gets to a slow reader too, once
            RawStreamEvent::Sideband(StreamSideband::Close) => Ok(self.queue.back() != Some(ev)),
            RawStreamEvent::Sideband(_) => Ok(false),
            RawStreamEvent::Connected
            | RawStreamEvent::Disconnected
            | RawStreamEvent::Dropped { .. } => Ok(true),
        }
    }
}

fn data_len(ev: &RawStreamEvent) -> usize {
    match ev {
        RawStreamEvent::Data(bytes) => bytes.len(),
        _ => 0,
    }
}

/// The event loop's end.
#[doc(hidden)]
pub struct EventSender(Arc<Shared>);

impl std::fmt::Debug for EventSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventSender")
    }
}

impl EventSender {
    /// Queue `ev`, or drop it when the queue is full and the program reads slowly.
    pub(crate) fn send(&self, ev: RawStreamEvent) -> Result<(), SendError> {
        let mut inner = self.0.lock();
        if !inner.rx_alive {
            return Err(SendError::Gone);
        }
        let len = data_len(&ev);
        if !inner.admit(&ev, len)? {
            let (events, bytes) = inner.dropped.get_or_insert((0, 0));
            *events += 1;
            *bytes += len as u64;
            inner.dropped_total += 1;
            inner.is_lossy = true;
            return Ok(());
        }
        if let Some((events, bytes)) = inner.dropped.take() {
            warn!("stream queue full, dropped {events} events ({bytes} bytes)");
            inner
                .queue
                .push_back(RawStreamEvent::Dropped { events, bytes });
        }
        inner.bytes += len;
        inner.queue.push_back(ev);
        drop(inner);
        self.0.wake();
        Ok(())
    }
}

impl Drop for EventSender {
    fn drop(&mut self) {
        self.0.lock().tx_alive = false;
        self.0.wake();
    }
}

/// The handle's end, with the same calls as a tokio receiver.
pub(crate) struct EventReceiver(Arc<Shared>);

impl EventReceiver {
    pub(crate) async fn recv(&mut self) -> Option<RawStreamEvent> {
        let shared = self.0.clone();
        loop {
            let mut notified = pin!(shared.notify.notified());
            notified.as_mut().enable();
            match self.try_recv() {
                Ok(ev) => return Some(ev),
                Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => notified.await,
            }
        }
    }

    pub(crate) fn blocking_recv(&mut self) -> Option<RawStreamEvent> {
        let mut inner = self.0.lock();
        loop {
            if let Some(ev) = pop(&mut inner) {
                return Some(ev);
            }
            if !inner.tx_alive {
                return None;
            }
            inner = self.0.cond.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(crate) fn try_recv(&mut self) -> Result<RawStreamEvent, TryRecvError> {
        let mut inner = self.0.lock();
        match pop(&mut inner) {
            Some(ev) => Ok(ev),
            None if !inner.tx_alive => Err(TryRecvError::Disconnected),
            None => Err(TryRecvError::Empty),
        }
    }

    /// Events dropped because the queue was full, since the stream was opened.
    pub(crate) fn dropped(&self) -> u64 {
        self.0.lock().dropped_total
    }
}

fn pop(inner: &mut Inner) -> Option<RawStreamEvent> {
    let ev = inner.queue.pop_front()?;
    inner.bytes -= data_len(&ev);
    if inner.queue.len() < inner.places() / 2 {
        inner.is_lossy = false;
    }
    Some(ev)
}

impl Drop for EventReceiver {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.rx_alive = false;
        inner.queue.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_newest_data_and_reports_it_once() {
        let (tx, mut rx) = event_queue(10);
        tx.send(RawStreamEvent::Data(vec![0; 6])).unwrap();
        tx.send(RawStreamEvent::Data(vec![1; 6])).unwrap();
        tx.send(RawStreamEvent::Data(vec![2; 6])).unwrap();
        // control events always get in, after the report
        tx.send(RawStreamEvent::Connected).unwrap();
        tx.send(RawStreamEvent::Data(vec![3; 4])).unwrap();
        assert_eq!(rx.try_recv().unwrap(), RawStreamEvent::Data(vec![0; 6]));
        assert_eq!(
            rx.try_recv().unwrap(),
            RawStreamEvent::Dropped {
                events: 2,
                bytes: 12
            }
        );
        assert_eq!(rx.try_recv().unwrap(), RawStreamEvent::Connected);
        assert_eq!(rx.try_recv().unwrap(), RawStreamEvent::Data(vec![3; 4]));
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(rx.dropped(), 2);
        drop(tx);
        assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
    }

    #[test]
    fn sender_errs_once_the_receiver_is_gone() {
        let (tx, rx) = event_queue(10);
        drop(rx);
        assert_eq!(tx.send(RawStreamEvent::Connected), Err(SendError::Gone));
    }

    const SYNC: RawStreamEvent = RawStreamEvent::Sideband(StreamSideband::FrameSync);
    const CLOSE: RawStreamEvent = RawStreamEvent::Sideband(StreamSideband::Close);

    fn places(limit: usize) -> usize {
        events_max(limit, size_of::<RawStreamEvent>())
    }

    /// Sideband alone fills the queue: refused at the bound, which a small byte limit doesn't lower.
    #[test]
    fn sideband_alone_floods_at_the_bound() {
        for limit in [10, 2 * DEFAULT_STREAM_QUEUE_BYTES] {
            let (tx, _rx) = event_queue(limit);
            let max = places(limit);
            for i in 0..max {
                assert_eq!(tx.send(SYNC), Ok(()), "event {i}");
            }
            assert_eq!(tx.send(SYNC), Err(SendError::Flood { limit: max }));
        }
    }

    /// Data without bytes takes places too: dropped and counted, never a flood.
    #[test]
    fn empty_data_is_dropped_and_counted() {
        let (tx, mut rx) = event_queue(10);
        let max = places(10);
        for _ in 0..2 * max {
            tx.send(RawStreamEvent::Data(vec![])).unwrap();
        }
        let dropped = 2 * max - max / 2;
        assert_eq!(rx.dropped(), dropped as u64);
        assert_eq!(rx.0.lock().queue.len(), max / 2);
        assert_eq!(rx.try_recv(), Ok(RawStreamEvent::Data(vec![])));
    }

    /// A slow reader of frames, several sideband events to one of data: no flood however long it reads nothing or
    /// little, and the end of the stream arrives.
    #[test]
    fn frames_of_a_slow_reader_are_dropped_with_their_sideband() {
        let (tx, mut rx) = event_queue(10);
        let max = places(10);
        for i in 0..max {
            for ev in [SYNC, SYNC, RawStreamEvent::Data(vec![1]), SYNC] {
                tx.send(ev).unwrap();
            }
            if i % 7 == 0 {
                rx.try_recv().unwrap();
            }
        }
        assert!(rx.dropped() > 0);
        for _ in 0..max {
            tx.send(CLOSE).unwrap();
        }
        // the last report of what was dropped, and the close
        assert!(rx.0.lock().queue.len() <= max + 2);
        let mut last = None;
        while let Ok(ev) = rx.try_recv() {
            last = Some(ev);
        }
        assert_eq!(last, Some(CLOSE));
    }

    /// A bulk transfer loses nothing, and is refused past its total also when the program reads along.
    #[test]
    fn bulk_queue_refuses_past_its_total() {
        let (tx, mut rx) = bulk_queue(10);
        for _ in 0..2 {
            tx.send(RawStreamEvent::Data(vec![0; 5])).unwrap();
            assert_eq!(rx.try_recv(), Ok(RawStreamEvent::Data(vec![0; 5])));
        }
        tx.send(CLOSE).unwrap();
        assert_eq!(
            tx.send(RawStreamEvent::Data(vec![0])),
            Err(SendError::Flood { limit: 10 })
        );
        assert_eq!(rx.dropped(), 0);
    }
}
