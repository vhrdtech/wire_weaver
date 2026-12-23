//! Packets on a serial line: [Encoder] and [Decoder] give a UART, which has neither packet boundaries nor a
//! checksum, whole and checked packets. A frame of [Tx](crate::Tx) goes into each, as into a USB packet.
//!
//! One packet on the line, the CRC-32/ISO-HDLC ([Crc32IsoHdlc]) of the frame little endian:
//!
//! | `00` | COBS(frame, CRC-32) | `00` |
//! |------|---------------------|------|
//!
//! COBS writes `00` nowhere inside, so a `00` always ends a packet, whatever the receiver missed before it: it is in
//! step again at the next one. Runs of `00` (the end of one packet and the start of the next, a break condition, an
//! unpowered line) are empty packets, which a receiver skips.
//!
//! - **Why COBS**: it adds 1 byte per started block of 254, always. Escaping (SLIP, HDLC) adds nothing to most
//!   packets, but doubles the worst one, and buffers and time limits are sized for the worst.
//! - **Why a delimiter at both ends**: noise on a quiet line ends at the packet's first `00`, and a corrupted `00`
//!   doesn't merge two packets. Without it either costs the next packet too.
//! - **Why CRC-32**: a lost or doubled byte shifts everything after it, which no CRC is guaranteed to notice. A
//!   corrupted packet then passes with a chance of 2^-32, against 2^-16 for a CRC-16, for 2 bytes more.
//!
//! ```
//! use ww_framer::uart::{Decoder, Encoder};
//!
//! let mut line = [0u8; 16];
//! let len = Encoder::new(&[1, 0, 2]).fill(&mut line);
//!
//! let mut rx = Decoder::new([0u8; 32], 16);
//! rx.staging_buf()[..len].copy_from_slice(&line[..len]);
//! rx.commit(len);
//! assert_eq!(rx.next_packet(), Some(&[1, 0, 2][..]));
//! assert_eq!(rx.next_packet(), None);
//! ```

use crate::crc::{Crc32IsoHdlc, CrcAlgorithm};

/// Ends a packet, and starts one.
pub const DELIMITER: u8 = 0;
/// Bytes of the checksum after the frame.
pub const CRC_LEN: usize = 4;
/// Longest run of bytes other than `00` one COBS code byte covers.
const BLOCK_LEN_MAX: usize = 254;
/// The code of a full block, after which no `00` is implied.
const FULL_BLOCK: u8 = 0xff;

/// The most bytes a frame of `frame_len` bytes takes on the line: its CRC, a code byte per started block of 254, and
/// both delimiters.
pub const fn encoded_len_max(frame_len: usize) -> usize {
    let covered = frame_len + CRC_LEN;
    2 + covered + covered.div_ceil(BLOCK_LEN_MAX)
}

/// The shortest buffer of a [Decoder] for frames of up to `frame_len_max` bytes. A longer one takes more bytes per
/// read.
pub const fn decoder_len_min(frame_len_max: usize) -> usize {
    frame_len_max + CRC_LEN + 1
}

/// Writes one packet in chunks of any size, so that a sender needs no buffer as long as the packet.
pub struct Encoder<'f> {
    frame: &'f [u8],
    crc: [u8; CRC_LEN],
    /// The next byte of the frame followed by the CRC
    at: usize,
    step: Step,
}

#[derive(Copy, Clone)]
enum Step {
    Start,
    Code,
    /// `left` bytes to copy, then a `00` the code implies unless the block is full
    Block {
        left: u8,
        full: bool,
    },
    End,
    Done,
}

impl<'f> Encoder<'f> {
    /// The packet of `frame`. An empty frame is one too, which a [Decoder] drops.
    pub fn new(frame: &'f [u8]) -> Self {
        Encoder {
            frame,
            crc: Crc32IsoHdlc::checksum(&[], frame).to_le_bytes(),
            at: 0,
            step: Step::Start,
        }
    }

    /// The bytes from `at` on that lie together in memory: of the frame, then of the CRC.
    fn rest(&self) -> &[u8] {
        match self.frame.get(self.at..) {
            Some(rest) if !rest.is_empty() => rest,
            _ => self.crc.get(self.at - self.frame.len()..).unwrap_or(&[]),
        }
    }

