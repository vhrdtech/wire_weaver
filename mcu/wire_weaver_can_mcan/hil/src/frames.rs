//! The frames of the test.

use canzone::fdcan::Transmit;
use canzone::{ExtendedId, FdCan, Id, TxFrameHeader};
use defmt::unwrap;

use crate::registers::Tx;

#[derive(Copy, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Classic, 8 bytes: 130 us at 1 Mbit/s
    Classic,
    /// CAN FD with 64 bytes that differ in every bit from those a few bits later. With the wrong delay compensation of
    /// the boards each attempt fails in internal loopback, which ends in bus-off.
    Failing,
}

/// Queues a frame. The element it is in, `None` without room.
pub fn queue<M: Transmit>(can: &mut FdCan<M>, kind: Kind) -> Option<u8> {
    let id = Id::Extended(unwrap!(ExtendedId::new(0x1555_5555)));
    let data: [u8; 64] = core::array::from_fn(|i| if i % 2 == 0 { 0x00 } else { 0xFF });
    let element = Tx::read().put;
    let queued = match kind {
        Kind::Classic => can.transmit(TxFrameHeader::classic(id), &data[..8]),
        Kind::Failing => can.transmit(TxFrameHeader::fd_brs(id), &data),
    };
    match queued {
        Ok(_) => Some(element),
        Err(canzone::Error::TxQueueFull | canzone::Error::TxBufferPending) => None,
        Err(e) => defmt::panic!("transmit: {}", e),
    }
}
