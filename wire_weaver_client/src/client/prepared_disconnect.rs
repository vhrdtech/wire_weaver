use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::{mpsc, oneshot};
use wire_weaver::DisconnectReason;

use crate::{Error, internal::Command};

pub struct PreparedDisconnect {
    transport_cmd_tx: mpsc::Sender<Command>,
    reason: DisconnectReason,
    /// Set once the event loop stopped, for the Commander's drop (see [Self::with_stopped])
    stopped: Option<Arc<AtomicBool>>,
    /// The connection's clock steering, ended and joined by [Self::asynch]
    #[cfg(feature = "clock_sync")]
    clock_sync: Option<std::sync::Arc<crate::clock_sync::auto::Shared>>,
    // pub(crate) timeout_override: Option<Duration>,
}

impl PreparedDisconnect {
    pub(crate) fn new(transport_cmd_tx: mpsc::Sender<Command>) -> Self {
        Self {
            transport_cmd_tx,
            reason: DisconnectReason::RequestByUser,
            stopped: None,
            #[cfg(feature = "clock_sync")]
            clock_sync: None,
        }
    }

    /// [Self::asynch] and [Self::blocking] set `stopped` once the event loop stopped.
    pub(crate) fn with_stopped(mut self, stopped: Arc<AtomicBool>) -> Self {
        self.stopped = Some(stopped);
        self
    }

    fn stopped(&self) {
        if let Some(stopped) = &self.stopped {
            stopped.store(true, Ordering::SeqCst);
        }
    }

    /// [Self::asynch] also waits for the connection's clock steering task to end.
    #[cfg(feature = "clock_sync")]
    pub(crate) fn with_clock_sync(
        mut self,
        shared: Option<std::sync::Arc<crate::clock_sync::auto::Shared>>,
    ) -> Self {
        self.clock_sync = shared;
        self
    }

    pub fn reason(self, reason: DisconnectReason) -> Self {
        let mut s = self;
        s.reason = reason;
        s
    }

    /// Send disconnect command to a device, stop the event loop and drop all remaining streams or requests.
    /// Returns once the device is released and can be connected to again, and the tasks of the connection have ended
    /// (the event loop, its endpoints, the clock steering): a runtime dropped right after has nothing left to wind
    /// down.
    pub async fn asynch(self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel::<()>();
        let sent = self
            .transport_cmd_tx
            .send(Command::DisconnectAndExit {
                disconnected_tx: Some(tx),
                reason: self.reason,
            })
            .await
            .map_err(|_| Error::EventLoopNotRunning);
        let released = match sent {
            Ok(()) => rx.await.map_err(|_| Error::EventLoopNotRunning),
            Err(e) => Err(e),
        };
        self.stopped();
        #[cfg(feature = "clock_sync")]
        if let Some(shared) = &self.clock_sync {
            shared.stop().await;
        }
        released
    }

    /// Send disconnect command to a device, stop the event loop and drop all remaining streams or requests.
    /// Returns once the device is released and can be connected to again.
    pub fn blocking(self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel::<()>();
        self.transport_cmd_tx
            .blocking_send(Command::DisconnectAndExit {
                disconnected_tx: Some(tx),
                reason: self.reason,
            })
            .map_err(|_| Error::EventLoopNotRunning)?;
        let released = rx.blocking_recv().map_err(|_| Error::EventLoopNotRunning);
        self.stopped();
        released
    }

    /// Send disconnect command to a device, stop the event loop and drop all remaining streams or requests, from a
    /// `Drop` on the thread that runs the event loop: the loop gets to it once the caller is back in the runtime, so
    /// nothing is waited for.
    pub(crate) fn hand_over(self) {
        _ = self.transport_cmd_tx.try_send(Command::DisconnectAndExit {
            disconnected_tx: None,
            reason: self.reason,
        });
    }

    /// Send disconnect command to a device, stop the event loop and drop all remaining streams or requests, from a
    /// `Drop` (no `.await`, maybe on a runtime thread). Waits until the event loop says the transport is closed, so
    /// a program that exits right after has said goodbye to the device, but no longer than `max_wait`. Returns at
    /// once when the event loop is gone already. `false`: `max_wait` passed without an answer.
    pub(crate) fn on_drop(self, max_wait: std::time::Duration) -> bool {
        let (tx, rx) = oneshot::channel::<()>();
        if self
            .transport_cmd_tx
            .try_send(Command::DisconnectAndExit {
                disconnected_tx: Some(tx),
                reason: self.reason,
            })
            .is_err()
        {
            return true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        return wait(rx, max_wait);
        // a page can't wait; it lives on, and its event loop says goodbye in its next turn
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (rx, max_wait);
            true
        }
    }