    /// Length of the block that starts at `at`.
    fn block_len(&self) -> u8 {
        let frame = self.frame.get(self.at..).unwrap_or(&[]);
        let crc = &self.crc[self.at.saturating_sub(self.frame.len()).min(CRC_LEN)..];
        frame
            .iter()
            .chain(crc)
            .take(BLOCK_LEN_MAX)
            .take_while(|b| **b != 0)
            .count() as u8
    }

    /// Writes the next bytes of the packet into `out`, returns how many. Less than `out.len()` only at the packet's
    /// end, 0 once all of it was written.
    pub fn fill(&mut self, out: &mut [u8]) -> usize {
        let end = self.frame.len() + CRC_LEN;
        let mut len = 0;
        while len < out.len() {
            match self.step {
                Step::Start => {
                    out[len] = DELIMITER;
                    len += 1;
                    self.step = Step::Code;
                }
                Step::Code => {
                    let left = self.block_len();
                    out[len] = left + 1;
                    len += 1;
                    let full = left as usize == BLOCK_LEN_MAX;
                    self.step = Step::Block { left, full };
                }
                Step::Block { left: 0, full } => {
                    self.step = if self.at == end {
                        Step::End
                    } else {
                        // the zero the code implies
                        self.at += usize::from(!full);
                        Step::Code
                    };
                }
                Step::Block { left, full } => {
                    let rest = self.rest();
                    let n = rest.len().min(left as usize).min(out.len() - len);
                    out[len..len + n].copy_from_slice(&rest[..n]);
                    len += n;
                    self.at += n;
                    self.step = Step::Block {
                        left: left - n as u8,
                        full,
                    };
                }
                Step::End => {
                    out[len] = DELIMITER;
                    len += 1;
                    self.step = Step::Done;
                }
                Step::Done => break,
            }
        }
        len
    }
}

/// What a [Decoder] dropped so far, for link statistics. The counters wrap.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UartStats {
    /// Packets that were cut short or failed their CRC, bytes of noise between two delimiters included.
    pub corrupted: u32,
    /// Packets longer than the receiver takes, or two merged by a lost delimiter.
    pub oversized: u32,
}

