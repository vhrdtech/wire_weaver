//! Messages out of the frames of one interface: every sender's, not only those to one node.

use std::collections::BTreeMap;

use ww_framer::pieces::{Piece, pieces_out_of_band, verify_split};
use ww_framer::traits::MessageKind;
use ww_link::can::{
    CanFdFraming, CanForm, CanFraming, CanId, PRIORITY_LEVELS, RxCounts, Sequence,
};

use crate::event::Broken;

/// The longest message put together, in bytes: the most that classic CAN carries. A longer one on CAN FD is broken.
const MESSAGE_MAX: usize = u16::MAX as usize;

/// Source addresses: all that 7 bits hold.
const SOURCES: usize = 128;

/// What a frame brought.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A whole message.
    Message { kind: u8, bytes: Vec<u8> },
    /// Frames of this sender are missing before this one.
    Lost,
    /// The frame repeats the one before it and is dropped.
    Repeated,
    /// A message to `to` that can't be read.
    Broken { to: u8, why: Broken },
}

/// A sender's stream of messages: its source address and priority level.
type Sender = (u8, u8);

/// A message whose first frames came.
struct Partial {
    to: u8,
    kind: u8,
    len: usize,
    bytes: Vec<u8>,
}

enum Slot {
    Open(Partial),
    /// The rest of a message already reported as broken.
    Skipping,
}

/// Puts together the messages of all senders of one interface. It holds at most one message per sender and priority.
#[derive(Default)]
pub(crate) struct Assembler {
    counts: RxCounts<SOURCES, PRIORITY_LEVELS>,
    slots: BTreeMap<Sender, Slot>,
}

impl Assembler {
    /// Takes the next frame of the interface.
    pub(crate) fn push(&mut self, id: CanId, data: &[u8]) -> Vec<Outcome> {
        let mut out = Vec::new();
        let sender = (id.source, id.priority.level());
        match self.counts.check(id.source, id.priority, id.count) {
            Some(Sequence::Duplicate) => return vec![Outcome::Repeated],
            Some(Sequence::Gap) => {
                out.push(Outcome::Lost);
                self.give_up(sender, Broken::LostFrames, &mut out);
            }
            Some(Sequence::Next | Sequence::Switched) | None => {}
        }
        if id.packed {
            self.walk::<CanFdFraming>(sender, id, data, &mut out);
        } else {
            self.walk::<CanFraming>(sender, id, data, &mut out);
        }
        out
    }

    /// The messages that the end of the capture cut, with their senders.
    pub(crate) fn finish(&mut self) -> Vec<(Sender, u8)> {
        std::mem::take(&mut self.slots)
            .into_iter()
            .filter_map(|(sender, slot)| match slot {
                Slot::Open(partial) => Some((sender, partial.to)),
                Slot::Skipping => None,
            })
            .collect()
    }

    /// Drops the open message of `sender`, if there is one, and skips the frames that still come of it.
    fn give_up(&mut self, sender: Sender, why: Broken, out: &mut Vec<Outcome>) {
        if let Some(slot) = self.slots.get_mut(&sender)
            && let Slot::Open(Partial { to, .. }) = *slot
        {
            out.push(Outcome::Broken { to, why });
            *slot = Slot::Skipping;
        }
    }

    fn walk<F: CanForm>(&mut self, sender: Sender, id: CanId, data: &[u8], out: &mut Vec<Outcome>) {
        let to = id.destination;
        if data.is_empty() {
            // no piece to walk: an empty message when the whole head is in the identifier
            if !F::PACKED && id.head.kind == MessageKind::Full && id.head.channel < 3 {
                self.give_up(sender, Broken::Replaced, out);
                self.slots.remove(&sender);
                let kind = id.head.channel;
                let bytes = Vec::new();
                out.push(Outcome::Message { kind, bytes });
            } else {
                self.malformed(sender, to, out);
            }
            return;
        }
        let head = F::out_of_band(id.head);
        for piece in pieces_out_of_band::<F::Head, F::Checksum, F::Tail, F::Prefix>(data, head) {
            match piece {
                Ok(piece) => self.piece::<F>(sender, to, data, &piece, out),
                Err(_) => self.malformed(sender, to, out),
            }
        }
    }

    fn malformed(&mut self, sender: Sender, to: u8, out: &mut Vec<Outcome>) {
        let why = Broken::BadFrame;
        out.push(Outcome::Broken { to, why });
        self.slots.insert(sender, Slot::Skipping);
    }

