//! Events a running handler sends, on their way to the connection's writer.

use crate::sync::locked;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use wire_weaver::{MessageSink, Priority, SerializedEvent};
use ww_device::wakers::is_same_task;

/// A bounded queue of serialized events. A handler that fills it waits until the connection wrote some out, so a
/// client that reads slowly slows its own handlers down and takes no memory beyond the bound.
///
/// `pub` in a private module: the sealed pump set kinds name it.
pub struct Outbox {
    inner: Mutex<Inner>,
    events_max: usize,
    /// The longest message the link takes, once it is up: a longer event is refused where it is sent, so its
    /// handler can answer with an error.
    message_len_max: AtomicUsize,
}

/// A queued event.
pub(crate) struct Queued {
    pub(crate) event: Vec<u8>,
    /// Its priority: an urgent one (a reply to an urgent request) is sent at once, not within the accumulation
    /// window.
    pub(crate) priority: Priority,
}

#[derive(Default)]
struct Inner {
    events: VecDeque<Queued>,
    /// Handlers waiting for room.
    waiting: Vec<Waker>,
}

impl Outbox {
    pub(crate) fn new(events_max: usize) -> Self {
        Outbox {
            inner: Mutex::default(),
            events_max,
            message_len_max: AtomicUsize::new(usize::MAX),
        }
    }

    /// The link is up and takes messages of up to `len` bytes.
    pub(crate) fn set_message_len_max(&self, len: usize) {
        self.message_len_max.store(len, Ordering::Release);
    }

    fn fits(&self, event: &[u8]) -> bool {
        event.len() <= self.message_len_max.load(Ordering::Acquire)
    }

    fn poll_push(&self, cx: &mut Context<'_>, event: &[u8], priority: Priority) -> Poll<()> {
        let mut inner = locked(&self.inner);
        if inner.events.len() >= self.events_max {
            if !(inner.waiting.iter()).any(|waiting| is_same_task(waiting, cx.waker())) {
                inner.waiting.push(cx.waker().clone());
            }
            return Poll::Pending;
        }
        inner.events.push_back(Queued {
            event: event.to_vec(),
            priority,
        });
        Poll::Ready(())
    }

    /// Whether an event can be queued now.
    pub(crate) fn has_room(&self) -> bool {
        locked(&self.inner).events.len() < self.events_max
    }

    /// Queue `event` if there is room and it fits the link; false if it was not queued.
    pub(crate) fn try_push(&self, event: &[u8], priority: Priority) -> bool {
        if !self.fits(event) {
            return false;
        }
        let mut inner = locked(&self.inner);
        if inner.events.len() >= self.events_max {
            return false;
        }
        inner.events.push_back(Queued {
            event: event.to_vec(),
            priority,
        });
        true
    }

    /// The oldest event; handlers waiting for room are woken.
    pub(crate) fn pop(&self) -> Option<Queued> {
        let mut inner = locked(&self.inner);
        let event = inner.events.pop_front();
        for waker in inner.waiting.drain(..) {
            waker.wake();
        }
        event
    }

    pub(crate) fn is_empty(&self) -> bool {
        locked(&self.inner).events.is_empty()
    }
}

/// What a handler's `EventWriter` writes to.
pub(crate) struct OutboxSink<'o>(pub(crate) &'o Outbox);

impl OutboxSink<'_> {
    async fn push(&mut self, message: &[u8], priority: Priority) -> Result<(), ()> {
        if !self.0.fits(message) {
            return Err(());
        }
        poll_fn(|cx| self.0.poll_push(cx, message, priority)).await;
        Ok(())
    }
}

impl MessageSink for OutboxSink<'_> {
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        self.push(event.bytes(), event.priority()).await
    }

    fn max_message_len(&self) -> usize {
        self.0.message_len_max.load(Ordering::Acquire)
    }
}