/// Takes packets out of the bytes of a serial line, decoding in place in its one buffer `B`.
///
/// Bytes are read into [staging_buf](Self::staging_buf) and [committed](Self::commit), then
/// [next_packet](Self::next_packet) gives the packets they completed. Nothing is lost between calls, so a read may be
/// cancelled.
pub struct Decoder<B> {
    buf: B,
    frame_len_max: usize,
    /// Bytes of the packet so far, decoded, at the start of `buf`
    len: usize,
    /// Bytes read and not decoded yet: `buf[next..end]`
    next: usize,
    end: usize,
    /// Bytes of the current block still to come
    left: u8,
    /// Its code byte, 0 before the packet's first
    code: u8,
    /// The packet is longer than allowed, the rest of it is skipped
    skip: bool,
    stats: UartStats,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Decoder<B> {
    /// A decoder of frames of up to `frame_len_max` bytes.
    ///
    /// # Panics
    ///
    /// When `buf` is shorter than [decoder_len_min].
    pub fn new(buf: B, frame_len_max: usize) -> Self {
        assert!(
            buf.as_ref().len() >= decoder_len_min(frame_len_max),
            "the buffer holds a frame, its CRC and a byte to read into"
        );
        Decoder {
            buf,
            frame_len_max,
            len: 0,
            next: 0,
            end: 0,
            left: 0,
            code: 0,
            skip: false,
            stats: UartStats::default(),
        }
    }

    /// The longest frame it takes.
    pub fn frame_len_max(&self) -> usize {
        self.frame_len_max
    }

    /// What was dropped so far.
    pub fn stats(&self) -> UartStats {
        self.stats
    }

    /// Where to read bytes into, never empty once [next_packet](Self::next_packet) returned `None`.
    pub fn staging_buf(&mut self) -> &mut [u8] {
        let end = self.end;
        &mut self.buf.as_mut()[end..]
    }

    /// The first `len` bytes of [staging_buf](Self::staging_buf) were read.
    pub fn commit(&mut self, len: usize) {
        self.end = (self.end + len).min(self.buf.as_ref().len());
    }

    /// Forgets what was received, for a line that went down.
    pub fn reset(&mut self) {
        self.next = 0;
        self.end = 0;
        self.start_packet();
    }

    fn start_packet(&mut self) {
        self.len = 0;
        self.left = 0;
        self.code = 0;
        self.skip = false;
    }

    /// The next whole packet whose CRC is right: its frame. `None` when more bytes are needed.
    pub fn next_packet(&mut self) -> Option<&[u8]> {
        let len = self.decode()?;
        self.buf.as_ref().get(..len)
    }

    /// Decodes up to the end of the next good packet, returns the length of its frame at the start of `buf`.
    fn decode(&mut self) -> Option<usize> {
        let covered_max = self.frame_len_max + CRC_LEN;
        let buf = self.buf.as_mut();
        while self.next < self.end {
            if self.left > 0 && !self.skip {
                // the bytes of a block, moved down in one go: most of the work
                let to_end = (self.end - self.next).min(covered_max - self.len);
                let (mut from, mut to) = (self.next, self.len);
                let until = from + to_end.min(self.left as usize);
                while from < until && buf[from] != DELIMITER {
                    buf[to] = buf[from];
                    from += 1;
                    to += 1;
                }
                self.left -= (from - self.next) as u8;
                self.next = from;
                self.len = to;
                if self.next == self.end {
                    break;
                }
            }
            let byte = buf[self.next];
            self.next += 1;
            if byte == DELIMITER {
                let (len, code, cut, skip) = (self.len, self.code, self.left > 0, self.skip);
                self.len = 0;
                self.left = 0;
                self.code = 0;
                self.skip = false;
                if code == 0 || skip {
                    // nothing since the last delimiter, or counted already
                    continue;
                }
                if !cut && let Some(frame_len) = checked(&buf[..len]) {
                    return Some(frame_len);
                }
                self.stats.corrupted = self.stats.corrupted.wrapping_add(1);
                continue;
            }
            if self.skip {
                continue;
            }
            let decoded = if self.left > 0 {
                self.left -= 1;
                byte
            } else {
                let before = core::mem::replace(&mut self.code, byte);
                self.left = byte - 1;
                if before == 0 || before == FULL_BLOCK {
                    continue;
                }
                0
            };
            if self.len == covered_max {
                self.skip = true;
                self.stats.oversized = self.stats.oversized.wrapping_add(1);
                self.len = 0;
                continue;
            }
            // behind `next`: a code byte came before the packet's first decoded byte
            buf[self.len] = decoded;
            self.len += 1;
        }
        self.next = self.len;
        self.end = self.len;
        None
    }
}

/// The length of the frame in `covered`, a frame and its CRC, when the CRC is right. An empty frame carries nothing.
fn checked(covered: &[u8]) -> Option<usize> {
    let (frame, crc) = covered.split_last_chunk::<CRC_LEN>()?;
    let good = !frame.is_empty() && Crc32IsoHdlc::checksum(&[], frame).to_le_bytes() == *crc;
    good.then_some(frame.len())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use super::*;

    const FRAME_MAX: usize = 600;

    fn encode(frame: &[u8], chunk: usize) -> Vec<u8> {
        let mut encoder = Encoder::new(frame);
        let mut line = Vec::new();
        let mut buf = vec![0u8; chunk];
        loop {
            let n = encoder.fill(&mut buf);
            line.extend_from_slice(&buf[..n]);
            if n < chunk {
                return line;
            }
        }
    }

    /// Every packet of `line`, read `read` bytes at a time.
    fn decode(rx: &mut Decoder<Vec<u8>>, mut line: &[u8], read: usize) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        while !line.is_empty() {
            let staging = rx.staging_buf();
            let n = read.min(staging.len()).min(line.len());
            assert!(n > 0, "room to read into");
            staging[..n].copy_from_slice(&line[..n]);
            line = &line[n..];
            rx.commit(n);
            while let Some(p) = rx.next_packet() {
                packets.push(p.to_vec());
            }
        }
        packets
    }

    fn decoder() -> Decoder<Vec<u8>> {
        Decoder::new(vec![0; decoder_len_min(FRAME_MAX)], FRAME_MAX)
    }

