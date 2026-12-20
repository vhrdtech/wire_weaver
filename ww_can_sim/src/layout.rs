//! The bits of a frame on the wire: which fields it has, where the stuff bits go and how long each part takes.

use std::time::Duration;

use crate::bus::BusConfig;
use crate::fault::Field;
use crate::frame::{Format, Frame};

/// Equal bits in a row after which a transmitter inserts one of the other value.
const STUFF_AFTER: u32 = 5;
/// CRC-15/CAN, `x^15` left out.
const CRC15_POLY: u16 = 0x4599;
/// Stuff bit count (4), CRC-17 and their 6 fixed stuff bits.
const FD_CRC17_FIELD: u32 = 4 + 17 + 6;
/// Stuff bit count (4), CRC-21 and their 7 fixed stuff bits.
const FD_CRC21_FIELD: u32 = 4 + 21 + 7;
/// Longest payload of a CAN FD frame that the CRC-17 protects, in bytes.
const FD_CRC17_LEN_MAX: usize = 16;
/// End of frame, in bits.
const EOF: u32 = 7;

/// The bits of one frame.
#[derive(Clone, Debug)]
pub(crate) struct Layout {
    /// From the start of frame to the last bit the dynamic stuffing covers, stuff bits included. `true` is recessive.
    bits: Vec<bool>,
    /// Where each part ends, counted in bits from the start of frame
    control_end: u32,
    data_end: u32,
    crc_end: u32,
    /// First bit at the data phase rate and the first one after them; equal without a rate switch
    fast: (u32, u32),
}

impl Layout {
    /// The bits of `frame`, sent by an error passive node when `sender_passive` is set (the ESI bit of CAN FD).
    pub(crate) fn new(frame: &Frame, sender_passive: bool) -> Self {
        let mut raw = Raw::default();
        raw.push(0, 1); // SOF
        let (base, extension) = frame.id().parts();
        raw.push(base, 11);
        match extension {
            Some(extension) => {
                raw.push(0b11, 2); // SRR, IDE
                raw.push(extension, 18);
                raw.push(0, 1); // RTR
            }
            None => raw.push(0, 2), // RTR, IDE
        }
        let mut switch_at = None;
        match frame.format() {
            // r1 of an extended frame, r0
            Format::Classic => raw.push(0, if extension.is_some() { 2 } else { 1 }),
            Format::Fd { rate_switch } => {
                raw.push(0b10, 2); // FDF, res
                raw.push(u32::from(rate_switch), 1); // BRS
                switch_at = rate_switch.then_some(raw.0.len());
                raw.push(u32::from(sender_passive), 1); // ESI
            }
        }
        raw.push(frame.dlc(), 4);
        let control = raw.0.len();
        for byte in frame.data() {
            raw.push(u32::from(*byte), 8);
        }
        let data = raw.0.len();
        if !frame.is_fd() {
            let crc = crc15(&raw.0);
            raw.push(u32::from(crc), 15);
        }
        let (mut bits, ends) = stuff(&raw.0);
        if frame.is_fd() {
            // the fixed stuff bit in front of the stuff count takes the place of a last dynamic one
            bits.truncate(ends[data - 1] as usize);
        }
        let stuffed = bits.len() as u32;
        let crc_end = match frame.format() {
            Format::Classic => stuffed,
            Format::Fd { .. } if frame.data().len() <= FD_CRC17_LEN_MAX => stuffed + FD_CRC17_FIELD,
            Format::Fd { .. } => stuffed + FD_CRC21_FIELD,
        };
        Self {
            control_end: ends[control - 1],
            data_end: ends[data - 1],
            crc_end,
            // The rate switches at the sample points of BRS and of the CRC delimiter: what BRS loses at the slow
            // rate the delimiter gains, so BRS counts as slow and the delimiter as fast
            fast: switch_at.map_or((0, 0), |raw| (ends[raw - 1], crc_end + 1)),
            bits,
        }
    }

    /// The bit at which `self` and `other` first differ, with whether `self` sends the recessive one there. `None`
    /// when they are the same on the wire.
    pub(crate) fn first_difference(&self, other: &Self) -> Option<(u32, bool)> {
        let at = self
            .bits
            .iter()
            .zip(&other.bits)
            .position(|(a, b)| a != b)?;
        Some((at as u32, self.bits[at]))
    }

