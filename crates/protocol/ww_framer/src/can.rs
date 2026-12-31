//! [CanHead]: a [Head] whose kind bits travel in the medium's frame metadata (the identifier of a CAN frame) and
//! whose length is the frame's own (the DLC), for frames too short to spend a byte on either. [CanFdHead]: the
//! heads of a CAN FD frame, in band, several messages per frame and the frame padded to its DLC's length.

use shrink_wrap::{BufReader, BufWriter};

use crate::framed::U2Head;
use crate::traits::{Head, HeadLen, MessageKind, RdError, WrError};

/// The bits of a [CanHead] that travel out of band, in the CAN identifier: `mm` (the piece's [MessageKind]) and
/// `uu` (the channel, the user kind 0..=2, or 3 when the user kind is the first byte of the frame).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct CanHeadBits {
    pub kind: MessageKind,
    /// 0..=3, see [CanHeadBits].
    pub channel: u8,
}

impl CanHeadBits {
    /// The channel that says the user kind is in the frame's first byte.
    pub const EXTENDED: u8 = 3;

    /// As 4 bits, `mmuu`.
    pub fn to_bits(self) -> u8 {
        ((self.kind as u8) << 2) | (self.channel & 0b11)
    }

    /// From 4 bits `mmuu` (only the lowest 4 bits of `bits` are used).
    pub fn from_bits(bits: u8) -> Self {
        CanHeadBits {
            kind: MessageKind::from_bits(bits >> 2),
            channel: bits & 0b11,
        }
    }
}

impl Default for CanHeadBits {
    fn default() -> Self {
        CanHeadBits {
            kind: MessageKind::Full,
            channel: 0,
        }
    }
}

/// A head with its kind out of band ([CanHeadBits]) and no length but a Start's: one message per frame, whose
/// length the frame gives. In the frame:
///
/// - a user kind above 2: one byte, the user kind (channel 3);
/// - a Start: two bytes, the message's total length, big-endian (up to 65535 bytes).
///
/// Full, Continue and End carry nothing else, so an 8-byte frame carries 8 bytes of a Full or a Continue, 6 of a
/// Start, and of an End 8 less the checksum's.
pub struct CanHead;

impl Head for CanHead {
    type UserKind = u8;
    type OutOfBand = CanHeadBits;
    const MAX_HEAD_SIZE: usize = 3;

    fn write(
        kind: MessageKind,
        user_kind: u8,
        len: usize,
        wr: &mut BufWriter<'_>,
    ) -> Result<CanHeadBits, WrError> {
        let channel = if user_kind < CanHeadBits::EXTENDED {
            user_kind
        } else {
            wr.write_u8(user_kind)?;
            CanHeadBits::EXTENDED
        };
        if kind == MessageKind::Start {
            let len = u16::try_from(len).map_err(|_| WrError::TooBig)?;
            wr.write_raw_slice(&len.to_be_bytes())?;
        }
        Ok(CanHeadBits { kind, channel })
    }

    fn read(
        rd: &mut BufReader<'_>,
        bits: CanHeadBits,
    ) -> Result<(MessageKind, u8, HeadLen), RdError> {
        let user_kind = if bits.channel < CanHeadBits::EXTENDED {
            bits.channel
        } else {
            rd.read_u8()?
        };
        let len = if bits.kind == MessageKind::Start {
            let len = rd.read_raw_slice(2)?;
            HeadLen::Field(u16::from_be_bytes([len[0], len[1]]) as usize)
        } else {
            HeadLen::FrameRest
        };
        Ok((bits.kind, user_kind, len))
    }
}

