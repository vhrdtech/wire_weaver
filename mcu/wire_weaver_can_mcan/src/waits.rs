//! How long each sent frame waited (TR-50): with [McanCan::with_tx_waits] every frame gets a marker of the driver, and the
//! controller's TX events tell when it started. The marks of the caller ([CanTx::send](ww_device::can::CanTx::send))
//! come back with their stamps as before.
//!
//! `ww_device::can::waits` does the bookkeeping. Here are its calls, each in one critical section with what it says about
//! the controller.

use canzone::{FdCan, FdCanInstance, NormalOperationMode, TxFrameHeader, TxRequest};
use ww_device::Instant;
use ww_device::Priority;
use ww_device::can::waits::LevelWaits;

use crate::{McanCan, stamps};

/// More than the TX FIFO holds, 3 elements on the G0 and at most 32 on the H7, and a power of two.
const FRAMES: usize = if cfg!(feature = "h7") { 64 } else { 8 };

/// The waits of one controller's frames, a `static` of the firmware for [McanCan::with_tx_waits].
pub type TxWaits = ww_device::can::waits::TxWaits<FRAMES>;

/// The call of a `send`, from its start until the controller has the frame. Dropped before that, the frame counts as
/// never sent.
pub(crate) struct Call {
    instance: FdCanInstance,
    id: u32,
    mark: Option<u8>,
    /// `None` when nobody asked for the waits.
    called: Option<Instant>,
    counts_when_dropped: bool,
}

impl Call {
    /// A `send` that repeats its attempts starts now.
    pub(crate) fn new(instance: FdCanInstance, id: u32, mark: Option<u8>) -> Self {
        let called = stamps::with(instance, |stamps| {
            stamps.waits.as_ref()?;
            let (_, counter) = stamps.source.as_ref()?;
            Some(counter().0)
        });
        Call {
            instance,
            id,
            mark,
            called,
            counts_when_dropped: called.is_some(),
        }
    }

    /// A single attempt: when the controller doesn't take the frame, the caller tries again or has another bus.
    #[cfg(any(feature = "redundant", feature = "hold"))]
    pub(crate) fn single(instance: FdCanInstance, id: u32, mark: Option<u8>) -> Self {
        let mut call = Call::new(instance, id, mark);
        call.counts_when_dropped = false;
        call
    }

    /// Queues the frame with a marker of the driver. Call it with the controller locked.
    pub(crate) fn transmit(
        &mut self,
        can: &mut FdCan<NormalOperationMode>,
        header: TxFrameHeader,
        data: &[u8],
    ) -> Result<TxRequest, canzone::Error> {
        // so that the frames before it leave their places
        stamps::read_events(self.instance);
        let marker = stamps::with(self.instance, |stamps| {
            let called = self.called?;
            let (_, counter) = stamps.source.as_ref()?;
            let waits = stamps.waits.as_mut()?;
            Some(waits.queued(self.id, self.mark, called, counter().0))
        });
        let header = TxFrameHeader {
            marker: marker.or(header.marker),
            ..header
        };
        match can.transmit(header, data) {
            Ok(request) => {
                self.counts_when_dropped = false;
                Ok(request)
            }
            Err(e) => {
                if marker.is_some() {
                    with_waits(self.instance, TxWaits::refused);
                }
                Err(e)
            }
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if self.counts_when_dropped {
            with_waits(self.instance, |waits| waits.given_up(self.id));
        }
    }
}

fn with_waits(instance: FdCanInstance, f: impl FnOnce(&mut TxWaits)) {
    stamps::with(instance, |stamps| {
        if let Some(waits) = &mut stamps.waits {
            f(waits);
        }
    });
}

/// Whether the waits of this controller are measured.
#[cfg(feature = "hold")]
pub(crate) fn is_running(instance: FdCanInstance) -> bool {
    stamps::with(instance, |stamps| stamps.waits.is_some())
}

/// Every waiting frame of the controller was cancelled.
pub(crate) fn cancelled(instance: FdCanInstance) {
    with_waits(instance, TxWaits::cancelled);
}

/// The waiting frames of the controller were cancelled without the `newest` ones.
#[cfg(feature = "redundant")]
pub(crate) fn cancelled_all_but(instance: FdCanInstance, newest: usize) {
    with_waits(instance, |waits| waits.cancelled_all_but(newest));
}

/// Every waiting frame of the controller was cancelled, and is kept to be sent later.
#[cfg(feature = "hold")]
pub(crate) fn taken_back(instance: FdCanInstance) {
    with_waits(instance, TxWaits::taken_back);
}

/// The controller went into config mode, which drops its waiting frames.
pub(crate) fn dropped(instance: FdCanInstance) {
    with_waits(instance, TxWaits::dropped);
}

impl McanCan {
    /// Measures how long each frame waits before it goes on the bus, by priority, for [McanCan::tx_waits]. It takes
    /// [McanCan::with_timestamps], and on the H7 a TX event FIFO in the message RAM layout.
    ///
    /// Every frame then puts an event into that FIFO. When it is full because the interrupt comes late, the controller
    /// drops the next events: 3 fit on the G0. They are counted, and the times of the other frames stay right. A frame
    /// with a mark of the caller can lose its stamp that way.
    #[must_use]
    pub fn with_tx_waits(self, waits: &'static mut TxWaits) -> Self {
        stamps::with(self.instance, |stamps| stamps.waits = Some(waits));
        self
    }

    /// The waits of the frames of `priority`, `None` without [McanCan::with_tx_waits] or when the controller gives no
    /// events.
    ///
    /// After the last frame of a burst, a lost event or a cancelled frame shows from the second call on that finds the
    /// controller idle, 1 ms or more after the first.
    ///
    /// With a hold, a frame that is taken back isn't counted, and starts again when it goes back to the controller. One
    /// that the hold itself drops meanwhile isn't counted here: `McanHeldTx::values_dropped` and `CanHold::slots` have
    /// numbers of their own.
    /// While the waits are measured, a slot isn't prepared ahead: its frame is copied at the time of the slot, and starts
    /// that much later.
    ///
    /// A stop in a TX buffer of its own isn't measured.
    pub fn tx_waits(&self, priority: Priority) -> Option<LevelWaits> {
        self.lock(|can| {
            if can.tx_pending_count() == 0 {
                stamps::read_events(self.instance);
                stamps::with(self.instance, |stamps| {
                    if let (Some(waits), Some((_, counter))) = (&mut stamps.waits, &stamps.source) {
                        waits.idle(counter().0);
                    }
                });
            }
        });
        stamps::with(self.instance, |stamps| {
            stamps.source.as_ref()?;
            Some(stamps.waits.as_ref()?.of(priority))
        })
    }

    /// Starts the numbers of [McanCan::tx_waits] again at zero, those of all priorities.
    pub fn reset_tx_waits(&self) {
        with_waits(self.instance, TxWaits::reset);
    }
}