    /// Bits from the start of frame through `field`.
    pub(crate) fn end_of(&self, field: Field) -> u32 {
        match field {
            Field::Control => self.control_end,
            Field::Data => self.data_end,
            Field::Crc => self.crc_end,
            // the CRC delimiter, the ACK slot
            Field::Ack => self.crc_end + 2,
            // and the ACK delimiter
            Field::Eof => self.ack_delimiter_end() + EOF,
        }
    }

    /// Bits from the start of frame through the ACK delimiter, where a receiver reports a wrong CRC.
    pub(crate) fn ack_delimiter_end(&self) -> u32 {
        self.end_of(Field::Ack) + 1
    }

    /// The field that holds the bit at index `bit`.
    pub(crate) fn field_at(&self, bit: u32) -> Field {
        [Field::Control, Field::Data, Field::Crc, Field::Ack]
            .into_iter()
            .find(|field| bit < self.end_of(*field))
            .unwrap_or(Field::Eof)
    }

    /// How long the first `bits` bits take.
    pub(crate) fn duration(&self, bits: u32, config: &BusConfig) -> Duration {
        let (from, to) = self.fast;
        let fast = bits.clamp(from, to) - from;
        match config.data_rate {
            Some(data_rate) => config.bit_rate.bits(bits - fast) + data_rate.bits(fast),
            None => config.bit_rate.bits(bits),
        }
    }
}

/// Bits before stuffing, `true` is recessive
#[derive(Default)]
struct Raw(Vec<bool>);

impl Raw {
    /// Appends the low `count` bits of `value`, the highest first.
    fn push(&mut self, value: u32, count: u32) {
        self.0
            .extend((0..count).rev().map(|bit| value >> bit & 1 != 0));
    }
}

/// `raw` with its stuff bits, and for each raw bit how many bits are sent through it, a stuff bit right after it not
/// counted.
fn stuff(raw: &[bool]) -> (Vec<bool>, Vec<u32>) {
    let mut bits = Vec::with_capacity(raw.len() + raw.len() / 4);
    let mut ends = Vec::with_capacity(raw.len());
    let mut last = None;
    let mut run = 0;
    for bit in raw {
        run = if last == Some(*bit) { run + 1 } else { 1 };
        last = Some(*bit);
        bits.push(*bit);
        ends.push(bits.len() as u32);
        if run == STUFF_AFTER {
            bits.push(!bit);
            last = Some(!bit);
            run = 1;
        }
    }
    (bits, ends)
}