/// Payload lengths a CAN FD frame can have, one per DLC.
pub const FD_FRAME_LENS: [usize; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// The longest CAN FD frame.
pub const FD_FRAME_LEN: usize = 64;

/// The heads of a CAN FD frame: a [U2Head] in band before each piece, so a frame holds several messages, padded
/// with zero bytes to the next length a DLC stands for ([FD_FRAME_LENS]).
///
/// A zero byte where a head would start is the padding: as a [U2Head] it would be an empty Full message of user
/// kind 0, so such a message is written in the 2-byte form (`0x08 0x00`) instead. Every other head starts with a
/// non-zero byte.
pub struct CanFdHead;

impl Head for CanFdHead {
    type UserKind = u8;
    type OutOfBand = ();
    const MAX_HEAD_SIZE: usize = U2Head::MAX_HEAD_SIZE;
    const FRAME_LENS: &'static [usize] = &FD_FRAME_LENS;

    fn write(
        kind: MessageKind,
        user_kind: u8,
        len: usize,
        wr: &mut BufWriter<'_>,
    ) -> Result<(), WrError> {
        if kind == MessageKind::Full && user_kind == 0 && len == 0 {
            // `mmuu_10ll llll_llll` with a length of 0
            wr.write_raw_slice(&[0b0000_1000, 0])?;
            return Ok(());
        }
        U2Head::write(kind, user_kind, len, wr)
    }

    fn read(rd: &mut BufReader<'_>, _: ()) -> Result<(MessageKind, u8, HeadLen), RdError> {
        let mut peek = *rd;
        if peek.read_u8()? == 0 {
            return Err(RdError::Padding);
        }
        U2Head::read(rd, ())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::{CanHead, CanHeadBits};
    use crate::crc::{Crc16Usb, CrcChecksum};
    use crate::pieces::pieces_out_of_band;
    use crate::prefix::NopPrefix;
    use crate::traits::{MessageKind, NopTail};
    use crate::{FramedRx, Tx};

    type C = CrcChecksum<Crc16Usb>;
    type Frames = Vec<(CanHeadBits, Vec<u8>)>;

    /// The 8-byte frames of `messages`, each with its identifier bits.
    fn send(messages: &[(u8, &[u8])]) -> Frames {
        let mut buf = [0u8; 8];
        let mut tx = Tx::<CanHead, C, NopTail>::new(&mut buf);
        let mut frames = Vec::new();
        for &(kind, message) in messages {
            while !tx.write(kind, message).expect("fits an 8-byte frame") {
                let (len, bits) = tx.flush_frame().expect("a piece went in");
                frames.push((bits, tx.buf()[..len].to_vec()));
            }
        }
        if let Some((len, bits)) = tx.flush_frame() {
            frames.push((bits, tx.buf()[..len].to_vec()));
        }
        frames
    }

    fn receive(frames: &Frames) -> Vec<(u8, Vec<u8>)> {
        let mut buf = [0u8; 256];
        let mut rx = FramedRx::<CanHead, C, NopTail>::new(&mut buf);
        let mut messages = Vec::new();
        for (bits, frame) in frames {
            rx.stage_with((), *bits, frame).expect("room for a frame");
            loop {
                rx.reassemble();
                let Some((kind, message)) = rx.message() else {
                    break;
                };
                messages.push((kind, message.to_vec()));
            }
        }
        messages
    }

    fn bits(kind: MessageKind, channel: u8) -> CanHeadBits {
        CanHeadBits { kind, channel }
    }

    #[test]
    fn one_message_per_frame_with_the_head_out_of_band() {
        let frames = send(&[(1, &[1, 2, 3]), (0, &[]), (5, &[9; 7])]);
        assert_eq!(
            frames,
            [
                (bits(MessageKind::Full, 1), [1, 2, 3].to_vec()),
                // an empty message is a frame with no byte
                (bits(MessageKind::Full, 0), [].to_vec()),
                // the user kind takes the first byte
                (
                    bits(MessageKind::Full, 3),
                    [5, 9, 9, 9, 9, 9, 9, 9].to_vec()
                ),
            ]
        );
        assert_eq!(
            receive(&frames),
            [
                (1, [1, 2, 3].to_vec()),
                (0, [].to_vec()),
                (5, [9; 7].to_vec())
            ]
        );
    }

    #[test]
    fn a_whole_message_passes_the_only_slot() {
        let long: Vec<u8> = (1..=20).collect();
        let split = send(&[(1, &long)]);
        let urgent = send(&[(2, &[7]), (0, &[])]);
        let mut buf = [0u8; 64];
        let mut rx = FramedRx::<CanHead, C, NopTail, NopPrefix, u8>::new(&mut buf);
        let mut got = Vec::new();
        for (bits, frame) in &split {
            // key 2's frames come before each frame of key 1's message, an empty one too
            for (key, bits, frame) in urgent
                .iter()
                .map(|(bits, frame)| (2, bits, frame))
                .chain([(1, bits, frame)])
            {
                rx.stage_with(key, *bits, frame).expect("room for a frame");
                loop {
                    rx.reassemble();
                    let Some((key, _, message)) = rx.keyed_message() else {
                        break;
                    };
                    got.push((key, message.to_vec()));
                }
            }
        }
        let mut expected: Vec<(u8, Vec<u8>)> = split
            .iter()
            .flat_map(|_| [(2, [7].to_vec()), (2, Vec::new())])
            .collect();
        expected.push((1, long));
        assert_eq!(got, expected);
        assert_eq!(rx.slot_stats().evicted, 0);
    }

    #[test]
    fn a_split_message_keeps_its_total_length_in_the_start() {
        let message: Vec<u8> = (1..=20).collect();
        let frames = send(&[(2, &message)]);
        let kinds: Vec<_> = frames.iter().map(|(b, f)| (b.kind, f.len())).collect();
        // Start: 2 length bytes and 6 of the message; Continue: 8; End: 6 and the CRC-16
        assert_eq!(
            kinds,
            [
                (MessageKind::Start, 8),
                (MessageKind::Continue, 8),
                (MessageKind::End, 8)
            ]
        );
        assert_eq!(frames[0].1[..2], [0, 20]);
        assert!(frames.iter().all(|(b, _)| b.channel == 2));
        assert_eq!(receive(&frames), [(2, message)]);
    }

    #[test]
    fn a_lost_continue_shows_at_the_end() {
        let message: Vec<u8> = (1..=30).collect();
        let mut frames = send(&[(0, &message), (1, &[7])]);
        // Start 6, Continue 8, 8 and 7 (an End of 8 would not fit with its CRC), End 1, then the Full
        assert_eq!(frames.len(), 6);
        frames.remove(2);
        // the End is 2 bytes short of what is left, the message is dropped and the next one comes through
        assert_eq!(receive(&frames), [(1, [7].to_vec())]);
    }

    #[test]
    fn a_lost_end_drops_the_message_at_the_next_start() {
        let message: Vec<u8> = (1..=10).collect();
        let mut frames = send(&[(0, &message), (0, &message)]);
        assert_eq!(frames.len(), 4);
        frames.remove(1);
        assert_eq!(receive(&frames), [(0, message)]);
    }

    #[test]
    fn pieces_walk_a_frame_with_its_identifier_bits() {
        let message: Vec<u8> = (1..=10).collect();
        let frames = send(&[(4, &message)]);
        let (b, frame) = &frames[0];
        let got: Vec<_> = pieces_out_of_band::<CanHead, C, NopTail, NopPrefix>(frame, *b)
            .map(|p| p.expect("a good piece"))
            .collect();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, MessageKind::Start);
        assert_eq!(got[0].user_kind, 4);
        assert_eq!(got[0].len, 10);
        assert_eq!(got[0].head, 0..3);
        assert_eq!(got[0].payload, 3..8);
    }

    #[test]
    fn head_bits_round_trip_through_four_bits() {
        for b in 0..16 {
            assert_eq!(CanHeadBits::from_bits(b).to_bits(), b);
        }
    }
}

#[cfg(test)]
mod fd_tests {
    extern crate std;
    use std::format;
    use std::vec;
    use std::vec::Vec;

    use super::{CanFdHead, FD_FRAME_LEN};
    use crate::crc::{Crc16Usb, CrcChecksum};
    use crate::pieces::pieces;
    use crate::traits::{MessageKind, NopTail};
    use crate::{FramedRx, Tx};

    type C = CrcChecksum<Crc16Usb>;

    /// The frames of `messages` in `frame_len`-byte frames.
    fn send(frame_len: usize, messages: &[(u8, &[u8])]) -> Vec<Vec<u8>> {
        let mut buf = vec![0u8; frame_len];
        let mut tx = Tx::<CanFdHead, C, NopTail>::new(&mut buf);
        let mut frames = Vec::new();
        for &(kind, message) in messages {
            while !tx.write(kind, message).expect("fits a frame") {
                let len = tx.flush();
                frames.push(tx.buf()[..len].to_vec());
            }
        }
        let len = tx.flush();
        if len > 0 {
            frames.push(tx.buf()[..len].to_vec());
        }
        frames
    }

    fn receive(frames: &[Vec<u8>]) -> Vec<(u8, Vec<u8>)> {
        let mut buf = [0u8; 512];
        let mut rx = FramedRx::<CanFdHead, C, NopTail>::new(&mut buf);
        let mut messages = Vec::new();
        for frame in frames {
            rx.stage(frame).expect("room for a frame");
            loop {
                rx.reassemble();
                let Some((kind, message)) = rx.message() else {
                    break;
                };
                messages.push((kind, message.to_vec()));
            }
        }
        messages
    }

    #[test]
    fn several_messages_share_a_frame_padded_to_its_dlc() {
        // 1 + 3, 1 + 4 and 1 + 5 bytes: 15, padded to 16 with one zero byte
        let frames = send(
            FD_FRAME_LEN,
            &[(0, &[1, 2, 3]), (1, &[4, 5, 6, 7]), (2, &[8, 0, 0, 0, 0])],
        );
        assert_eq!(
            frames,
            [vec![
                0x03, 1, 2, 3, 0x14, 4, 5, 6, 7, 0x25, 8, 0, 0, 0, 0, 0
            ]]
        );
        // the padding is not an empty message, and the trailing zeros of the last one stay its own
        assert_eq!(
            receive(&frames),
            [
                (0, vec![1, 2, 3]),
                (1, vec![4, 5, 6, 7]),
                (2, vec![8, 0, 0, 0, 0])
            ]
        );
    }

    #[test]
    fn an_empty_message_of_user_kind_0_takes_two_bytes() {
        let frames = send(FD_FRAME_LEN, &[(0, &[]), (1, &[]), (0, &[9])]);
        // `0x08 0x00`, then `0x10` and `0x01 9`: 5 bytes, no padding
        assert_eq!(frames, [vec![0x08, 0x00, 0x10, 0x01, 9]]);
        assert_eq!(receive(&frames), [(0, vec![]), (1, vec![]), (0, vec![9])]);
    }

    #[test]
    fn a_split_message_fills_its_frames() {
        let message: Vec<u8> = (1..=150).collect();
        let frames = send(FD_FRAME_LEN, &[(0, &message), (1, &[7])]);
        let lens: Vec<_> = frames.iter().map(Vec::len).collect();
        // Start: 2-byte head and 62 bytes; Continue: 2 and 62; End: 2, the last 26, CRC-16, then the Full 1 + 1:
        // 32 bytes, a DLC length
        assert_eq!(lens, [64, 64, 32]);
        assert_eq!(receive(&frames), [(0, message), (1, vec![7])]);
    }

    /// A Continue leaves a byte for the End, so it can end before its frame does.
    #[test]
    fn a_split_message_of_every_length_at_every_place_in_a_frame() {
        for before in 0..FD_FRAME_LEN {
            for len in 1..=3 * FD_FRAME_LEN {
                let (first, message) = (vec![0xaa; before], vec![0x55; len]);
                let messages = [(1, &first[..]), (0, &message[..]), (2, &[7][..])];
                let frames = send(FD_FRAME_LEN, &messages);
                let place = format!("{len} bytes behind {before}");
                let expected = messages.map(|(kind, message)| (kind, message.to_vec()));
                assert_eq!(receive(&frames), expected, "{place}");

                let pieces = frames.iter().flat_map(|frame| {
                    pieces::<CanFdHead, C, NopTail>(frame).map(|p| {
                        let p = p.expect("a good piece");
                        frame[p.payload].to_vec()
                    })
                });
                let bytes: Vec<u8> = pieces.flatten().collect();
                assert_eq!(bytes, [&first[..], &message, &[7]].concat(), "{place}");
            }
        }
    }

    #[test]
    fn pieces_end_at_the_padding() {
        let frames = send(FD_FRAME_LEN, &[(0, &[1; 9]), (2, &[])]);
        // 2 + 9 and 1: 12 bytes, no padding; with one more byte it pads to 16
        assert_eq!(frames[0].len(), 12);
        let frames = send(FD_FRAME_LEN, &[(0, &[1; 10]), (2, &[])]);
        assert_eq!(frames[0].len(), 16);
        let got: Vec<_> = pieces::<CanFdHead, C, NopTail>(&frames[0])
            .map(|p| p.expect("a good piece").kind)
            .collect();
        assert_eq!(got, [MessageKind::Full, MessageKind::Full]);
    }

    #[test]
    fn a_smaller_frame_length_of_the_dlc_table_works() {
        let message: Vec<u8> = (1..=40).collect();
        let frames = send(20, &[(0, &message)]);
        let lens: Vec<_> = frames.iter().map(Vec::len).collect();
        // Start and Continue: 2-byte head and 18 bytes each; End: 1, the last 4 and the CRC-16, every length up to 8
        // has a DLC
        assert_eq!(lens, [20, 20, 7]);
        assert_eq!(receive(&frames), [(0, message)]);
    }

    #[test]
    #[should_panic(expected = "one of the medium's frame lengths")]
    fn a_frame_buffer_between_dlc_lengths_is_refused() {
        let mut buf = [0u8; 60];
        let _tx = Tx::<CanFdHead, C, NopTail>::new(&mut buf);
    }
}
