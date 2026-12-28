//! What the TX registers of FDCAN1 say, and how that changes.

use defmt::info;
use embassy_stm32::pac::FDCAN1;
use embassy_time::{Duration, Instant};
use heapless::Vec;

/// The TX registers at one time. A bit for each element.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct Tx {
    /// TXBAR and TXBRP
    pub pending: u32,
    /// TXBTO: sent since its last request
    pub sent: u32,
    /// TXBCF: its last request was cancelled
    pub cancelled: u32,
    /// TXFQS.TFFL
    pub free: u8,
    /// TXFQS.TFGI
    pub get: u8,
    /// TXFQS.TFQPI
    pub put: u8,
    pub is_bus_off: bool,
}

impl Tx {
    pub fn read() -> Self {
        // TXBAR first: a request moves from there to TXBRP
        let added = FDCAN1.txbar().read().0;
        let fifo = FDCAN1.txfqs().read();
        Tx {
            pending: added | FDCAN1.txbrp().read().0,
            sent: FDCAN1.txbto().read().0,
            cancelled: FDCAN1.txbcf().read().0,
            free: fifo.tffl(),
            get: fifo.tfgi(),
            put: fifo.tfqpi(),
            is_bus_off: FDCAN1.psr().read().bo(),
        }
    }
}

/// PSR.ACT: the node sends a frame.
pub fn is_sending() -> bool {
    FDCAN1.psr().read().0 >> 3 & 0b11 == 0b11
}

/// The changes of the registers, printed only at the end, as that takes longer than a frame.
pub struct Timeline {
    start: Instant,
    changes: Vec<(Duration, Tx), 32>,
    lost: u32,
}

impl Timeline {
    pub fn start() -> Self {
        Timeline {
            start: Instant::now(),
            changes: Vec::new(),
            lost: 0,
        }
    }

    /// Looks for `time`, or until `is_done`.
    pub fn record(&mut self, time: Duration, is_done: impl Fn(&Tx) -> bool) {
        let end = Instant::now() + time;
        loop {
            let now = Instant::now();
            let tx = Tx::read();
            if self.last().is_none_or(|last| last != tx) {
                let change = (now - self.start, tx);
                self.lost += u32::from(self.changes.push(change).is_err());
            }
            if is_done(&tx) || now >= end {
                return;
            }
        }
    }

    pub fn last(&self) -> Option<Tx> {
        self.changes.last().map(|(_, tx)| *tx)
    }

    /// When `is` was first true.
    pub fn first(&self, is: impl Fn(&Tx) -> bool) -> Option<Duration> {
        let first = self.changes.iter().find(|(_, tx)| is(tx));
        first.map(|(at, _)| *at)
    }

    pub fn print(&self) {
        for (at, tx) in &self.changes {
            info!(
                "  {} us: pending {:08b} sent {:08b} cancelled {:08b} free {} get {} put {} bus-off {}",
                at.as_micros(),
                tx.pending,
                tx.sent,
                tx.cancelled,
                tx.free,
                tx.get,
                tx.put,
                tx.is_bus_off
            );
        }
        if self.lost > 0 {
            info!("  {} more changes", self.lost);
        }
    }
}
