//! Owned variants of [Tx] and [FramedRx] backed by [Vec], for `std` hosts.
//!
//! Both are thin wrappers: on each call the borrowed framer is re-created from the owned buffer
//! and the saved state ([Tx::from_parts] / [FramedRx::from_parts]), the call is delegated and the
//! state is saved back. No framing logic lives here.

use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

use crate::framed_rx::{Carry, FramedRx, FramedRxState};
use crate::prefix::{FrameCtx, FramePrefix, FrameReport, NopPrefix, PrefixStats};
use crate::traits::{Checksum, FrameReader, FrameWriter, Head, Tail};
use crate::tx::{Tx, TxState};

/// The length a buffer starts with, unless its limit is lower.
const START_LEN: usize = 4 * 1024;

/// Uses of a buffer looked at before it shrinks.
const WINDOW_USES: u8 = 16;

/// The longest use of a buffer in the last few uses: a run of long messages keeps its buffer, a rare one gives the
/// memory back.
#[derive(Default)]
struct HighWater {
    longest: usize,
    uses: u8,
}

impl HighWater {
    /// A use ended. Every 16 uses, returns the length to shrink to when a buffer of `now` bytes is at least twice as
    /// long as they needed.
    fn used(&mut self, now: usize) -> Option<usize> {
        self.uses += 1;
        if self.uses < WINDOW_USES {
            return None;
        }
        let keep = self.longest.next_power_of_two().max(START_LEN);
        *self = HighWater::default();
        (keep <= now / 2).then_some(keep)
    }
}

/// The length to grow to for `need` bytes: at least twice what there is, never over the limit.
fn grown(now: usize, need: usize, len_max: usize) -> usize {
    need.max(now * 2).max(START_LEN).min(len_max)
}