    /// Frames of every length around the block limit: without zeros, all zeros, a few of them.
    fn frames() -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for len in (1..20).chain(245..262).chain(500..516) {
            frames.push(vec![0xa5; len]);
            frames.push(vec![0; len]);
            frames.push((0..len).map(|i| (i % 7) as u8).collect());
            let mut last_zero = vec![1; len];
            last_zero[len - 1] = 0;
            frames.push(last_zero);
        }
        frames
    }

    #[test]
    fn round_trip_at_every_chunk_and_read_size() {
        for frame in frames() {
            let line = encode(&frame, 4096);
            assert!(line.len() <= encoded_len_max(frame.len()));
            let inside = &line[1..line.len() - 1];
            assert!(!inside.contains(&0), "a delimiter inside {inside:02x?}");
            for size in [1, 2, 3, 16, 64, 1000] {
                assert_eq!(encode(&frame, size), line, "chunks of {size}");
                let mut rx = decoder();
                assert_eq!(decode(&mut rx, &line, size), [&frame[..]]);
                assert_eq!(rx.stats(), UartStats::default());
            }
        }
    }

    /// The line format's bytes: they carry the hello, so they never change.
    #[test]
    fn line_bytes() {
        let crc = ww_crc::CRC32_ISO_HDLC.checksum(&[1, 0, 2]).to_le_bytes();
        assert!(!crc.contains(&0));
        let [a, b, c, d] = crc;
        assert_eq!(encode(&[1, 0, 2], 64), [0, 2, 1, 6, 2, a, b, c, d, 0]);
    }

    /// One byte flipped, lost, doubled or inserted anywhere costs at most the packet it hits.
    #[test]
    fn one_bad_byte_costs_one_packet() {
        let frames: Vec<Vec<u8>> = (0..5u8).map(|i| vec![i, 0, 7, i ^ 0xff, 3]).collect();
        let line: Vec<u8> = frames.iter().flat_map(|f| encode(f, 64)).collect();
        let mut lines = Vec::new();
        for at in 0..line.len() {
            for value in 0..=255 {
                let mut changed = line.clone();
                changed[at] = value;
                lines.push(changed);
                let mut inserted = line.clone();
                inserted.insert(at, value);
                lines.push(inserted);
            }
            let mut lost = line.clone();
            lost.remove(at);
            lines.push(lost);
        }
        for line in lines {
            let got = decode(&mut decoder(), &line, 64);
            assert!(got.len() >= frames.len() - 1, "{got:02x?} of {line:02x?}");
            let mut sent = frames.iter();
            for packet in &got {
                assert!(sent.any(|f| f == packet), "{packet:02x?} was not sent");
            }
        }
    }

    #[test]
    fn resynchronises_after_noise_a_cut_packet_and_a_break() {
        let good = encode(&[1, 2, 3], 64);
        let mut line = vec![0x55, 0xff, 0x12];
        line.extend_from_slice(&good);
        line.extend_from_slice(&good[..5]);
        line.extend_from_slice(&good);
        line.extend_from_slice(&[0; 50]);
        line.extend_from_slice(&good);
        let mut rx = decoder();
        assert_eq!(decode(&mut rx, &line, 7), vec![vec![1, 2, 3]; 3]);
        assert_eq!(rx.stats().corrupted, 2);
    }

    #[test]
    fn a_packet_too_long_is_skipped() {
        let mut rx = Decoder::new(vec![0; decoder_len_min(8)], 8);
        let mut line = encode(&[1; 9], 64);
        line.extend(encode(&[2; 600], 1024));
        line.extend(encode(&[3; 8], 64));
        assert_eq!(decode(&mut rx, &line, 64), [[3; 8]]);
        let stats = UartStats {
            corrupted: 0,
            oversized: 2,
        };
        assert_eq!(rx.stats(), stats);
    }

    #[test]
    fn an_empty_frame_is_dropped() {
        let mut rx = decoder();
        assert!(decode(&mut rx, &encode(&[], 64), 64).is_empty());
    }

    #[test]
    fn reset_drops_a_packet_in_progress() {
        let line = encode(&[1, 2, 3], 64);
        let mut rx = decoder();
        assert!(decode(&mut rx, &line[..5], 64).is_empty());
        rx.reset();
        assert_eq!(decode(&mut rx, &line, 64), [[1, 2, 3]]);
        assert_eq!(rx.stats(), UartStats::default());
    }
}
