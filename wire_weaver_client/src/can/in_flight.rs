//! Frames on a controller not confirmed yet: a backend sends the next frame only once the controller confirmed enough
//! of the ones before. A controller with several transmit buffers sends what they hold by identifier, so more than one
//! frame in flight keeps the bus order only where the controller or adapter sends from a FIFO.

#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
use std::io;
use std::num::NonZeroU8;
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
/// The places for frames in flight, taken by the send path and given back by the receive path.
pub(crate) struct TxWindow {
    permits: Semaphore,
    config: InFlight,
}

#[cfg(any(feature = "gs_usb", all(feature = "socketcan", target_os = "linux")))]
impl TxWindow {
    pub(crate) fn new(config: InFlight) -> Self {
        TxWindow {
            permits: Semaphore::new(usize::from(config.frames.get())),
            config,
        }
    }

    /// Waits for a place for one more frame.
    ///
    /// # Errors
    ///
    /// [io::ErrorKind::TimedOut] when no frame was confirmed within the confirm timeout.
    pub(crate) async fn reserve(&self) -> io::Result<()> {
        let permit =
            tokio::time::timeout(self.config.confirm_timeout, self.permits.acquire()).await;
        match permit {
            Ok(Ok(permit)) => {
                permit.forget();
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
        let free = self.permits.available_permits();
        self.permits
            .add_permits(usize::from(self.config.frames.get()).saturating_sub(free));
    }

    /// The controller confirmed a frame. A confirmation of nothing in flight (a frame sent before a restart) is
    /// ignored.
    pub(crate) fn confirm(&self) {
        if self.permits.available_permits() < usize::from(self.config.frames.get()) {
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
        window.reserve().await.expect("a free place");
        let second = window.reserve();
        tokio::pin!(second);
        assert!(
            futures_lite::future::poll_once(&mut second).await.is_none(),
            "the second frame waits"
        );
        window.confirm();
        second.await.expect("the first was confirmed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_window_settles_once_every_frame_is_confirmed_or_dropped() {
        let frames = NonZeroU8::new(2).expect("not zero");
        let window = TxWindow::new(InFlight::new().frames(frames));
        window.settled().await;
        window.reserve().await.expect("a free place");
        window.reserve().await.expect("another one");
        {
            let settled = window.settled();
            tokio::pin!(settled);
            assert!(
                futures_lite::future::poll_once(&mut settled)
                    .await
                    .is_none()
            );
            window.confirm();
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
        window.reserve().await.expect("a free place");
        let e = window.reserve().await.expect_err("never confirmed");
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test(start_paused = true)]
    async fn a_window_of_three_and_stray_confirmations() {
        let frames = NonZeroU8::new(3).expect("not zero");
        let window = TxWindow::new(InFlight::new().frames(frames));
        window.confirm();
        for _ in 0..3 {
            window.reserve().await.expect("a free place");
        }
        assert_eq!(
            window.permits.available_permits(),
            0,
            "a stray confirmation adds no place"
        );
        window.confirm();
        window.reserve().await.expect("one confirmed");
    }
}