fn crc15(bits: &[bool]) -> u16 {
    bits.iter().fold(0, |crc, bit| {
        let feedback = (crc >> 14 & 1 != 0) != *bit;
        let shifted = crc << 1 & 0x7fff;
        if feedback {
            shifted ^ CRC15_POLY
        } else {
            shifted
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{FD_LEN_MAX, Id};
    use crate::timing::BitRate;

    fn standard(id: u16) -> Id {
        Id::standard(id).unwrap()
    }

    fn eof_end(frame: &Frame) -> u32 {
        Layout::new(frame, false).end_of(Field::Eof)
    }

    #[test]
    fn crc15_matches_the_catalogue() {
        // CRC-15/CAN of the catalogue of parametrised CRC algorithms: check 0x059e
        let mut raw = Raw::default();
        for byte in b"123456789" {
            raw.push(u32::from(*byte), 8);
        }
        assert_eq!(crc15(&raw.0), 0x059e);
    }

    #[test]
    fn a_frame_of_zeros_gets_a_stuff_bit_after_every_five() {
        // SOF, ID, RTR, IDE, r0, DLC and the CRC are 34 zeros: 6 stuff bits. Then the delimiters, ACK and EOF, 10 bits
        let frame = Frame::classic(standard(0), &[]).unwrap();
        assert_eq!(eof_end(&frame), 34 + 6 + 10);
    }

    #[test]
    fn a_stuff_bit_starts_the_next_run() {
        // 5 zeros, then ones: the stuff bit is the first of five ones, so the next stuff bit comes 4 ones later
        let raw: Vec<bool> = [vec![false; 5], vec![true; 8]].concat();
        let (bits, ends) = stuff(&raw);
        let sent: String = bits.iter().map(|b| if *b { '1' } else { '0' }).collect();
        assert_eq!(sent, "000001111101111");
        assert_eq!(ends[4], 5);
        assert_eq!(ends[5], 7);
    }

    #[test]
    fn classic_frames_have_the_bits_another_implementation_counts() {
        // counted by a separate script: polynomial division on a string of bits, then stuffing by its last five
        for (id, data, bits) in [
            (standard(0x123), &[1, 2, 3][..], 72),
            (standard(0x14), &[1], 55),
            (standard(0), &[0; 8], 124),
            (standard(0x7ff), &[0xff; 8], 123),
            (standard(0x555), &[0x55; 8], 109),
            (Id::extended(0x1fff_ffff).unwrap(), &[0xff; 8], 146),
            (Id::extended(0x1f33_4455).unwrap(), &[0x11, 0x22], 82),
            (Id::extended(0).unwrap(), &[], 71),
        ] {
            let frame = Frame::classic(id, data).unwrap();
            assert_eq!(eof_end(&frame), bits, "{frame:?}");
        }
    }

    #[test]
    fn classic_frames_stay_within_the_known_bounds() {
        // without stuff bits and intermission: 44 bits and the payload, 64 for an extended frame (ISO 11898-1); a
        // stuff bit at most every 4 bits after the first
        for byte in 0..=u8::MAX {
            for len in 0..=8u32 {
                let data = vec![byte; len as usize];
                for (id, unstuffed, stuffed_part) in [
                    (standard(0x555), 44, 34),
                    (Id::extended(0x1555_5555).unwrap(), 64, 54),
                ] {
                    let frame = Frame::classic(id, &data).unwrap();
                    let bits = eof_end(&frame);
                    let shortest = unstuffed + 8 * len;
                    assert!(bits >= shortest, "{frame:?}: {bits} bits");
                    assert!(
                        bits <= shortest + (stuffed_part + 8 * len - 1) / 4,
                        "{frame:?}: {bits} bits"
                    );
                }
            }
        }
    }

    #[test]
    fn fd_frames_have_fixed_stuffing_in_the_crc_field() {
        // alternating bits need no stuffing; the control field's own runs are too short for it
        let data = [0x55; FD_LEN_MAX];
        let header = 1 + 11 + 2 + 2 + 2 + 4;
        for (len, crc) in [
            (8, FD_CRC17_FIELD),
            (16, FD_CRC17_FIELD),
            (20, FD_CRC21_FIELD),
            (64, FD_CRC21_FIELD),
        ] {
            let frame = Frame::fd(standard(0x555), &data[..len], false).unwrap();
            let layout = Layout::new(&frame, false);
            let stuffed = layout.end_of(Field::Data) - header - 8 * len as u32;
            assert!(
                stuffed <= 1,
                "{stuffed} stuff bits in {len} alternating bytes"
            );
            assert_eq!(
                layout.end_of(Field::Crc) - layout.end_of(Field::Data),
                crc,
                "{len} bytes"
            );
        }
    }

    #[test]
    fn the_data_phase_runs_at_its_own_rate() {
        let slow = Frame::fd(standard(0x555), &[0x55; 64], false).unwrap();
        let fast = Frame::fd(standard(0x555), &[0x55; 64], true).unwrap();
        let config = BusConfig::fd(BitRate::M1, BitRate::M8);
        let time = |frame: &Frame| {
            let layout = Layout::new(frame, false);
            layout.duration(layout.end_of(Field::Eof), &config)
        };
        let layout = Layout::new(&fast, false);
        // SOF, ID, RRS, IDE, FDF, res and BRS before the switch; the ACK slot, its delimiter and EOF after it
        let total = layout.end_of(Field::Eof);
        let slow_bits = 17 + 9;
        assert_eq!(
            time(&fast),
            BitRate::M1.bits(slow_bits) + BitRate::M8.bits(total - slow_bits)
        );
        assert!(time(&slow) > time(&fast) * 6);
    }

    #[test]
    fn a_bit_belongs_to_the_field_that_holds_it() {
        let layout = Layout::new(&Frame::classic(standard(0x123), &[0x55; 2]).unwrap(), false);
        assert_eq!(layout.field_at(0), Field::Control);
        assert_eq!(layout.field_at(layout.control_end), Field::Data);
        assert_eq!(layout.field_at(layout.data_end), Field::Crc);
        assert_eq!(layout.field_at(layout.crc_end), Field::Ack);
        assert_eq!(layout.field_at(layout.ack_delimiter_end()), Field::Eof);
    }
}
