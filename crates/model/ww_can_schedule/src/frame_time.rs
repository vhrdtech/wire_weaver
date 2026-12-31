//! How long a data frame is on the bus, from its start of frame to the moment the next one can start: the
//! interframe space is included, so frames back to back take the sum of their times.
//!
//! A sender puts a bit of the other value after five equal ones (a stuff bit), so a frame's length depends on its
//! bits. [worst_case] is for deadlines and budgets, [typical] for an estimate of the load.
//!
//! With a data bit rate in the [BitRates] the frame is a CAN FD frame that switches to it. Without one it is a
//! classic frame, or, for more than 8 bytes, a CAN FD frame at the nominal bit rate throughout. A length no DLC
//! stands for is padded to the next one, as `ww_link::CanFdFraming` pads.

use exact_units::Nanos;

use crate::{BitRate, BitRates};

/// The longest payload of a classic frame, in bytes.
pub const CLASSIC_FRAME_LEN: usize = 8;
/// The longest payload of a CAN FD frame, in bytes.
pub const FD_FRAME_LEN: usize = 64;

/// The payload lengths that a DLC stands for, by DLC: classic frames take the first nine, CAN FD frames all of them.
pub const DLC_LENS: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// The payload length of a CAN FD frame that holds `len` bytes: `len` padded to the next length of [DLC_LENS].
///
/// # Panics
///
/// When `len` is above 64.
pub const fn padded_len(len: usize) -> usize {
    let mut dlc = 0;
    while dlc < DLC_LENS.len() {
        if DLC_LENS[dlc] as usize >= len {
            return DLC_LENS[dlc] as usize;
        }
        dlc += 1;
    }
    panic!("a CAN FD frame holds 64 bytes at most")
}

/// Start of frame, 11-bit identifier, RTR (RRS in CAN FD) and IDE.
const HEAD_BITS: u64 = 1 + 11 + 2;
/// What a 29-bit identifier adds to it: 18 more bits and one more bit in front of them.
const EXTENSION_BITS: u64 = 18 + 1;
/// The DLC field.
const DLC_BITS: u64 = 4;
/// The CRC of a classic frame.
const CLASSIC_CRC_BITS: u64 = 15;
/// Stuff bit count (4), CRC-17 and their 6 fixed stuff bits.
const FD_CRC17_BITS: u64 = 4 + 17 + 6;
/// Stuff bit count (4), CRC-21 and their 7 fixed stuff bits.
const FD_CRC21_BITS: u64 = 4 + 21 + 7;
/// The longest payload that the CRC-17 protects.
const FD_CRC17_LEN_MAX: u64 = 16;
/// The delimiter after the CRC.
const CRC_DELIMITER_BITS: u64 = 1;
/// ACK slot and its delimiter, end of frame, and the 3 bits of the interframe space.
const TAIL_BITS: u64 = 2 + 7 + 3;

/// Bits of random data for each stuff bit: five equal bits in a row come, on average, 30 bits after a stuff bit.
const RANDOM_BITS_PER_STUFF: u64 = 30;

/// The longest time of a frame with `data_len` bytes of payload: the most stuff bits any identifier and payload can
/// need.
///
/// It is never too short. The fields with fixed values break some of the runs it counts, so the longest real frame is
/// a few bits shorter.
///
/// # Panics
///
/// When `data_len` is above 64 bytes, or a bit rate is 0.
pub const fn worst_case(extended: bool, data_len: usize, rates: BitRates) -> Nanos<u64> {
    let bits = Bits::new(extended, data_len, rates);
    // the first stuff bit follows the 5th equal bit, each further one 4 bits later: a stuff bit starts the next run
    let stuffed = bits.stuffed_nominal + bits.stuffed_data;
    let stuff = bits.stuff_max(stuffed);
    let stuff_nominal = bits.stuff_max(bits.stuffed_nominal);
    let nominal = bits.stuffed_nominal + stuff_nominal + bits.fixed_nominal;
    let data = bits.stuffed_data + (stuff - stuff_nominal) + bits.fixed_data;
    Nanos::new(time(nominal, 1, rates.nominal) + time(data, 1, rates.payload()))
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
pub const fn typical(extended: bool, data_len: usize, rates: BitRates) -> Nanos<u64> {
    let bits = Bits::new(extended, data_len, rates);
    // in parts of a bit, 30 to a bit; the first bit only starts a run
    let part = RANDOM_BITS_PER_STUFF;
    let nominal = (bits.stuffed_nominal + bits.fixed_nominal) * part + bits.stuffed_nominal - 1;
    let data = (bits.stuffed_data + bits.fixed_data) * part + bits.stuffed_data;
    Nanos::new(time(nominal, part, rates.nominal) + time(data, part, rates.payload()))
}

/// The nanoseconds that `count` parts of a bit take, `parts` of them to a bit, rounded up.
const fn time(count: u64, parts: u64, rate: BitRate) -> u64 {
    let rate = rate.get() as u64;
    assert!(rate != 0, "a bit rate is above 0");
    (count * 1_000_000_000).div_ceil(parts * rate)
}

/// The bits of a frame without stuff bits, by the bit rate they are sent at and by whether stuff bits can come between
/// them.
struct Bits {
    fd: bool,
    stuffed_nominal: u64,
    stuffed_data: u64,
    fixed_nominal: u64,
    fixed_data: u64,
}

impl Bits {
    const fn new(extended: bool, data_len: usize, rates: BitRates) -> Self {
        let len = padded_len(data_len) as u64;
        let payload = len * 8;
        let head = HEAD_BITS + if extended { EXTENSION_BITS } else { 0 };
        if rates.data.is_none() && data_len <= CLASSIC_FRAME_LEN {
            // r0, and r1 of an extended frame
            let reserved = if extended { 2 } else { 1 };
            return Bits {
                fd: false,
                stuffed_nominal: head + reserved + DLC_BITS + payload + CLASSIC_CRC_BITS,
                stuffed_data: 0,
                fixed_nominal: CRC_DELIMITER_BITS + TAIL_BITS,
                fixed_data: 0,
            };
        }
        let crc = if len <= FD_CRC17_LEN_MAX {
            FD_CRC17_BITS
        } else {
            FD_CRC21_BITS
        };
        Bits {
            fd: true,
            // FDF, res and BRS: the rate switches in BRS and in the CRC delimiter. What BRS loses at the nominal rate
            // the delimiter gains, so BRS counts as nominal and the delimiter as data
            stuffed_nominal: head + 3,
            // ESI, DLC and payload
            stuffed_data: 1 + DLC_BITS + payload,
            fixed_nominal: TAIL_BITS,
            fixed_data: crc + CRC_DELIMITER_BITS,
        }
    }

    /// The most stuff bits among the first `bits` bits. In a CAN FD frame none follows the last of them: after BRS it
    /// is sent at the data rate, and after the payload a fixed stuff bit takes its place.
    const fn stuff_max(&self, bits: u64) -> u64 {
        (bits - if self.fd { 2 } else { 1 }) / 4
    }
}
