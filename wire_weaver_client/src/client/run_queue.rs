//! What waits for user code in one run of a positioned stream (CLT-126, CLT-133).
//!
//! A reliable stream's window counts bytes of data, so a window of 4 MiB may hold four million events of one byte. An
//! [Entry] each would take over a hundred bytes of memory. Small events are packed into chunks instead, two bytes and
//! the data for most, and become entries when they are taken out.

use std::collections::VecDeque;

use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, SerializeShrinkWrap};
use ww_stream::{Run, StreamCursor, StreamHead};

use wire_weaver::stream::Session;

/// Something queued for user code.
#[derive(Debug, PartialEq)]
pub(super) enum Entry {
    Item {
        head: StreamHead,
        /// Units at the start of the item the host had already (see `Verdict::Accept`)
        skip: u64,
        run: Run,
        bytes: Vec<u8>,
    },
    Gap(ww_stream::rx::Gap),
    Resumed {
        cursor: StreamCursor,
        session: Session,
    },
    BackfillDone,
    Disconnected,
    Closed,
}

impl Entry {
    pub(super) fn bytes(&self) -> usize {
        match self {
            Entry::Item { bytes, .. } => bytes.len(),
            _ => 0,
        }
    }

    pub(super) fn run(&self) -> Option<Run> {
        match self {
            Entry::Item { run, .. } => Some(*run),
            Entry::Gap(gap) => Some(gap.run),
            Entry::BackfillDone => Some(Run::Backfill),
            _ => None,
        }
    }
}

/// Bytes a chunk of packed events grows to.
const CHUNK_LEN: usize = 16 * 1024;
/// Room for a [StreamHead] with every field set.
const HEAD_LEN_MAX: usize = 96;

/// Flags of a packed event, its first byte. Without any: the next sequence number, one unit right after the previous
/// event, nothing else in the head.
mod flag {
    /// A varint follows: how many sequence numbers went to the other run before it.
    pub const SEQ: u8 = 1;
    /// A length byte and the head follow, its `pos` counted from the end of the previous event.
    pub const HEAD: u8 = 2;
    /// The head's `pos` is the stream's.
    pub const ABSOLUTE: u8 = 4;
    /// A varint follows: units the host had already.
    pub const SKIP: u8 = 8;
}

/// What the next event is expected to have: the sequence number and the position after the one before it.
#[derive(Debug, Clone, Copy, Default)]
struct Next {
    seq: u64,
    pos: u64,
}

impl Next {
    fn after(&mut self, seq: u64, entry: Option<&StreamHead>) {
        self.seq = seq + 1;
        if let Some(head) = entry {
            self.pos = head.end();
        }
    }
}

#[derive(Debug)]
enum Slot {
    One(u64, Entry),
    /// Packed events, and where the first one not taken yet starts
    Pack(Vec<u8>, usize),
}

/// The queue of one run, in arrival order.
#[derive(Debug)]
pub(super) struct RunQueue {
    run: Run,
    slots: VecDeque<Slot>,
    len: usize,
    memory: usize,
    /// Of the event written next, and of the one read next
    written: Next,
    read: Next,
    /// The last chunk read, for the next one written
    spare: Vec<u8>,
}

impl RunQueue {
    pub(super) fn new(run: Run) -> Self {
        RunQueue {
            run,
            slots: VecDeque::new(),
            len: 0,
            memory: 0,
            written: Next::default(),
            read: Next::default(),
            spare: Vec::new(),
        }
    }

    /// Events in the queue.
    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes of memory the events take, but for what is left of the chunk read now.
    pub(super) fn memory(&self) -> usize {
        self.memory
    }

    /// Queue `entry`; `seq` is higher than that of every entry before it.
    pub(super) fn push(&mut self, seq: u64, entry: Entry) {
        let head = match &entry {
            Entry::Item { head, .. } => Some(head),
            _ => None,
        };
        self.written.after(seq, head);
        self.len += 1;
        self.memory += size_of::<Slot>() + entry.bytes();
        self.slots.push_back(Slot::One(seq, entry));
    }

