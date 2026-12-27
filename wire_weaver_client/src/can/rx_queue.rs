//! [RxQueue]: received frames between an interface's reading task and [CanInterface::receive].

use std::collections::VecDeque;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use tokio::sync::Notify;
use tracing::debug;

use super::CanFrame;
#[cfg(doc)]
use super::CanInterface;

/// Frames an interface received and the bus has not taken yet, the losses it counted, and why it closed: the
/// queue behind a cancel-safe [CanInterface::receive], [CanInterface::take_rx_overflows] and an error once the
/// interface is gone.
///
/// The interface's reading task [pushes](Self::push) frames and counts [overflows](Self::overflow); past
/// `capacity` frames it waits, so the device's own queue fills and counts the next losses.
pub struct RxQueue {
    /// Names the interface in errors, `gs_usb`
    interface: &'static str,
    capacity: usize,
    frames: Mutex<VecDeque<CanFrame>>,
    /// A frame was queued, or the interface closed
    frame_ready: Notify,
    /// A frame was taken from a full queue
    room: Notify,
    overflows: AtomicU32,
    /// Why the interface closed
    closed: Mutex<Option<String>>,
}

impl RxQueue {
    /// An empty queue of `interface` (named in errors) holding up to `capacity` frames.
    ///
    /// # Panics
    ///
    /// `capacity` is 0.
    pub fn new(interface: &'static str, capacity: usize) -> Self {
        assert!(
            capacity > 0,
            "a queue that holds no frame never passes one on"
        );
        RxQueue {
            interface,
            capacity,
            frames: Mutex::new(VecDeque::new()),
            frame_ready: Notify::new(),
            room: Notify::new(),
            overflows: AtomicU32::new(0),
            closed: Mutex::new(None),
        }
    }

    /// Queues `frame`, waiting while the queue is full.
    pub async fn push(&self, frame: CanFrame) {
        loop {
            let room = self.room.notified();
            tokio::pin!(room);
            room.as_mut().enable();
            if self.try_push(frame) {
                return;
            }
            room.await;
        }
    }

    /// Queues `frame`; false when the queue is full. For a task that reads for several queues, which can't wait for one
    /// of them: count the [overflow](Self::overflow).
    pub fn try_push(&self, frame: CanFrame) -> bool {
        {
            let mut frames = self.frames.lock().expect("not poisoned");
            if frames.len() >= self.capacity {
                return false;
            }
            frames.push_back(frame);
        }
        self.frame_ready.notify_one();
        true
    }

    /// Counts a loss of at least one frame.
    pub fn overflow(&self) {
        self.overflows.fetch_add(1, Ordering::Relaxed);
    }

    /// The losses counted since the last call, for [CanInterface::take_rx_overflows].
    pub fn take_overflows(&self) -> u32 {
        self.overflows.swap(0, Ordering::Relaxed)
    }

    /// The next frame; once the queue is empty and closed, an error with the reason. Cancel-safe: a frame is taken
    /// from the queue and returned without an await between.
    ///
    /// # Errors
    ///
    /// [io::ErrorKind::BrokenPipe] after [close](Self::close), once the frames before it are taken.
    pub async fn receive(&self) -> io::Result<CanFrame> {
        loop {
            let ready = self.frame_ready.notified();
            tokio::pin!(ready);
            ready.as_mut().enable();
            let frame = {
                let mut frames = self.frames.lock().expect("not poisoned");
                let full = frames.len() >= self.capacity;
                let frame = frames.pop_front();
                if full && frame.is_some() {
                    self.room.notify_one();
                }
                frame
            };
            if let Some(frame) = frame {
                return Ok(frame);
            }
            if self.is_closed() {
                return Err(self.closed_error());
            }
            ready.await;
        }
    }

    /// Closes the queue for `reason`: [receive](Self::receive) fails once the frames before are taken. The first
    /// reason stays.
    pub fn close(&self, reason: String) {
        debug!("{}: {reason}", self.interface);
        self.closed
            .lock()
            .expect("not poisoned")
            .get_or_insert(reason);
        self.frame_ready.notify_one();
    }

    /// Whether the interface [closed](Self::close).
    pub fn is_closed(&self) -> bool {
        self.closed.lock().expect("not poisoned").is_some()
    }

    /// The error of a closed interface, [io::ErrorKind::BrokenPipe] with the reason it closed.
    pub fn closed_error(&self) -> io::Error {
        let reason = self.closed.lock().expect("not poisoned");
        io::Error::new(
            io::ErrorKind::BrokenPipe,
            format!(
                "{}: {}",
                self.interface,
                reason.as_deref().unwrap_or("closed")
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: u32) -> CanFrame {
        CanFrame::new(id, true, &[]).expect("a classic frame")
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_queue_holds_its_pusher_until_a_frame_is_taken() {
        let queue = std::sync::Arc::new(RxQueue::new("test", 2));
        queue.push(frame(1)).await;
        queue.push(frame(2)).await;
        let pusher = tokio::spawn({
            let queue = queue.clone();
            async move { queue.push(frame(3)).await }
        });
        tokio::task::yield_now().await;
        assert!(!pusher.is_finished(), "the queue is full");
        assert_eq!(queue.receive().await.unwrap().id, 1);
        pusher.await.unwrap();
        assert_eq!(queue.receive().await.unwrap().id, 2);
        assert_eq!(queue.receive().await.unwrap().id, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_queue_passes_its_frames_on_then_fails_with_the_first_reason() {
        let queue = RxQueue::new("test", 4);
        queue.push(frame(1)).await;
        queue.close("unplugged".into());
        queue.close("later".into());
        assert_eq!(queue.receive().await.unwrap().id, 1);
        let error = queue.receive().await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "test: unplugged");
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_receive_wakes_on_close_and_is_cancel_safe() {
        let queue = RxQueue::new("test", 4);
        // a receive dropped while it waits takes nothing
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(1), queue.receive())
                .await
                .is_err()
        );
        queue.push(frame(7)).await;
        assert_eq!(queue.receive().await.unwrap().id, 7);
        let (received, ()) = tokio::join!(queue.receive(), async {
            tokio::task::yield_now().await;
            queue.close("gone".into());
        });
        assert!(received.is_err());
    }

    #[test]
    fn overflows_are_taken_once() {
        let queue = RxQueue::new("test", 1);
        queue.overflow();
        queue.overflow();
        assert_eq!(queue.take_overflows(), 2);
        assert_eq!(queue.take_overflows(), 0);
    }
}