/// Owned [Tx], see its docs for the intended use. The buffer starts small and follows the messages written, up to the
/// frame size.
pub struct TxOwned<H, C, T, P = NopPrefix> {
    buf: Vec<u8>,
    frame_size: usize,
    high: HighWater,
    /// The length to shrink to before the next frame; the last one is read until then.
    shrink_to: Option<usize>,
    state: TxState,
    _phantom: crate::ConfigMarker<(H, C, T, P)>,
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> TxOwned<H, C, T, P>
where
    H::UserKind: Copy,
{
    /// Create new framer for frames of at most `frame_size` bytes (maximum frame or DMA size).
    pub fn new(frame_size: usize) -> Self {
        let mut buf = vec![0u8; frame_size.min(START_LEN)];
        let state = Tx::<H, C, T, P>::new(&mut buf).into_parts();
        TxOwned {
            buf,
            frame_size,
            high: HighWater::default(),
            shrink_to: None,
            state,
            _phantom: core::marker::PhantomData,
        }
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut Tx<'_, H, C, T, P>) -> R) -> R {
        let mut tx = Tx::<H, C, T, P>::from_parts(&mut self.buf, self.state);
        let r = f(&mut tx);
        self.state = tx.into_parts();
        r
    }

    /// Room for `message` in the current frame, as much as the frame size allows: a message is split or refused for
    /// the frame size, never for the length of the buffer.
    fn make_room(&mut self, message: &[u8]) {
        let written = self.state.written();
        let trailer = C::LEN_BYTES_FULL.max(C::LEN_BYTES_SPLIT) + T::LEN_BYTES;
        let start = if written == 0 { P::LEN } else { written };
        let need = start + H::MAX_HEAD_SIZE + message.len() + trailer;
        self.high.longest = self.high.longest.max(need.min(self.frame_size));
        if written == 0
            && let Some(len) = self.shrink_to.take()
            && need <= len
        {
            self.resize(len);
        }
        if need > self.buf.len() && self.buf.len() < self.frame_size {
            self.resize(grown(self.buf.len(), need, self.frame_size));
        }
    }

    /// Go on in a buffer of `len` bytes, longer than what is written of the frame.
    fn resize(&mut self, len: usize) {
        let mut buf = vec![0u8; len];
        let written = &self.buf[..self.state.written()];
        self.state = Tx::<H, C, T, P>::from_parts_in(&mut buf, written, self.state).into_parts();
        self.buf = buf;
    }

    /// See [Tx::write].
    pub fn write(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        self.make_room(message);
        self.with(|tx| tx.write(user_kind, message))
    }

    /// See [Tx::write_full].
    pub fn write_full(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        self.make_room(message);
        self.with(|tx| tx.write_full(user_kind, message))
    }

    /// See [Tx::flush].
    pub fn flush(&mut self) -> usize {
        let len = self.with(|tx| tx.flush());
        if len > 0 {
            self.shrink_to = self.high.used(self.buf.len()).or(self.shrink_to);
        }
        len
    }

    /// [Tx::flush] and copy the frame out, returns None if the frame is empty.
    pub fn flush_to_vec(&mut self) -> Option<Vec<u8>> {
        let len = self.flush();
        (len > 0).then(|| self.buf[..len].to_vec())
    }

    /// See [Tx::reset].
    pub fn reset(&mut self) {
        self.with(|tx| tx.reset())
    }

    /// See [Tx::new_session].
    pub fn new_session(&mut self) {
        self.with(|tx| tx.new_session())
    }

    /// See [Tx::frame_ctx].
    pub fn frame_ctx(&mut self) -> FrameCtx {
        self.with(|tx| tx.frame_ctx())
    }

    /// See [Tx::continue_at].
    pub fn continue_at(&mut self, frame: FrameCtx) {
        self.with(|tx| tx.continue_at(frame))
    }

    /// See [Tx::is_empty].
    pub fn is_empty(&self) -> bool {
        self.state.is_empty()
    }

    /// See [Tx::buf].
    pub fn buf(&self) -> &[u8] {
        &self.buf
    }

    /// Maximum frame size this framer was created with.
    pub fn frame_size(&self) -> usize {
        self.frame_size
    }
}

/// Owned [FramedRx], see its docs for the intended use. The buffer starts empty and follows the bytes received, up to
/// the length given to [FramedRxOwned::new]: a length in a head alone allocates nothing.
pub struct FramedRxOwned<H: Head, C, T, P: FramePrefix = NopPrefix> {
    buf: Vec<u8>,
    high: HighWater,
    state: FramedRxState<H::UserKind, P::Rx>,
    _phantom: crate::ConfigMarker<(C, T, P)>,
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> FramedRxOwned<H, C, T, P>
where
    H::UserKind: Copy + PartialEq,
{
    /// Create new framer with an assembly buffer of at most `assembly_size` bytes.
    /// Must hold at least one maximum re-assembled message + one maximum frame.
    pub fn new(assembly_size: usize) -> Self {
        debug_assert!(assembly_size >= H::MIN_FRAME_SIZE);
        FramedRxOwned {
            buf: Vec::new(),
            high: HighWater::default(),
            state: FramedRx::<H, C, T, P>::state(assembly_size),
            _phantom: core::marker::PhantomData,
        }
    }

    /// Room to stage `len` more bytes, as much as the limit allows: what is over it is refused as with a full buffer.
    fn make_room(&mut self, len: usize) {
        if self.state.holds_nothing()
            && let Some(keep) = self.high.used(self.buf.len())
            && keep >= len
        {
            self.buf = vec![0u8; keep.min(self.state.len_max())];
        }
        let need = (self.state.staged_end() + len).min(self.state.len_max());
        self.high.longest = self.high.longest.max(need);
        if need > self.buf.len() {
            self.grow(grown(self.buf.len(), need, self.state.len_max()));
        }
    }

    /// Lengthen the buffer to `len` bytes.
    fn grow(&mut self, len: usize) {
        self.buf.reserve_exact(len.saturating_sub(self.buf.len()));
        self.buf.resize(len, 0);
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut FramedRx<'_, H, C, T, P>) -> R) -> R {
        let mut rx = FramedRx::<H, C, T, P>::from_parts(&mut self.buf, self.state);
        let r = f(&mut rx);
        self.state = rx.into_parts();
        r
    }

    /// See [FramedRx::reset].
    pub fn reset(&mut self) {
        self.with(|rx| rx.reset())
    }

    /// See [FramedRx::free].
    pub fn free(&self) -> usize {
        self.state.len_max() - self.state.staged_end()
    }

    /// See [FramedRx::resync].
    pub fn resync(&mut self) {
        self.with(|rx| rx.resync())
    }

    /// See [FramedRx::prefix_stats].
    pub fn prefix_stats(&self) -> PrefixStats {
        self.state.prefix_stats::<P>()
    }

    /// See [FramedRx::stage].
    pub fn stage(&mut self, frame: &[u8]) -> Result<FrameReport, ()> {
        self.make_room(frame.len());
        self.with(|rx| rx.stage(frame))
    }

    /// See [FramedRx::staging_buf]. All of it, so the buffer grows to its longest: [Self::stage] keeps it small.
    pub fn staging_buf(&mut self) -> &mut [u8] {
        if self.buf.len() < self.state.len_max() {
            self.grow(self.state.len_max());
        }
        let from = self.state.staged_end();
        &mut self.buf[from..]
    }

    /// See [FramedRx::commit_staged].
    pub fn commit_staged(&mut self, len: usize) -> Result<FrameReport, ()> {
        self.with(|rx| rx.commit_staged(len))
    }

    /// See [FramedRx::reassemble].
    pub fn reassemble(&mut self) {
        self.with(|rx| rx.reassemble())
    }

    /// See [FramedRx::message].
    pub fn message(&self) -> Option<(H::UserKind, &[u8])> {
        self.message_range()
            .map(|(user_kind, range)| (user_kind, &self.buf[range]))
    }

    /// See [FramedRx::message_range].
    pub fn message_range(&self) -> Option<(H::UserKind, Range<usize>)> {
        self.state.message_range()
    }

    /// See [FramedRx::carry].
    pub fn carry(&self) -> Carry<'_, H::UserKind> {
        self.state.carry::<P>(&self.buf)
    }

