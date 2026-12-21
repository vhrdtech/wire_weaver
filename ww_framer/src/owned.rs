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

/// Owned [Tx], see its docs for the intended use.
pub struct TxOwned<H: Head, C, T, P = NopPrefix> {
    buf: Vec<u8>,
    state: TxState<H::OutOfBand>,
    _phantom: crate::ConfigMarker<(H, C, T, P)>,
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> TxOwned<H, C, T, P>
where
    H::UserKind: Copy,
{
    /// Create new framer with an assembly buffer of exactly `frame_size` bytes
    /// (maximum frame or DMA size).
    pub fn new(frame_size: usize) -> Self {
        let mut buf = vec![0u8; frame_size];
        let state = Tx::<H, C, T, P>::new(&mut buf).into_parts();
        TxOwned {
            buf,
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

    /// See [Tx::write].
    pub fn write(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        self.with(|tx| tx.write(user_kind, message))
    }

    /// See [Tx::write_full].
    pub fn write_full(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        self.with(|tx| tx.write_full(user_kind, message))
    }

    /// See [Tx::flush].
    pub fn flush(&mut self) -> usize {
        self.with(|tx| tx.flush())
    }

    /// See [Tx::flush_frame].
    pub fn flush_frame(&mut self) -> Option<(usize, H::OutOfBand)> {
        self.with(|tx| tx.flush_frame())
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
        self.buf.len()
    }
}

/// Owned [FramedRx], see its docs for the intended use.
pub struct FramedRxOwned<H: Head, C, T, P: FramePrefix = NopPrefix, K = (), const N: usize = 1> {
    buf: Vec<u8>,
    state: FramedRxState<H::UserKind, P::Rx, K, N, H::OutOfBand>,
    _phantom: crate::ConfigMarker<(C, T, P)>,
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix, K: Copy + PartialEq>
    FramedRxOwned<H, C, T, P, K>
where
    H::UserKind: Copy + PartialEq,
{
    /// Create new framer with one slot and an assembly buffer of `assembly_size` bytes.
    /// Must hold at least one maximum re-assembled message + one maximum frame.
    pub fn new(assembly_size: usize) -> Self {
        let mut buf = vec![0u8; assembly_size];
        let state = FramedRx::<H, C, T, P, K>::new(&mut buf).into_parts();
        FramedRxOwned {
            buf,
            state,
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
    /// Create new framer with `N` slots of `slot_len` bytes each and an assembly buffer of `N * slot_len +
    /// frame_size` bytes, see [FramedRx::with_slots].
    pub fn with_slots(slot_len: usize, frame_size: usize) -> Self {
        let mut buf = vec![0u8; N * slot_len + frame_size];
        let state = FramedRx::<H, C, T, P, K, N>::with_slots(&mut buf, slot_len).into_parts();
        FramedRxOwned {
            buf,
            state,
            _phantom: core::marker::PhantomData,
        }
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
        self.buf.len() - self.state.staged_end()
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
        self.with(|rx| rx.stage(frame))
    }

    /// See [FramedRx::stage_keyed].
    pub fn stage_keyed(&mut self, key: K, frame: &[u8]) -> Result<FrameReport, ()> {
        self.with(|rx| rx.stage_keyed(key, frame))
    }

    /// See [FramedRx::stage_with].
    pub fn stage_with(
        &mut self,
        key: K,
        out_of_band: H::OutOfBand,
        frame: &[u8],
    ) -> Result<FrameReport, ()> {
        self.with(|rx| rx.stage_with(key, out_of_band, frame))
    }

    /// See [FramedRx::staging_buf].
    pub fn staging_buf(&mut self) -> &mut [u8] {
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
