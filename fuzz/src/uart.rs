//! `ww_framer::uart` over a serial line that loses, doubles, changes and invents bytes, cuts packets and carries
//! bursts of noise (TR-7), read in pieces of any size.
//!
//! Whatever the line does, the decoder must not panic, every packet it delivers must be a sent one, in the order sent
//! and once, and every packet whose own bytes arrived untouched must be delivered, so it is in step again right after
//! the last bad byte. Damage passes the CRC-32 with a chance of 2^-32 per damaged packet: the input chooses where the
//! line fails, a generator seeded by it chooses the wrong bytes, so the fuzzer can't build a CRC on purpose.

use arbitrary::Unstructured;
use ww_framer::uart::{Decoder, Encoder, decoder_len_min, encoded_len_max};

const MAX_PACKETS: u8 = 64;
/// Over two COBS blocks of 254.
const MAX_FRAME: usize = 600;
const MAX_NOISE: usize = 700;
/// Longer than the shortest decoder buffer, to read into.
const MAX_SPARE: usize = 64;

/// What one input exercised, for the replay to check that the inputs reach the interesting cases.
#[derive(Default)]
pub struct Outcome {
    /// Packets that arrived untouched, all delivered.
    pub intact: usize,
    /// Packets the line damaged.
    pub damaged: usize,
    /// Packets dropped by the decoder.
    pub dropped: u32,
}

/// xorshift64*: the wrong bytes.
struct Noise(u64);

impl Noise {
    fn byte(&mut self) -> u8 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
    }
}

/// Runs one input, panics on a broken property.
pub fn uart_line(data: &[u8]) -> Outcome {
    let seed = data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    let mut noise = Noise(seed | 1);
    let mut u = Unstructured::new(data);
    let packets: u8 = u.int_in_range(1..=MAX_PACKETS).unwrap_or(1);
    let frame_max: usize = u.int_in_range(1..=MAX_FRAME).unwrap_or(1);
    let chunk: usize = u.int_in_range(1..=80).unwrap_or(1);

    // ---------- the line ----------
    let mut sent: Vec<(Vec<u8>, bool)> = Vec::new();
    let mut line: Vec<u8> = Vec::new();
    for index in 0..packets {
        let len = u.int_in_range(1..=frame_max).unwrap_or(1);
        let fill: u8 = u.arbitrary().unwrap_or(0);
        // the first byte tells the frames apart
        let mut frame = vec![index];
        frame.extend((1..len).map(|i| match fill % 4 {
            0 => 0,
            1 => fill,
            2 => (i % usize::from(fill)) as u8,
            _ => (i as u8).wrapping_mul(fill),
        }));

        let mut wire = Vec::new();
        let mut encoder = Encoder::new(&frame);
        let mut buf = vec![0u8; chunk];
        loop {
            let n = encoder.fill(&mut buf);
            wire.extend_from_slice(&buf[..n]);
            if n < chunk {
                break;
            }
        }
        assert!(wire.len() <= encoded_len_max(len));

        let clean = wire.clone();
        let faults = u.int_in_range(0..=5u8).unwrap_or(0).saturating_sub(2);
        for _ in 0..faults {
            if wire.is_empty() {
                break;
            }
            let at = u.int_in_range(0..=wire.len() - 1).unwrap_or(0);
            match u.int_in_range(0..=5u8).unwrap_or(0) {
                0 => wire[at] ^= noise.byte(),
                1 => {
                    wire.remove(at);
                }
                2 => wire.insert(at, wire[at]),
                3 => wire.insert(at, noise.byte()),
                4 => wire.truncate(at),
                _ => {
                    let end = u.int_in_range(at..=wire.len()).unwrap_or(at);
                    wire[at..end].iter_mut().for_each(|b| *b = noise.byte());
                }
            }
        }
        // a line between packets: quiet, a break, or noise
        match u.int_in_range(0..=7u8).unwrap_or(0) {
            0 => {
                let n = u.int_in_range(0..=MAX_NOISE).unwrap_or(0);
                line.extend((0..n).map(|_| noise.byte()));
            }
            1 => line.extend([0; 20]),
            _ => {}
        }
        sent.push((frame, wire == clean));
        line.extend_from_slice(&wire);
    }

    // ---------- the receiver ----------
    let spare = u.int_in_range(0..=MAX_SPARE).unwrap_or(0);
    let mut rx = Decoder::new(vec![0u8; decoder_len_min(frame_max) + spare], frame_max);
    let mut waiting = sent.iter();
    let mut rest = &line[..];
    while !rest.is_empty() {
        let staging = rx.staging_buf();
        let most = staging.len().min(rest.len());
        assert!(most > 0, "no room to read into");
        let n = u.int_in_range(1..=most).unwrap_or(most);
        staging[..n].copy_from_slice(&rest[..n]);
        rest = &rest[n..];
        rx.commit(n);
        while let Some(packet) = rx.next_packet() {
            loop {
                let Some((frame, intact)) = waiting.next() else {
                    panic!("{packet:02x?} was not sent, or out of order");
                };
                if frame == packet {
                    break;
                }
                assert!(!intact, "{frame:02x?} arrived untouched and was lost");
            }
        }
    }
    for (frame, intact) in waiting {
        assert!(!intact, "{frame:02x?} arrived untouched and was lost");
    }
    let stats = rx.stats();
    let intact = sent.iter().filter(|(_, intact)| *intact).count();
    Outcome {
        intact,
        damaged: sent.len() - intact,
        dropped: stats.corrupted + stats.oversized,
    }
}