    /// Queue an item of this run, packed when it is small.
    pub(super) fn push_item(&mut self, seq: u64, head: StreamHead, skip: u64, data: &[u8]) {
        let mut head_buf = [0; HEAD_LEN_MAX];
        let (Ok(len), Some((flags, head_bytes))) = (
            u8::try_from(data.len()),
            self.pack_head(seq, &head, skip, &mut head_buf),
        ) else {
            let item = Entry::Item {
                head,
                skip,
                run: self.run,
                bytes: data.to_vec(),
            };
            return self.push(seq, item);
        };
        let has_room = matches!(self.slots.back(), Some(Slot::Pack(c, _)) if c.len() < CHUNK_LEN);
        if !has_room {
            let chunk = std::mem::take(&mut self.spare);
            self.slots.push_back(Slot::Pack(chunk, 0));
        }
        let Some(Slot::Pack(chunk, _)) = self.slots.back_mut() else {
            unreachable!("a chunk is last");
        };
        let start = chunk.len();
        chunk.push(flags);
        if flags & flag::SEQ != 0 {
            push_varint(chunk, seq - self.written.seq);
        }
        if flags & flag::HEAD != 0 {
            chunk.push(head_bytes.len() as u8);
            chunk.extend_from_slice(head_bytes);
        }
        if flags & flag::SKIP != 0 {
            push_varint(chunk, skip);
        }
        chunk.push(len);
        chunk.extend_from_slice(data);
        self.memory += chunk.len() - start;
        self.len += 1;
        self.written.after(seq, Some(&head));
    }

    /// The flags of an event and the bytes of its head, if it needs any. None: the head can't be packed.
    fn pack_head<'b>(
        &self,
        seq: u64,
        head: &StreamHead,
        skip: u64,
        buf: &'b mut [u8; HEAD_LEN_MAX],
    ) -> Option<(u8, &'b [u8])> {
        let mut flags = 0;
        if seq != self.written.seq {
            flags |= flag::SEQ;
        }
        if skip != 0 {
            flags |= flag::SKIP;
        }
        if *head == StreamHead::at(self.written.pos) {
            return Some((flags, &[]));
        }
        flags |= flag::HEAD;
        let mut stored = *head;
        match head.pos.checked_sub(self.written.pos) {
            Some(from_end) => stored.pos = from_end,
            None => flags |= flag::ABSOLUTE,
        }
        let bytes = stored.to_ww_bytes(buf).ok()?;
        Some((flags, bytes))
    }

    /// Sequence number of the first entry.
    pub(super) fn front_seq(&self) -> Option<u64> {
        match self.slots.front()? {
            Slot::One(seq, _) => Some(*seq),
            Slot::Pack(chunk, at) => {
                let mut rest = &chunk[*at..];
                Some(take_seq(&mut rest, self.read.seq).1)
            }
        }
    }

    pub(super) fn pop(&mut self) -> Option<Entry> {
        let Slot::Pack(chunk, at) = self.slots.front_mut()? else {
            let Some(Slot::One(seq, entry)) = self.slots.pop_front() else {
                unreachable!("an entry is first");
            };
            let head = match &entry {
                Entry::Item { head, .. } => Some(head),
                _ => None,
            };
            self.read.after(seq, head);
            self.len -= 1;
            self.memory -= size_of::<Slot>() + entry.bytes();
            return Some(entry);
        };
        let mut rest = &chunk[*at..];
        let before = rest.len();
        let (flags, seq) = take_seq(&mut rest, self.read.seq);
        let mut head = StreamHead::at(self.read.pos);
        if flags & flag::HEAD != 0 {
            let len = take_byte(&mut rest);
            head = StreamHead::from_ww_bytes(take(&mut rest, len.into())).expect("written by push");
            if flags & flag::ABSOLUTE == 0 {
                head.pos += self.read.pos;
            }
        }
        let skip = match flags & flag::SKIP {
            0 => 0,
            _ => take_varint(&mut rest),
        };
        let len = take_byte(&mut rest);
        let bytes = take(&mut rest, len.into()).to_vec();
        let taken = before - rest.len();
        let is_read = rest.is_empty();
        *at += taken;
        if is_read && let Some(Slot::Pack(mut chunk, _)) = self.slots.pop_front() {
            chunk.clear();
            self.spare = chunk;
        }
        self.read.after(seq, Some(&head));
        self.len -= 1;
        self.memory -= taken;
        Some(Entry::Item {
            head,
            skip,
            run: self.run,
            bytes,
        })
    }
}

fn push_varint(to: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        to.push(value as u8 | 0x80);
        value >>= 7;
    }
    to.push(value as u8);
}

fn take<'b>(from: &mut &'b [u8], len: usize) -> &'b [u8] {
    let (taken, rest) = from.split_at(len);
    *from = rest;
    taken
}

fn take_byte(from: &mut &[u8]) -> u8 {
    take(from, 1)[0]
}

