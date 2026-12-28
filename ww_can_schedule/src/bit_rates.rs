use exact_units::{Fixed, prefix::One, units::BitPerSecond};

/// One bit rate of a bus.
pub type BitRate = Fixed<BitPerSecond, One, u32>;

/// The bit rates of a bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitRates {
    /// The arbitration bit rate, the only one of classic CAN.
    pub nominal: BitRate,
    /// The bit rate of the data phase of CAN FD frames, `None` on classic CAN.
    pub data: Option<BitRate>,
}

impl BitRates {
    /// The rate that a frame's payload is sent at.
    pub const fn payload(self) -> BitRate {
        match self.data {
            Some(data) => data,
            None => self.nominal,
        }
    }

    /// The bytes that one frame carries at most: 64 with a data bit rate, 8 without.
    pub const fn frame_len_max(self) -> usize {
        match self.data {
            Some(_) => crate::frame_time::FD_FRAME_LEN,
            None => crate::frame_time::CLASSIC_FRAME_LEN,
        }
    }

    /// Whether every frame is as fast as at `slowest`, in the same frame format.
    pub const fn at_least(self, slowest: BitRates) -> bool {
        let data = match (self.data, slowest.data) {
            (Some(data), Some(slowest)) => data.get() >= slowest.get(),
            (None, None) => true,
            _ => false,
        };
        data && self.nominal.get() >= slowest.nominal.get()
    }
}