    fn piece<F: CanForm>(
        &mut self,
        sender: Sender,
        to: u8,
        frame: &[u8],
        piece: &Piece<u8>,
        out: &mut Vec<Outcome>,
    ) {
        let payload = &frame[piece.payload.clone()];
        match piece.kind {
            MessageKind::Full => {
                self.give_up(sender, Broken::Replaced, out);
                self.slots.remove(&sender);
                out.push(if piece.checksum_ok == Some(true) && piece.tail_ok {
                    Outcome::Message {
                        kind: piece.user_kind,
                        bytes: payload.to_vec(),
                    }
                } else {
                    let why = Broken::Checksum;
                    Outcome::Broken { to, why }
                });
            }
            MessageKind::Start => {
                self.give_up(sender, Broken::Replaced, out);
                let slot = if piece.len > MESSAGE_MAX {
                    let why = Broken::Length;
                    out.push(Outcome::Broken { to, why });
                    Slot::Skipping
                } else {
                    // no space ahead for `len`: nothing says that so many bytes come
                    Slot::Open(Partial {
                        to,
                        kind: piece.user_kind,
                        len: piece.len,
                        bytes: payload.to_vec(),
                    })
                };
                self.slots.insert(sender, slot);
            }
            MessageKind::Continue | MessageKind::End => {
                self.go_on::<F>(sender, to, frame, piece, out);
            }
        }
    }

    /// A Continue or an End.
    fn go_on<F: CanForm>(
        &mut self,
        sender: Sender,
        to: u8,
        frame: &[u8],
        piece: &Piece<u8>,
        out: &mut Vec<Outcome>,
    ) {
        let last = piece.kind == MessageKind::End;
        let slot = self.slots.remove(&sender);
        if !last {
            // unless the message goes on well, below
            self.slots.insert(sender, Slot::Skipping);
        }
        let mut partial = match slot {
            Some(Slot::Open(partial)) => partial,
            Some(Slot::Skipping) => return,
            None => {
                let why = Broken::NoStart;
                out.push(Outcome::Broken { to, why });
                return;
            }
        };
        let to = partial.to;
        let mut broken = |why| out.push(Outcome::Broken { to, why });
        let payload = &frame[piece.payload.clone()];
        let left = partial.len.saturating_sub(partial.bytes.len());
        let fits = if last {
            payload.len() == left
        } else {
            payload.len() < left
        };
        // in band, the head says too how much is left
        let head_agrees = !F::PACKED || piece.len == left;
        if !fits || !head_agrees || piece.user_kind != partial.kind {
            broken(Broken::Length);
            return;
        }
        partial.bytes.extend_from_slice(payload);
        if !last {
            self.slots.insert(sender, Slot::Open(partial));
            return;
        }
        let end_head = &frame[piece.head.clone()];
        let trailer = &frame[piece.trailer.clone()];
        if !piece.tail_ok || !verify_split::<F::Checksum>(&[], end_head, &partial.bytes, trailer) {
            broken(Broken::Checksum);
            return;
        }
        out.push(Outcome::Message {
            kind: partial.kind,
            bytes: partial.bytes,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Frames, HOST, Sent};

    const NODE: u8 = 1;

    fn push(assembler: &mut Assembler, frame: &Sent) -> Vec<Outcome> {
        assembler.push(frame.id, &frame.data)
    }

    fn push_all(assembler: &mut Assembler, frames: &[Sent]) -> Vec<Outcome> {
        frames.iter().flat_map(|f| push(assembler, f)).collect()
    }

    fn message(kind: u8, bytes: &[u8]) -> Outcome {
        let bytes = bytes.to_vec();
        Outcome::Message { kind, bytes }
    }

    fn broken(why: Broken) -> Outcome {
        Outcome::Broken { to: NODE, why }
    }

    /// `len` bytes that differ from their neighbors.
    fn bytes(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 + 1) as u8).collect()
    }

    #[test]
    fn messages_of_every_length() {
        for fd in [false, true] {
            let mut frames = Frames::new(HOST, fd);
            let mut assembler = Assembler::default();
            for len in (0..80).chain([1000]) {
                for kind in [0, 1, 11] {
                    let sent = bytes(len);
                    let got = push_all(&mut assembler, &frames.message(NODE, kind, &sent));
                    assert_eq!(got, [message(kind, &sent)], "fd {fd}, {len} bytes");
                }
            }
            assert!(assembler.finish().is_empty());
        }
    }