fn take_varint(from: &mut &[u8]) -> u64 {
    let (mut value, mut shift) = (0, 0);
    loop {
        let byte = take_byte(from);
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

/// The flags and the sequence number a packed event starts with, when `next` is expected.
fn take_seq(from: &mut &[u8], next: u64) -> (u8, u64) {
    let flags = take_byte(from);
    match flags & flag::SEQ {
        0 => (flags, next),
        _ => (flags, next + take_varint(from)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use ww_stream::HeadExt;
    use ww_stream::rx::{Cause, Gap};

    /// Millions of events of one byte in a row cost three bytes each, and leave nothing behind.
    #[test]
    fn events_of_one_byte_take_three() {
        let mut queue = RunQueue::new(Run::Live);
        let events = 100_000;
        for i in 0..events {
            queue.push_item(i, StreamHead::at(i), 0, &[i as u8]);
        }
        assert_eq!(
            (queue.len() as u64, queue.memory() as u64),
            (events, 3 * events)
        );
        let chunks = queue.slots.len();
        assert!(
            chunks <= 3 * events as usize / CHUNK_LEN + 1,
            "{chunks} chunks"
        );
        for i in 0..events {
            assert_eq!(queue.front_seq(), Some(i));
            let Some(Entry::Item { head, bytes, .. }) = queue.pop() else {
                panic!("an item");
            };
            assert_eq!((head, &bytes[..]), (StreamHead::at(i), &[i as u8][..]));
        }
        assert_eq!(
            (queue.pop(), queue.memory(), queue.slots.len()),
            (None, 0, 0)
        );
    }

    fn head() -> impl Strategy<Value = StreamHead> {
        let pos = prop_oneof![0..200u64, 0..=StreamHead::MAX_POS];
        let units = prop_oneof![Just(1u64), 0..=u32::MAX as u64];
        let lost = proptest::option::weighted(0.2, 0..=u64::MAX);
        let micros = proptest::option::weighted(0.3, 0..=u64::MAX);
        let ext = proptest::option::weighted(0.1, any::<bool>());
        (pos, units, lost, micros, ext).prop_map(|(pos, units, lost, micros, ext)| StreamHead {
            pos,
            units,
            lost,
            t: micros.map(|us| ww_si::Micros::<u64>::new(us).into()),
            ext: ext.map(|codec_restart| HeadExt {
                clock_epoch: None,
                codec_restart,
            }),
        })
    }

    /// One thing done to the queue.
    #[derive(Debug, Clone)]
    enum Step {
        /// An event right after the previous one, with this much data
        Next(usize),
        Item(StreamHead, u64, usize),
        Gap(u64),
        Pop,
    }

    fn step() -> impl Strategy<Value = Step> {
        let len = || prop_oneof![0..4usize, 250..260usize];
        prop_oneof![
            4 => len().prop_map(Step::Next),
            2 => (head(), prop_oneof![Just(0), any::<u64>()], len())
                .prop_map(|(head, skip, len)| Step::Item(head, skip, len)),
            1 => any::<u32>().prop_map(|at| Step::Gap(at.into())),
            4 => Just(Step::Pop),
        ]
    }

    proptest! {
        /// Whatever comes, the queue gives back what went in, in that order, and counts it.
        #[test]
        fn gives_back_what_went_in(steps in proptest::collection::vec((step(), 1..400u64), 0..200)) {
            let mut queue = RunQueue::new(Run::Backfill);
            let mut model = VecDeque::new();
            let (mut seq, mut pos) = (0, 0);
            let run = Run::Backfill;
            for (step, seqs) in steps {
                // most sequence numbers are the next one, some went to the other run
                seq += if seqs < 300 { 1 } else { seqs };
                let (head, skip, len) = match step {
                    Step::Next(len) => (StreamHead::at(pos), 0, len),
                    Step::Item(head, skip, len) => (head, skip, len),
                    Step::Gap(at) => {
                        let gap = Gap { run, at, units: 1, cause: Cause::Device };
                        queue.push(seq, Entry::Gap(gap));
                        model.push_back((seq, Entry::Gap(gap)));
                        continue;
                    }
                    Step::Pop => {
                        prop_assert_eq!(queue.front_seq(), model.front().map(|(seq, _)| *seq));
                        prop_assert_eq!(queue.pop(), model.pop_front().map(|(_, entry)| entry));
                        continue;
                    }
                };
                pos = head.end();
                let bytes = vec![seq as u8; len];
                queue.push_item(seq, head, skip, &bytes);
                model.push_back((seq, Entry::Item { head, skip, run, bytes }));
                prop_assert_eq!(queue.len(), model.len());
            }
            while let Some((seq, entry)) = model.pop_front() {
                prop_assert_eq!(queue.front_seq(), Some(seq));
                prop_assert_eq!(queue.pop(), Some(entry));
            }
            prop_assert!(queue.is_empty());
            prop_assert_eq!(queue.memory(), 0);
        }
    }
}
