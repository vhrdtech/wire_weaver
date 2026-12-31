//! How long a data frame is on the bus, from its start of frame to the moment the next one can start: the
//! interframe space is included, so frames back to back take the sum of their times.
//!
//! [worst_case] is for deadlines and budgets, [typical] for an estimate of the load. The formulas are
//! `ww_can_schedule::frame_time`'s, which firmware computes its schedule with, here with the types of the host.

use std::time::Duration;

use ww_can_schedule::{BitRates, frame_time};

use super::BusBitRates;

/// The longest time of a frame with `data_len` bytes of payload: the most stuff bits any identifier and payload can
/// need.
///
/// It is never too short. The fields with fixed values break some of the runs it counts, so the longest real frame is
/// a few bits shorter.
///
/// # Panics
///
/// When `data_len` is above 64 bytes, or a bit rate is 0.
pub fn worst_case(extended: bool, data_len: usize, rates: BusBitRates) -> Duration {
    Duration::from_nanos(frame_time::worst_case(extended, data_len, bit_rates(rates)).get())
}

/// The average time of a frame with `data_len` bytes of payload, when the bits of its identifier and payload are
/// random: one stuff bit for 30 bits.
///
/// It is the average of random frames to within 2 %, 1 % from 4 bytes. Payloads with long runs of equal bits, such as
/// small numbers in wide types, need more stuff bits, up to [worst_case].
///
/// # Panics
///
/// When `data_len` is above 64 bytes, or a bit rate is 0.
pub fn typical(extended: bool, data_len: usize, rates: BusBitRates) -> Duration {
    Duration::from_nanos(frame_time::typical(extended, data_len, bit_rates(rates)).get())
}

fn bit_rates(rates: BusBitRates) -> BitRates {
    BitRates {
        nominal: rates.nominal,
        data: rates.data,
    }
}