    /// Disconnect from a connected device. All streams will be kept and event loop will be left running ready for re-connect.
    /// Returns once the device is released and can be connected to again.
    pub async fn keep_streams(&self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel::<()>();
        self.transport_cmd_tx
            .send(Command::DisconnectKeepStreams {
                disconnected_tx: Some(tx),
                reason: self.reason,
            })
            .await
            .map_err(|_| Error::EventLoopNotRunning)?;
        rx.await.map_err(|_| Error::EventLoopNotRunning)?;
        Ok(())
    }

    /// Disconnect from a connected device. All streams will be kept and event loop will be left running ready for re-connect.
    /// Returns once the device is released and can be connected to again.
    pub fn keep_streams_blocking(&self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel::<()>();
        self.transport_cmd_tx
            .blocking_send(Command::DisconnectKeepStreams {
                disconnected_tx: Some(tx),
                reason: self.reason,
            })
            .map_err(|_| Error::EventLoopNotRunning)?;
        rx.blocking_recv().map_err(|_| Error::EventLoopNotRunning)?;
        Ok(())
    }
}

#[cfg(all(test, feature = "clock_sync"))]
mod tests {
    use super::*;

    /// A Commander dropped after its own disconnect has nothing left to stop: it sent a second disconnect and waited
    /// until the stopped loop's channel closed, a millisecond and more at the end of every short program.
    #[tokio::test]
    async fn commander_dropped_after_disconnect_sends_nothing() {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(4);
        let commander = crate::Commander::new(cmd_tx);
        // the event loop answers the disconnect and its channel stays, as it does for a later reconnect
        let event_loop = crate::rt::spawn(async move {
            match cmd_rx.recv().await {
                Some(Command::DisconnectAndExit {
                    disconnected_tx: Some(tx),
                    ..
                }) => _ = tx.send(()),
                _ => panic!("expected a disconnect"),
            }
            cmd_rx
        });
        commander.disconnect().asynch().await.unwrap();
        let mut cmd_rx = event_loop.await.unwrap();
        drop(commander);
        assert!(matches!(
            cmd_rx.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ));
    }

    /// Sets the flag when the future holding it is dropped.
    struct Gone(Arc<AtomicBool>);

    impl Drop for Gone {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// `asynch` returns once the clock steering task is gone, not only asked to end: a runtime dropped right after
    /// would otherwise wind it down during its own shutdown (a timer polled then panics in a worker).
    #[tokio::test]
    async fn asynch_waits_for_the_clock_steering_task() {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(4);
        // the event loop: answers the disconnect
        crate::rt::spawn(async move {
            if let Some(Command::DisconnectAndExit {
                disconnected_tx: Some(tx),
                ..
            }) = cmd_rx.recv().await
            {
                _ = tx.send(());
            }
        });
        let (shared, _senders) = crate::clock_sync::auto::prepare();
        let gone = Arc::new(AtomicBool::new(false));
        let guard = Gone(gone.clone());
        let task = crate::rt::spawn(async move {
            let _guard = guard;
            crate::rt::sleep(std::time::Duration::from_secs(3600)).await;
        });
        *shared.task.lock().unwrap() = Some(task);
        tokio::task::yield_now().await;
        assert!(!gone.load(Ordering::SeqCst));

        PreparedDisconnect::new(cmd_tx)
            .with_clock_sync(Some(shared))
            .asynch()
            .await
            .unwrap();
        assert!(gone.load(Ordering::SeqCst), "the steering task is gone");
    }
}

/// Waits until the event loop says over `rx` that the transport is closed; `false` when `max_wait` passed first.
#[cfg(not(target_arch = "wasm32"))]
fn wait(mut rx: oneshot::Receiver<()>, max_wait: std::time::Duration) -> bool {
    let mut wait = move || {
        let deadline = crate::rt::StdInstant::now() + max_wait;
        while crate::rt::StdInstant::now() < deadline {
            match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(1))
                }
                // closed (said so, or the event loop is gone)
                _ => return true,
            }
        }
        false
    };
    // on a worker of a multi-thread runtime the wait gives the worker's other tasks to another thread: the event
    // loop that answers may be one of them, and so may every other connection's
    match tokio::runtime::Handle::try_current() {
        Ok(rt) if rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(wait)
        }
        _ => wait(),
    }
}