    /// See [FramedRx::continue_from].
    pub fn continue_from(&mut self, carry: &Carry<'_, H::UserKind>) -> Result<(), ()> {
        self.reset();
        self.make_room(carry.partial.map_or(0, |(_, _, bytes)| bytes.len()) + carry.staged.len());
        self.with(|rx| rx.continue_from(carry))
    }
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> FrameWriter for TxOwned<H, C, T, P>
where
    H::UserKind: Copy,
{
    type UserKind = H::UserKind;

    fn write(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        TxOwned::write(self, user_kind, message)
    }

    fn flush(&mut self) -> usize {
        TxOwned::flush(self)
    }

    fn buf(&self) -> &[u8] {
        TxOwned::buf(self)
    }

    fn reset(&mut self) {
        TxOwned::reset(self);
    }

    fn new_session(&mut self) {
        TxOwned::new_session(self);
    }
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> FrameReader for FramedRxOwned<H, C, T, P>
where
    H::UserKind: Copy + PartialEq,
{
    type UserKind = H::UserKind;

    fn reset(&mut self) {
        FramedRxOwned::reset(self);
    }

    fn free(&self) -> usize {
        FramedRxOwned::free(self)
    }

    fn staging_buf(&mut self) -> &mut [u8] {
        FramedRxOwned::staging_buf(self)
    }

    fn commit_staged(&mut self, len: usize) -> Result<FrameReport, ()> {
        FramedRxOwned::commit_staged(self, len)
    }

    fn reassemble(&mut self) {
        FramedRxOwned::reassemble(self);
    }

    fn message(&self) -> Option<(H::UserKind, &[u8])> {
        FramedRxOwned::message(self)
    }

    fn prefix_stats(&self) -> PrefixStats {
        FramedRxOwned::prefix_stats(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framed::U2Head;
    use crate::prefix::SeqPrefix;
    use crate::traits::{NopChecksum, NopTail};

    type OTx = TxOwned<U2Head, NopChecksum, NopTail, SeqPrefix>;
    type BTx<'a> = Tx<'a, U2Head, NopChecksum, NopTail, SeqPrefix>;
    type ORx = FramedRxOwned<U2Head, NopChecksum, NopTail>;
    type BRx<'a> = FramedRx<'a, U2Head, NopChecksum, NopTail>;
    type PlainTx = TxOwned<U2Head, NopChecksum, NopTail>;

    const LONG: usize = 100_000;
    /// The longest message of the heads this crate is built with that a test here sends.
    const MESSAGE_MAX: usize = if cfg!(feature = "large") { LONG } else { 8000 };

    /// Numbers that look random and are the same in every run (an LCG).
    struct Numbers(u64);

    impl Numbers {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % n
        }

        /// Mostly short, sometimes up to `max`.
        fn len(&mut self, max: usize) -> usize {
            match self.below(4) {
                0 => self.below(max + 1),
                _ => self.below(max.min(200)),
            }
        }
    }

    fn message(numbers: &mut Numbers, max: usize) -> Vec<u8> {
        let first = numbers.below(256);
        (0..numbers.len(max)).map(|i| (first + i) as u8).collect()
    }

    /// Frames, splits and refusals are those of a sender whose buffer has the whole frame size.
    #[test]
    fn a_growing_sender_frames_as_a_borrowed_one() {
        for frame_size in [64, 5000, 30_000] {
            let mut numbers = Numbers(frame_size as u64);
            let mut buf = vec![0u8; frame_size];
            let mut borrowed = BTx::new(&mut buf);
            let mut owned = OTx::new(frame_size);
            assert_eq!(owned.frame_size(), frame_size);
            for n in 0..2000 {
                let m = message(&mut numbers, MESSAGE_MAX.min(2 * frame_size));
                let full = numbers.below(2) == 0;
                loop {
                    let (b, o) = if full {
                        (borrowed.write_full(1, &m), owned.write_full(1, &m))
                    } else {
                        (borrowed.write(1, &m), owned.write(1, &m))
                    };
                    assert_eq!(b, o, "message {n} of {} bytes", m.len());
                    if b != Ok(false) {
                        break;
                    }
                    let len = borrowed.flush();
                    assert_eq!(owned.flush(), len);
                    assert_eq!(owned.buf()[..len], borrowed.buf()[..len]);
                }
                if numbers.below(3) == 0 {
                    let len = borrowed.flush();
                    assert_eq!(owned.flush(), len);
                    assert_eq!(owned.buf()[..len], borrowed.buf()[..len]);
                }
            }
        }
    }

    /// Messages, refusals and free room are those of a receiver whose buffer has its full length, with frames lost,
    /// messages over the limit and heads without their frames among them.
    fn receive_alike(slot_len: usize, frame_size: usize) {
        let mut numbers = Numbers(slot_len as u64);
        let mut buf = vec![0u8; slot_len + frame_size];
        let mut borrowed = BRx::new(&mut buf);
        let mut owned = ORx::new(slot_len + frame_size);
        let mut queue: Vec<Vec<u8>> = Vec::new();
        let mut received = 0;
        for _ in 0..4000 {
            if queue.is_empty() {
                let mut tx = PlainTx::new(frame_size);
                for _ in 0..=numbers.below(3) {
                    let m = message(&mut numbers, MESSAGE_MAX.min(slot_len + slot_len / 8));
                    while tx.write(1, &m) == Ok(false) {
                        queue.extend(tx.flush_to_vec());
                    }
                }
                queue.extend(tx.flush_to_vec());
                queue.reverse();
            }
            let Some(mut frame) = queue.pop() else {
                continue;
            };
            match numbers.below(40) {
                0 => continue,
                1 => frame.truncate(numbers.below(frame.len() + 1)),
                _ => {}
            }
            assert_eq!(borrowed.stage(&frame), owned.stage(&frame));
            assert_eq!(borrowed.free(), owned.free());
            // sometimes the next frame comes before this one is read
            if numbers.below(10) == 0 {
                continue;
            }
            loop {
                borrowed.reassemble();
                owned.reassemble();
                assert_eq!(borrowed.message(), owned.message());
                assert_eq!(borrowed.free(), owned.free());
                if owned.message().is_none() {
                    break;
                }
                received += 1;
            }
        }
        assert!(received > 200, "{received} messages");
    }

    #[test]
    fn a_growing_receiver_reads_as_a_borrowed_one() {
        receive_alike(40, 16);
        receive_alike(20_000, 512);
        receive_alike(20_000, 9000);
    }

    /// A stream's chunks end anywhere, also in the middle of a head: a message over several of them waits for the
    /// rest however short the buffer is.
    #[test]
    fn a_full_message_over_many_chunks_comes_out_whole() {
        let m = vec![7u8; MESSAGE_MAX];
        let mut tx = PlainTx::new(MESSAGE_MAX + 16);
        let mut rx = ORx::new(MESSAGE_MAX + 16 + 512);
        for _ in 0..3 {
            assert_eq!(tx.write_full(1, &m), Ok(true));
            let frame = tx.flush_to_vec().expect("a frame");
            let chunks = frame.chunks(512);
            let last = chunks.len() - 1;
            for (i, chunk) in chunks.enumerate() {
                rx.stage(chunk).expect("room");
                rx.reassemble();
                assert_eq!(rx.message().is_some(), i == last, "chunk {i}");
            }
            assert_eq!(rx.message(), Some((1, &m[..])));
        }
    }

    /// A length in a head allocates nothing: the buffer is at most twice what was received.
    #[test]
    fn a_buffer_follows_the_bytes_received() {
        let limit = 1 << 24;
        let mut tx = PlainTx::new(512);
        let mut rx = ORx::new(limit);
        let m = vec![7u8; MESSAGE_MAX];
        let mut received = 0;
        while tx.write(1, &m) == Ok(false) {
            let frame = tx.flush_to_vec().expect("a frame");
            received += frame.len();
            rx.stage(&frame).expect("room");
            rx.reassemble();
            let most = (2 * received).max(START_LEN);
            assert!(rx.buf.capacity() <= most, "{}", rx.buf.capacity());
        }
        assert_eq!(rx.free(), limit - rx.state.staged_end());
    }

    #[test]
    fn buffers_shrink_after_a_long_message_and_not_between_them() {
        let mut tx = PlainTx::new(LONG);
        let mut rx = ORx::new(2 * LONG);
        let long = vec![7u8; 15_000];
        let mut send = |m: &[u8]| {
            assert_eq!(tx.write(1, m), Ok(true));
            let frame = tx.flush_to_vec().expect("a frame");
            rx.stage(&frame).expect("room");
            rx.reassemble();
            assert_eq!(rx.message(), Some((1, m)));
            rx.reassemble();
            (tx.buf.len(), rx.buf.capacity())
        };
        send(&long);
        let grown = send(&long);
        assert!(grown.0 >= 15_000 && grown.1 >= 15_000);
        for n in 0..100 {
            let m = if n % 8 == 0 { &long[..] } else { &[1] };
            assert_eq!(send(m), grown, "use {n}");
        }
        let mut last = grown;
        for _ in 0..40 {
            last = send(&[1]);
        }
        assert_eq!(last, (START_LEN, START_LEN));
    }
}
