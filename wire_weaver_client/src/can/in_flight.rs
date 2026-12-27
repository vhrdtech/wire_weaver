//! Frames on a controller not confirmed yet: a backend sends the next frame only once the controller confirmed enough
//! of the ones before. A controller with several transmit buffers sends what they hold by identifier, so more than one
//! frame in flight keeps the bus order only where the controller or adapter sends from a FIFO.

#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
use std::io;
use std::num::NonZeroU8;
#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
use tokio::sync::Semaphore;

/// How many frames a backend leaves on the controller before one is confirmed, and how long it waits for that.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InFlight {
    frames: NonZeroU8,
    confirm_timeout: Duration,
}

impl Default for InFlight {
    fn default() -> Self {
        Self::new()
    }
}

impl InFlight {
    /// One frame in flight, confirmed within one second.
    pub const fn new() -> Self {
        InFlight {
            frames: NonZeroU8::MIN,
            confirm_timeout: Duration::from_secs(1),
        }
    }

    /// Frames on the controller at once. More than one keeps the order of a split message only on a controller or
    /// adapter that sends from a FIFO: one with several transmit buffers sends them by identifier, and a split
    /// message's count wraps from 63 to 0.
    pub const fn frames(mut self, frames: NonZeroU8) -> Self {
        self.frames = frames;
        self
    }

    /// How long a frame may wait for the controller's confirmation. A frame nobody acknowledges is sent again and
    /// again: past this, the backend fails the send and the bus closes.
    pub const fn confirm_timeout(mut self, timeout: Duration) -> Self {
        self.confirm_timeout = timeout;
        self
    }

    /// Frames on the controller at once.
    pub const fn max_frames(&self) -> NonZeroU8 {
        self.frames
    }

    /// How long a frame may wait for the controller's confirmation.
    pub const fn timeout(&self) -> Duration {
        self.confirm_timeout
    }
}

#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
/// The places for frames in flight, taken by the send path and given back by the receive path. `T` names a frame in a
/// confirmation: one that comes late, after a restart, frees no place of the next frame.
pub(crate) struct TxWindow<T> {
    permits: Semaphore,
    in_flight: Mutex<Vec<T>>,
    config: InFlight,
}

#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
impl<T> TxWindow<T> {
    pub(crate) fn new(config: InFlight) -> Self {
        TxWindow {
            permits: Semaphore::new(usize::from(config.frames.get())),
            in_flight: Mutex::new(Vec::new()),
            config,
        }
    }

    fn in_flight(&self) -> MutexGuard<'_, Vec<T>> {
        self.in_flight.lock().expect("not poisoned")
    }

    /// Waits for a place for `frame`.
    ///
    /// # Errors
    ///
    /// [io::ErrorKind::TimedOut] when no frame was confirmed within the confirm timeout.
    pub(crate) async fn reserve(&self, frame: T) -> io::Result<()> {
        let permit =
            tokio::time::timeout(self.config.confirm_timeout, self.permits.acquire()).await;
        match permit {
            Ok(Ok(permit)) => {
                let mut in_flight = self.in_flight();
                permit.forget();
                in_flight.push(frame);
                Ok(())
            }
            Ok(Err(closed)) => Err(io::Error::other(closed)),
            Err(elapsed) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "no frame confirmed by the controller ({elapsed} after {:?}): no other node acknowledges, or the \
                     controller is bus-off",
                    self.config.confirm_timeout
                ),
            )),
        }
    }

    /// Waits until no frame is in flight. Cancel-safe.
    pub(crate) async fn settled(&self) {
        let all = u32::from(self.config.frames.get());
        let free = self.permits.acquire_many(all).await;
        drop(free.expect("the window is never closed"));
    }

    /// The controller dropped every frame in flight (a restart): all places are free.
    pub(crate) fn clear(&self) {
        let mut in_flight = self.in_flight();
        self.permits.add_permits(in_flight.len());
        in_flight.clear();
    }

    /// The controller confirmed the frame that `is_it` picks. A confirmation of nothing in flight (a frame sent before
    /// a restart) is ignored.
    pub(crate) fn confirm(&self, is_it: impl Fn(&T) -> bool) {
        let mut in_flight = self.in_flight();
        if let Some(index) = in_flight.iter().position(is_it) {
            in_flight.remove(index);
            self.permits.add_permits(1);
        }
    }
}

#[cfg(all(
    test,
    any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux"))
))]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn one_frame_waits_for_the_confirmation_of_the_last() {
        let window = TxWindow::new(InFlight::new());
        window.reserve(1).await.expect("a free place");
        let second = window.reserve(2);
        tokio::pin!(second);
        assert!(
            futures_lite::future::poll_once(&mut second).await.is_none(),
            "the second frame waits"
        );
        window.confirm(|frame| *frame == 1);
        second.await.expect("the first was confirmed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_window_settles_once_every_frame_is_confirmed_or_dropped() {
        let frames = NonZeroU8::new(2).expect("not zero");
        let window = TxWindow::new(InFlight::new().frames(frames));
        window.settled().await;
        window.reserve(1).await.expect("a free place");
        window.reserve(2).await.expect("another one");
        {
            let settled = window.settled();
            tokio::pin!(settled);
            assert!(
                futures_lite::future::poll_once(&mut settled)
                    .await
                    .is_none()
            );
            window.confirm(|frame| *frame == 1);
            assert!(
                futures_lite::future::poll_once(&mut settled)
                    .await
                    .is_none()
            );
        }
        window.clear();
        window.settled().await;
        assert_eq!(window.permits.available_permits(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unconfirmed_frame_times_out() {
        let config = InFlight::new().confirm_timeout(Duration::from_millis(50));
        let window = TxWindow::new(config);
        window.reserve(1).await.expect("a free place");
        let e = window.reserve(2).await.expect_err("never confirmed");
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }

    /// A restart dropped frame 1, but its confirmation was on its way already.
    #[tokio::test(start_paused = true)]
    async fn a_late_confirmation_frees_no_place_of_the_next_frame() {
        let window = TxWindow::new(InFlight::new());
        window.reserve(1).await.expect("a free place");
        window.clear();
        window.reserve(2).await.expect("a free place again");
        window.confirm(|frame| *frame == 1);
        let settled = window.settled();
        tokio::pin!(settled);
        assert!(
            futures_lite::future::poll_once(&mut settled)
                .await
                .is_none(),
            "frame 2 is in flight"
        );
        window.confirm(|frame| *frame == 2);
        settled.await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_window_of_three_and_stray_confirmations() {
        let frames = NonZeroU8::new(3).expect("not zero");
        let window = TxWindow::new(InFlight::new().frames(frames));
        window.confirm(|_| true);
        for frame in 0..3 {
            window.reserve(frame).await.expect("a free place");
        }
        assert_eq!(
            window.permits.available_permits(),
            0,
            "a stray confirmation adds no place"
        );
        window.confirm(|frame| *frame == 1);
        window.reserve(3).await.expect("one confirmed");
    }
}
