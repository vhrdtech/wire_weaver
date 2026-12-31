//! The two halves for a `ww_device::blocking::Server`, without an executor: a firmware calls them from its loop.

use canzone::{ConfigMode, FdCan};
use embassy_time::Instant;
use ww_device::can::{BlockingCanTx, CanRxFrame, TxStamp};

use crate::{Error, McanCan, received, stamps};

impl McanCan {
    /// The halves for a blocking server: [CanSink](ww_device::can::CanSink) takes the first, and the frames of the
    /// second go to `Server::on_can_frame`.
    ///
    /// Use them instead of [split](Self::split). The interrupts stay as they are: received frames wait in the
    /// [RxQueue](crate::RxQueue) while the firmware is busy.
    pub fn split_blocking(&self) -> (McanBlockingTx<'_>, McanBlockingRx<'_>) {
        (McanBlockingTx { can: self }, McanBlockingRx { can: self })
    }

    /// [reconfigure](Self::reconfigure) without `async`: spins until the TX FIFO is empty, for at most the send timeout.
    pub fn reconfigure_blocking<R>(
        &self,
        f: impl FnOnce(&mut FdCan<ConfigMode>) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let start = Instant::now();
        while self.is_sending() && start.elapsed() < self.send_timeout {}
        self.through_config(|can| {
            let result = f(can);
            received::clear(self.instance);
            result
        })
    }
}

/// The transmit half for a blocking server: queues frames in the TX FIFO.
pub struct McanBlockingTx<'a> {
    can: &'a McanCan,
}

impl BlockingCanTx for McanBlockingTx<'_> {
    type Error = Error;

    /// Spins until the TX FIFO has room, then queues the frame. Without room within the send timeout, drops the frames
    /// in the FIFO and fails with [Error::SendTimeout].
    fn send(&mut self, id: u32, data: &[u8], mark: Option<u8>) -> Result<(), Error> {
        let can = self.can;
        let header = can.header(id, mark)?;
        #[cfg(feature = "tx-waits")]
        let mut call = crate::waits::Call::new(can.instance, id, mark);
        let mut start = None;
        loop {
            can.recover();
            let is_queued = can.try_transmit(
                header,
                data,
                #[cfg(feature = "tx-waits")]
                &mut call,
            )?;
            if is_queued {
                return Ok(());
            }
            if can.is_stopped() {
                return Err(Error::OffBus);
            }
            let start = *start.get_or_insert_with(Instant::now);
            if start.elapsed() >= can.send_timeout {
                can.drop_queued();
                return Err(Error::SendTimeout);
            }
        }
    }

    fn stamps_tx(&self) -> bool {
        stamps::is_running(self.can.instance)
    }

    fn take_tx_stamp(&mut self) -> Option<TxStamp> {
        stamps::take(self.can.instance)
    }
}

/// The receive half for a blocking server: takes the frames out of the [RxQueue](crate::RxQueue).
pub struct McanBlockingRx<'a> {
    can: &'a McanCan,
}

impl McanBlockingRx<'_> {
    /// The next frame, its data copied into `buf`, or `None` when none waits. `buf` must hold the longest frame of the
    /// bus (8 bytes, 64 with CAN FD); a shorter one fails with [canzone::Error::BufferTooSmall] and keeps the frame.
    ///
    /// Call it often, also while nothing is expected: it brings the controller back from bus-off.
    pub fn try_receive(&mut self, buf: &mut [u8]) -> Result<Option<CanRxFrame>, Error> {
        self.can.recover();
        Ok(received::take(self.can.instance, buf)?)
    }

    /// The frames lost since the last call, for [CanSource::count_rx_lost](ww_device::can::CanSource::count_rx_lost).
    /// A full RX FIFO counts as one, as with [McanRx](crate::McanRx).
    pub fn take_rx_overflows(&mut self) -> u32 {
        self.can.take_rx_overflows()
    }
}