    #[test]
    fn senders_do_not_mix() {
        let mut assembler = Assembler::default();
        let a = Frames::new(1, false).message(NODE, 1, &bytes(20));
        let b = Frames::new(2, false).message(NODE, 1, &[7; 20]);
        assert_eq!(a.len(), b.len());
        let mut got = Vec::new();
        for (a, b) in a.iter().zip(&b) {
            got.extend(push(&mut assembler, a));
            got.extend(push(&mut assembler, b));
        }
        assert_eq!(got, [message(1, &bytes(20)), message(1, &[7; 20])]);
    }

    #[test]
    fn a_lost_frame_breaks_one_message() {
        for fd in [false, true] {
            let len = if fd { 200 } else { 30 };
            for lost in 0..4 {
                let mut frames = Frames::new(HOST, fd);
                let mut assembler = Assembler::default();
                let first = frames.message(NODE, 1, &[9]);
                assert_eq!(push_all(&mut assembler, &first), [message(1, &[9])]);
                let mut split = frames.message(NODE, 1, &bytes(len));
                assert!(split.len() >= 4, "{} frames", split.len());
                split.remove(lost);
                let mut got = push_all(&mut assembler, &split);
                got.extend(push_all(&mut assembler, &frames.message(NODE, 1, &[8])));
                let why = if lost == 0 {
                    Broken::NoStart
                } else {
                    Broken::LostFrames
                };
                let expected = [Outcome::Lost, broken(why), message(1, &[8])];
                // the gap shows after the last frame when that one is lost
                assert_eq!(got, expected, "fd {fd}, frame {lost}");
            }
        }
    }

    #[test]
    fn a_repeated_frame_is_dropped() {
        let mut assembler = Assembler::default();
        let sent = Frames::new(HOST, false).message(NODE, 1, &bytes(20));
        let mut got = Vec::new();
        for frame in &sent {
            got.extend(push(&mut assembler, frame));
            got.extend(push(&mut assembler, frame));
        }
        let messages: Vec<_> = got.iter().filter(|o| **o != Outcome::Repeated).collect();
        assert_eq!(messages, [&message(1, &bytes(20))]);
        assert_eq!(got.len(), sent.len() + 1);
    }

    #[test]
    fn a_changed_byte_fails_the_checksum() {
        for fd in [false, true] {
            let mut sent = Frames::new(HOST, fd).message(NODE, 1, &bytes(100));
            sent[1].data[5] ^= 1;
            let got = push_all(&mut Assembler::default(), &sent);
            assert_eq!(got, [broken(Broken::Checksum)]);
        }
    }

    #[test]
    fn a_new_message_replaces_an_open_one() {
        let mut frames = Frames::new(HOST, false);
        let mut assembler = Assembler::default();
        let sent = frames.message(NODE, 1, &bytes(20));
        assert!(push(&mut assembler, &sent[0]).is_empty());
        // the next count, so that nothing looks lost
        let mut next = Frames::new(HOST, false);
        next.message(NODE, 1, &[0]);
        let got = push_all(&mut assembler, &next.message(NODE, 1, &[1]));
        assert_eq!(got, [broken(Broken::Replaced), message(1, &[1])]);
    }

    #[test]
    fn the_end_cuts_an_open_message() {
        let mut assembler = Assembler::default();
        let sent = Frames::new(HOST, false).message(NODE, 1, &bytes(20));
        push(&mut assembler, &sent[0]);
        let level = sent[0].id.priority.level();
        assert_eq!(assembler.finish(), [((HOST, level), NODE)]);
        assert!(assembler.finish().is_empty());
    }

    #[test]
    fn any_frame_is_taken() {
        // a simple generator is enough: the frames only have to vary
        let mut state = 0x1234_5678_u32;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };
        let mut assembler = Assembler::default();
        for i in 0..50_000 {
            // mostly one sender without gaps, so that its messages go on
            let sender = if i % 8 == 0 { 0x1C00_00FF } else { 0 };
            let raw = (next() & (0x037F_E000 | sender)) | 1 << 23 | (i & 0x3F);
            let id = CanId::from_raw(raw).expect("bit 23 is set");
            let longest = if id.packed { 65 } else { 9 };
            let len = next() as usize % longest;
            let data: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            for outcome in assembler.push(id, &data) {
                if let Outcome::Message { bytes, .. } = outcome {
                    assert!(bytes.len() <= MESSAGE_MAX);
                }
            }
        }
    }
}
