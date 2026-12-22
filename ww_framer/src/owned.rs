//! Owned variants of [Tx] and [FramedRx] backed by [Vec], for `std` hosts.
//!
//! Both are thin wrappers: on each call the borrowed framer is re-created from the owned buffer
//! and the saved state ([Tx::from_parts] / [FramedRx::from_parts]), the call is delegated and the
//! state is saved back. No framing logic lives here.

use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

use crate::framed_rx::{Carry, FramedRx, FramedRxState, SlotStats};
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
pub struct TxOwned<H: Head, C, T, P = NopPrefix> {
    buf: Vec<u8>,
    frame_size: usize,
    high: HighWater,
    /// The length to shrink to before the next frame; the last one is read until then.
    shrink_to: Option<usize>,
    state: TxState<H::OutOfBand>,
    _phantom: crate::ConfigMarker<(H, C, T, P)>,
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> TxOwned<H, C, T, P>
where
    H::UserKind: Copy,
{
    /// Create new framer for frames of at most `frame_size` bytes (maximum frame or DMA size).
    pub fn new(frame_size: usize) -> Self {
        // a medium with padded frames needs its longest frame whole
        let start = if H::FRAME_LENS.is_empty() {
            frame_size.min(START_LEN)
        } else {
            frame_size
        };
        let mut buf = vec![0u8; start];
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
        self.flush_frame().map_or(0, |(len, _)| len)
    }

    /// See [Tx::flush_frame].
    pub fn flush_frame(&mut self) -> Option<(usize, H::OutOfBand)> {
        let frame = self.with(|tx| tx.flush_frame());
        if frame.is_some() {
            self.shrink_to = self.high.used(self.buf.len()).or(self.shrink_to);
        }
        frame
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

/// Owned [FramedRx], see its docs for the intended use. The buffer starts small and follows the bytes received, up to
/// what the limits given to [FramedRxOwned::new] or [FramedRxOwned::with_slots] need: a length in a head alone
/// allocates nothing.
pub struct FramedRxOwned<H: Head, C, T, P: FramePrefix = NopPrefix, K = (), const N: usize = 1> {
    buf: Vec<u8>,
    high: HighWater,
    state: FramedRxState<H::UserKind, P::Rx, K, N, H::OutOfBand>,
    _phantom: crate::ConfigMarker<(C, T, P)>,
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq>
    FramedRxOwned<H, C, T, P, K>
where
    H::UserKind: Copy + PartialEq,
{
    /// Create new framer with one slot and an assembly buffer of at most `assembly_size` bytes.
    /// Must hold at least one maximum re-assembled message + one maximum frame.
    pub fn new(assembly_size: usize) -> Self {
        debug_assert!(assembly_size >= H::MIN_FRAME_SIZE);
        FramedRxOwned {
            buf: Vec::new(),
            high: HighWater::default(),
            state: FramedRx::<H, C, T, P, K>::state(assembly_size, assembly_size),
            _phantom: core::marker::PhantomData,
        }
    }
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq + Default>
    FramedRxOwned<H, C, T, P, K>
where
    H::UserKind: Copy + PartialEq,
{
    /// See [FramedRx::carry].
    pub fn carry(&self) -> Carry<'_, H::UserKind> {
        self.state.carry::<P>(&self.buf)
    }

    /// See [FramedRx::continue_from].
    pub fn continue_from(&mut self, carry: &Carry<'_, H::UserKind>) -> Result<(), ()> {
        self.reset();
        self.make_room(carry.partial.map_or(0, |(_, _, bytes)| bytes.len()) + carry.staged.len());
        let mut rx = FramedRx::<H, C, T, P, K>::from_parts(&mut self.buf, self.state);
        let r = rx.continue_from(carry);
        self.state = rx.into_parts();
        r
    }
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq, const N: usize>
    FramedRxOwned<H, C, T, P, K, N>
where
    H::UserKind: Copy + PartialEq,
{
    /// Create new framer with `N` slots of `slot_len` bytes each and an assembly buffer of at most `N * slot_len +
    /// frame_size` bytes, see [FramedRx::with_slots].
    pub fn with_slots(slot_len: usize, frame_size: usize) -> Self {
        assert!(
            frame_size >= H::MIN_FRAME_SIZE,
            "the assembly buffer holds N slots and a frame"
        );
        let mut state = FramedRx::<H, C, T, P, K, N>::state(slot_len, slot_len + frame_size);
        if N > 1 {
            state.start_at_stride(0);
        }
        FramedRxOwned {
            buf: Vec::new(),
            high: HighWater::default(),
            state,
            _phantom: core::marker::PhantomData,
        }
    }

    /// Room to stage `len` more bytes and to assemble them into any slot, as much as the limits allow: what is over
    /// them is refused as with a full buffer.
    fn make_room(&mut self, len: usize) {
        let (stride, stride_max) = self.state.strides();
        let (tail, tail_max) = self.state.tail();
        let tail_need = (tail + len).min(tail_max);
        // one slot is all tail
        let stride_need = if N > 1 {
            self.state.slot_need(len).min(stride_max)
        } else {
            stride
        };
        let tail_len = self.buf.len().saturating_sub((N - 1) * stride);
        if self.state.holds_nothing() {
            let now = if N > 1 {
                tail_len.max(stride)
            } else {
                tail_len
            };
            if let Some(keep) = self.high.used(now)
                && keep >= len
            {
                let stride = if N > 1 { keep.min(stride_max) } else { stride };
                self.resize(stride, keep.min(tail_max));
            }
        }
        self.high.longest = self.high.longest.max(tail_need);
        if N > 1 {
            self.high.longest = self.high.longest.max(stride_need);
        }
        let (stride, _) = self.state.strides();
        let tail_len = self.buf.len().saturating_sub((N - 1) * stride);
        if stride_need > stride || tail_need > tail_len {
            let stride = if stride_need > stride {
                grown(stride, stride_need, stride_max)
            } else {
                stride
            };
            let tail_len = if tail_need > tail_len {
                grown(tail_len, tail_need, tail_max)
            } else {
                tail_len
            };
            self.resize(stride, tail_len);
        }
    }

    /// Go on in a buffer with slots `stride` bytes apart and `tail_len` bytes for the last one and the staged frame.
    fn resize(&mut self, stride: usize, tail_len: usize) {
        let len = (N - 1) * stride + tail_len;
        if self.state.strides().0 == stride {
            // only the end moves
            if len < self.buf.len() {
                self.buf = vec![0u8; len];
                return;
            }
            self.buf.reserve_exact(len.saturating_sub(self.buf.len()));
            self.buf.resize(len, 0);
            return;
        }
        let mut buf = vec![0u8; len];
        self.state.relocate(&self.buf, &mut buf, stride);
        self.buf = buf;
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut FramedRx<'_, H, C, T, P, K, N>) -> R) -> R {
        let mut rx = FramedRx::<H, C, T, P, K, N>::from_parts(&mut self.buf, self.state);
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
        let (tail, tail_max) = self.state.tail();
        tail_max - tail
    }

    /// See [FramedRx::resync].
    pub fn resync(&mut self) {
        self.with(|rx| rx.resync())
    }

    /// See [FramedRx::abort].
    pub fn abort(&mut self, key: K) -> bool {
        self.with(|rx| rx.abort(key))
    }

    /// See [FramedRx::restart].
    pub fn restart(&mut self, key: K) {
        self.with(|rx| rx.restart(key))
    }

    /// See [FramedRx::prefix_stats].
    pub fn prefix_stats(&self) -> PrefixStats {
        self.state.prefix_stats::<P>()
    }

    /// See [FramedRx::slot_stats].
    pub fn slot_stats(&self) -> SlotStats {
        self.state.slot_stats()
    }

    /// See [FramedRx::stage].
    pub fn stage(&mut self, frame: &[u8]) -> Result<FrameReport, ()>
    where
        K: Default,
    {
        self.stage_keyed(K::default(), frame)
    }

    /// See [FramedRx::stage_keyed].
    pub fn stage_keyed(&mut self, key: K, frame: &[u8]) -> Result<FrameReport, ()> {
        self.stage_with(key, H::OutOfBand::default(), frame)
    }

    /// See [FramedRx::stage_with].
    pub fn stage_with(
        &mut self,
        key: K,
        out_of_band: H::OutOfBand,
        frame: &[u8],
    ) -> Result<FrameReport, ()> {
        self.make_room(frame.len());
        self.with(|rx| rx.stage_with(key, out_of_band, frame))
    }

    /// See [FramedRx::staging_buf]. All of it, so the buffer grows to its longest: [Self::stage] keeps it small.
    pub fn staging_buf(&mut self) -> &mut [u8] {
        let (stride, stride_max) = self.state.strides();
        let tail_max = self.state.tail().1;
        if stride < stride_max || self.buf.len() < (N - 1) * stride + tail_max {
            self.resize(stride_max, tail_max);
        }
        let from = self.state.staged_end();
        &mut self.buf[from..]
    }

    /// See [FramedRx::commit_staged].
    pub fn commit_staged(&mut self, len: usize) -> Result<FrameReport, ()>
    where
        K: Default,
    {
        self.with(|rx| rx.commit_staged(len))
    }

    /// See [FramedRx::commit_staged_keyed].
    pub fn commit_staged_keyed(&mut self, key: K, len: usize) -> Result<FrameReport, ()> {
        self.with(|rx| rx.commit_staged_keyed(key, len))
    }

    /// See [FramedRx::commit_staged_with].
    pub fn commit_staged_with(
        &mut self,
        key: K,
        out_of_band: H::OutOfBand,
        len: usize,
    ) -> Result<FrameReport, ()> {
        self.with(|rx| rx.commit_staged_with(key, out_of_band, len))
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

    /// See [FramedRx::keyed_message].
    pub fn keyed_message(&self) -> Option<(K, H::UserKind, &[u8])> {
        let key = self.state.current_key()?;
        self.message()
            .map(|(user_kind, message)| (key, user_kind, message))
    }

    /// See [FramedRx::message_range].
    pub fn message_range(&self) -> Option<(H::UserKind, Range<usize>)> {
        self.state.message_range()
    }
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> FrameWriter for TxOwned<H, C, T, P>
where
    H::UserKind: Copy,
{
    type UserKind = H::UserKind;
    type OutOfBand = H::OutOfBand;

    fn write(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        TxOwned::write(self, user_kind, message)
    }

    fn flush(&mut self) -> usize {
        TxOwned::flush(self)
    }

    fn buf(&self) -> &[u8] {
        TxOwned::buf(self)
    }

    fn flush_frame(&mut self) -> Option<(usize, H::OutOfBand)> {
        TxOwned::flush_frame(self)
    }

    fn reset(&mut self) {
        TxOwned::reset(self);
    }

    fn new_session(&mut self) {
        TxOwned::new_session(self);
    }

    fn frame_ctx(&mut self) -> FrameCtx {
        TxOwned::frame_ctx(self)
    }

    fn continue_at(&mut self, frame: FrameCtx) {
        TxOwned::continue_at(self, frame);
    }
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq, const N: usize> FrameReader
    for FramedRxOwned<H, C, T, P, K, N>
where
    H::UserKind: Copy + PartialEq,
{
    type UserKind = H::UserKind;
    type Key = K;
    type OutOfBand = H::OutOfBand;

    fn reset(&mut self) {
        FramedRxOwned::reset(self);
    }

    fn free(&self) -> usize {
        FramedRxOwned::free(self)
    }

    fn staging_buf(&mut self) -> &mut [u8] {
        FramedRxOwned::staging_buf(self)
    }

    fn commit_staged_with(
        &mut self,
        key: K,
        out_of_band: H::OutOfBand,
        len: usize,
    ) -> Result<FrameReport, ()> {
        FramedRxOwned::commit_staged_with(self, key, out_of_band, len)
    }

    fn reassemble(&mut self) {
        FramedRxOwned::reassemble(self);
    }

    fn message(&self) -> Option<(H::UserKind, &[u8])> {
        FramedRxOwned::message(self)
    }

    fn keyed_message(&self) -> Option<(K, H::UserKind, &[u8])> {
        FramedRxOwned::keyed_message(self)
    }

    fn restart(&mut self, key: K) {
        FramedRxOwned::restart(self, key);
    }

    fn abort(&mut self, key: K) -> bool {
        FramedRxOwned::abort(self, key)
    }

    fn prefix_stats(&self) -> PrefixStats {
        FramedRxOwned::prefix_stats(self)
    }

    fn slot_stats(&self) -> SlotStats {
        FramedRxOwned::slot_stats(self)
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
    type ORx<K, const N: usize> = FramedRxOwned<U2Head, NopChecksum, NopTail, NopPrefix, K, N>;
    type BRx<'a, K, const N: usize> = FramedRx<'a, U2Head, NopChecksum, NopTail, NopPrefix, K, N>;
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
    fn receive_alike<const N: usize>(slot_len: usize, frame_size: usize) {
        let mut numbers = Numbers((N * slot_len) as u64);
        let mut buf = vec![0u8; N * slot_len + frame_size];
        let mut borrowed = BRx::<u8, N>::with_slots(&mut buf, slot_len);
        let mut owned = ORx::<u8, N>::with_slots(slot_len, frame_size);
        let senders = N + 1;
        let mut queues: Vec<Vec<Vec<u8>>> = vec![Vec::new(); senders];
        let mut received = 0;
        for _ in 0..4000 {
            let key = numbers.below(senders);
            if queues[key].is_empty() {
                let mut tx = PlainTx::new(frame_size);
                for _ in 0..=numbers.below(3) {
                    let m = message(&mut numbers, MESSAGE_MAX.min(slot_len + slot_len / 8));
                    while tx.write(1, &m) == Ok(false) {
                        queues[key].extend(tx.flush_to_vec());
                    }
                }
                queues[key].extend(tx.flush_to_vec());
                queues[key].reverse();
            }
            let Some(mut frame) = queues[key].pop() else {
                continue;
            };
            match numbers.below(40) {
                0 => continue,
                1 => frame.truncate(numbers.below(frame.len() + 1)),
                _ => {}
            }
            let key = key as u8;
            assert_eq!(
                borrowed.stage_keyed(key, &frame),
                owned.stage_keyed(key, &frame)
            );
            assert_eq!(borrowed.free(), owned.free());
            // sometimes the next frame comes before this one is read
            if numbers.below(10) == 0 {
                continue;
            }
            loop {
                borrowed.reassemble();
                owned.reassemble();
                assert_eq!(borrowed.keyed_message(), owned.keyed_message());
                assert_eq!(borrowed.free(), owned.free());
                if owned.message().is_none() {
                    break;
                }
                received += 1;
            }
            assert_eq!(borrowed.slot_stats(), owned.slot_stats());
        }
        assert!(received > 200, "{received} messages");
    }

    #[test]
    fn a_growing_receiver_reads_as_a_borrowed_one() {
        receive_alike::<1>(40, 16);
        receive_alike::<1>(20_000, 512);
        receive_alike::<1>(20_000, 9000);
        receive_alike::<3>(40, 16);
        receive_alike::<3>(20_000, 512);
        receive_alike::<3>(20_000, 9000);
    }

    /// A stream's chunks end anywhere, also in the middle of a head: a message over several of them waits for the
    /// rest however short the buffer is.
    #[test]
    fn a_full_message_over_many_chunks_comes_out_whole() {
        let m = vec![7u8; MESSAGE_MAX];
        let mut tx = PlainTx::new(MESSAGE_MAX + 16);
        let mut rx = ORx::<(), 1>::new(MESSAGE_MAX + 16 + 512);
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
        let mut rx = ORx::<(), 1>::new(limit);
        let mut slots = ORx::<u8, 3>::with_slots(limit, 512);
        assert_eq!((rx.buf.capacity(), slots.buf.capacity()), (0, 0));
        let m = vec![7u8; MESSAGE_MAX];
        let mut received = 0;
        while tx.write(1, &m) == Ok(false) {
            let frame = tx.flush_to_vec().expect("a frame");
            received += frame.len();
            rx.stage(&frame).expect("room");
            rx.reassemble();
            slots.stage_keyed(5, &frame).expect("room");
            slots.reassemble();
            let most = (2 * received).max(START_LEN);
            assert!(rx.buf.capacity() <= most, "{}", rx.buf.capacity());
            assert!(slots.buf.capacity() <= 3 * most, "{}", slots.buf.capacity());
        }
        assert_eq!(rx.free(), limit - rx.state.staged_end());
    }

    #[test]
    fn buffers_shrink_after_a_long_message_and_not_between_them() {
        let mut tx = PlainTx::new(LONG);
        let mut rx = ORx::<(), 1>::new(2 * LONG);
        let mut slots = ORx::<u8, 3>::with_slots(LONG, LONG);
        let long = vec![7u8; 15_000];
        let mut send = |m: &[u8]| {
            assert_eq!(tx.write(1, m), Ok(true));
            let frame = tx.flush_to_vec().expect("a frame");
            rx.stage(&frame).expect("room");
            slots.stage_keyed(1, &frame).expect("room");
            rx.reassemble();
            slots.reassemble();
            assert_eq!(rx.message(), Some((1, m)));
            assert_eq!(slots.message(), Some((1, m)));
            rx.reassemble();
            slots.reassemble();
            (tx.buf.len(), rx.buf.capacity(), slots.buf.capacity())
        };
        send(&long);
        let grown = send(&long);
        assert!(grown.0 >= 15_000 && grown.1 >= 15_000 && grown.2 >= 15_000);
        for n in 0..100 {
            let m = if n % 8 == 0 { &long[..] } else { &[1] };
            assert_eq!(send(m), grown, "use {n}");
        }
        let mut last = grown;
        for _ in 0..40 {
            last = send(&[1]);
        }
        assert_eq!(last, (START_LEN, START_LEN, 3 * START_LEN));
    }
}
