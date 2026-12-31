use core::marker::PhantomData;

use shrink_wrap::{BufWriter, buf_writer::BufWriterState};

use crate::prefix::{FrameCtx, FramePrefix, MAX_PREFIX_LEN, NopPrefix};
use crate::traits::{
    Checksum, FrameWriter, Head, Header, MAX_COVERED_HEAD, MessageKind, Tail, WrError, packs,
    padded_len,
};

/// Packs messages into frames, see the crate docs. `P` is the [frame prefix](crate::prefix) written at the start of
/// every frame, none by default.
pub struct Tx<'i, H: Head, C, T, P = NopPrefix> {
    wr: BufWriter<'i>,
    state: State,
    frame: FrameCtx,
    /// The out-of-band head bits of the message in the frame being assembled, None while it holds none. Always
    /// None for a head that is all in-band, see [Head::OutOfBand].
    out_of_band: Option<H::OutOfBand>,
    _phantom_h: PhantomData<fn() -> H>,
    _phantom_c: PhantomData<fn() -> C>,
    _phantom_t: PhantomData<fn() -> T>,
    _phantom_p: PhantomData<fn() -> P>,
}

#[derive(Copy, Clone)]
enum State {
    Gap,
    WroteN(usize),
}

/// Everything [Tx] holds apart from the assembly buffer itself, see [Tx::into_parts].
///
/// Allows to temporarily give the buffer back to its owner and re-create [Tx] later with
/// [Tx::from_parts], e.g. to implement an owned variant without duplicating the logic.
#[derive(Copy, Clone)]
pub struct TxState<O = ()> {
    wr: BufWriterState,
    state: State,
    frame: FrameCtx,
    out_of_band: Option<O>,
}

impl<O> TxState<O> {
    /// Same as [Tx::is_empty], without re-creating [Tx].
    pub fn is_empty(&self) -> bool {
        self.written() == 0 && self.out_of_band.is_none()
    }

    /// Bytes of the frame so far.
    pub(crate) fn written(&self) -> usize {
        self.wr.pos().0
    }
}

impl<'i, H: Head, C: Checksum, T: Tail, P: FramePrefix> Tx<'i, H, C, T, P>
where
    H::UserKind: Copy,
{
    /// Create new framer from the provided assembly buffer.
    /// Buffer must be exactly the length of the maximum frame (or DMA size).
    ///
    /// # Panics
    ///
    /// On a medium with padded frames ([Head::FRAME_LENS]), when the buffer is not one of its frame lengths: a
    /// Start or Continue fills the frame, and padding after it would be read as its bytes.
    pub fn new(assembly_buf: &'i mut [u8]) -> Self {
        const { assert!(P::LEN <= MAX_PREFIX_LEN) };
        const { assert!(H::MAX_HEAD_SIZE <= MAX_COVERED_HEAD) };
        #[cfg(not(test))] // to catch potentially incorrect H::MIN_FRAME_SIZE in tests
        debug_assert!(assembly_buf.len() >= H::MIN_FRAME_SIZE + P::LEN);
        assert!(
            padded_len::<H>(assembly_buf.len()) == Some(assembly_buf.len()),
            "the frame buffer is one of the medium's frame lengths"
        );
        Tx {
            wr: BufWriter::new(assembly_buf),
            state: State::Gap,
            frame: FrameCtx::default(),
            out_of_band: None,
            _phantom_h: PhantomData,
            _phantom_c: PhantomData,
            _phantom_t: PhantomData,
            _phantom_p: PhantomData,
        }
    }

    /// Re-create framer from the same assembly buffer and state previously obtained from [Self::into_parts].
    pub fn from_parts(assembly_buf: &'i mut [u8], parts: TxState<H::OutOfBand>) -> Self {
        let mut wr = BufWriter::new(assembly_buf);
        wr.restore_state(parts.wr);
        Tx {
            wr,
            state: parts.state,
            frame: parts.frame,
            out_of_band: parts.out_of_band,
            _phantom_h: PhantomData,
            _phantom_c: PhantomData,
            _phantom_t: PhantomData,
            _phantom_p: PhantomData,
        }
    }

    /// Same as [Self::from_parts] with a buffer of another length: `written`, the bytes of the frame so far, are
    /// copied into it. For a framer that owns its buffer.
    #[cfg(feature = "std")]
    pub(crate) fn from_parts_in(
        assembly_buf: &'i mut [u8],
        written: &[u8],
        parts: TxState<H::OutOfBand>,
    ) -> Self {
        let mut wr = BufWriter::new(assembly_buf);
        // a longer buffer than the one they were in, or nothing is written
        _ = wr.write_raw_slice(written);
        Tx {
            wr,
            ..Self::from_parts(&mut [], parts)
        }
    }

    /// Release the assembly buffer, keeping all the state needed to continue later with [Self::from_parts].
    pub fn into_parts(self) -> TxState<H::OutOfBand> {
        TxState {
            wr: self.wr.save_state(),
            state: self.state,
            frame: self.frame,
            out_of_band: self.out_of_band,
        }
    }

    /// Drop the current frame and a partially written message (if any),
    /// e.g., after the medium was disconnected. The frame counter and epoch go on.
    pub fn reset(&mut self) {
        self.wr.reset();
        self.state = State::Gap;
        self.out_of_band = None;
    }

    /// Start a new session (e.g., on link setup): [Self::reset], the epoch goes up by one and frames are counted
    /// from 0 again, so that a receiver with a counting [prefix](crate::prefix) drops whatever is left of the
    /// previous session.
    pub fn new_session(&mut self) {
        self.reset();
        self.frame = FrameCtx {
            seq: 0,
            epoch: self.frame.epoch.wrapping_add(1),
        };
    }

    /// Counter and epoch of the frame being assembled (or of the next one), as its prefix carries them.
    pub fn frame_ctx(&self) -> FrameCtx {
        self.frame
    }

    /// Go on with another framer's sequence: the next frame carries `frame` (from that framer's [Self::frame_ctx]
    /// once it was flushed), so a receiver with a counting [prefix](crate::prefix) sees no gap. For a host taking
    /// over a medium mid-stream (CLT-44). Drops what is in the current frame, as [Self::reset].
    pub fn continue_at(&mut self, frame: FrameCtx) {
        self.reset();
        self.frame = frame;
    }

    /// Write the prefix if nothing is in the frame yet. Must come after a write saved its `at_gap` state, so that
    /// restoring it takes the prefix out again when nothing else fits.
    #[inline(always)]
    fn begin_frame(&mut self, at_frame_start: bool) -> Result<(), ()> {
        if P::LEN > 0 && at_frame_start {
            P::write(self.frame, &mut self.wr).map_err(|_| ())?;
        }
        Ok(())
    }

    /// What the checksum of a Full covers besides the message: the frame's prefix and the head written at
    /// `head` (byte range in the frame). Copied out, the writer holds the buffer.
    #[inline(always)]
    fn full_header(&self, head: core::ops::Range<usize>) -> Header {
        let buf = self.wr.buf();
        Header::new(C::LEN_BYTES_FULL > 0, &buf[..P::LEN], &buf[head])
    }

    /// The same for the End of a split message, whose head is written after its checksum: encoded aside here.
    #[inline(always)]
    fn end_header(&self, user_kind: H::UserKind, remaining: usize) -> Header {
        if C::LEN_BYTES_SPLIT == 0 {
            return Header::new(false, &[], &[]);
        }
        let mut head = [0u8; MAX_COVERED_HEAD];
        let mut wr = BufWriter::new(&mut head);
        // fits: the same head was just written as Continue into the frame
        _ = H::write(MessageKind::End, user_kind, remaining, &mut wr);
        wr.align_byte();
        let len = wr.pos().0;
        Header::new(true, &self.wr.buf()[..P::LEN], &head[..len])
    }

    /// Whether the current frame has no bytes written into it yet.
    pub fn is_empty(&self) -> bool {
        self.wr.pos().0 == 0 && self.out_of_band.is_none()
    }

    /// Call repeatedly with the same message until Ok(true) is returned.
    /// While getting Ok(false), call [Self::flush] and send out the frame, before calling write again.
    /// Err(()) means the message is too large.
    ///
    /// Start and Continue extend till the end of a frame. End is written only if the remaining
    /// bytes fit into the frame together with checksum and tail, otherwise Continue is used and
    /// the rest goes into the next frame.
    /// Empty messages can be sent as well if an implementation requires it.
    pub fn write(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        let at_gap = self.wr.save_state();
        // if nothing fits even into an empty frame, the message can never be sent
        let at_frame_start = self.wr.pos().0 == 0;
        if !packs::<H>() && self.out_of_band.is_some() {
            // a head out of band takes the whole frame
            return Ok(false);
        }
        if self.begin_frame(at_frame_start).is_err() {
            self.wr.restore_state(at_gap);
            self.state = State::Gap;
            return Err(());
        }
        // where the head goes, after the prefix
        let at_head = self.wr.save_state();
        let head_start = self.wr.pos().0;
        match self.state {
            State::Gap => {
                let full = match H::write(MessageKind::Full, user_kind, message.len(), &mut self.wr)
                {
                    Ok(out_of_band) => out_of_band,
                    Err(WrError::OutOfBounds) => {
                        self.wr.restore_state(at_gap);
                        return if at_frame_start {
                            // too small assembly buffer that head doesn't fit even at the beginning
                            Err(())
                        } else {
                            Ok(false)
                        };
                    }
                    Err(WrError::TooBig) => {
                        self.wr.restore_state(at_gap);
                        self.state = State::Gap;
                        return Err(());
                    }
                };
                self.wr.align_byte();
                let buf_left = self.wr.bytes_left();
                if buf_left >= message.len() + C::LEN_BYTES_FULL + T::LEN_BYTES {
                    // message fits fully
                    let header = self.full_header(head_start..self.wr.pos().0);
                    _ = self.wr.write_raw_slice(message);
                    _ = C::write(header.get(), message, false, &mut self.wr);
                    _ = T::write(&mut self.wr);
                    self.took(full);
                    return Ok(true);
                }
                // message fits partially, change kind to Start
                let start = if packs::<H>() {
                    // the length is in band, so the Start's head is as long as the Full's: it is written over the
                    // Full's after the payload
                    H::OutOfBand::default()
                } else {
                    // the Start's head can be longer than the Full's, which leaves its length out of band
                    self.wr.restore_state(at_head);
                    let start = match H::write(
                        MessageKind::Start,
                        user_kind,
                        message.len(),
                        &mut self.wr,
                    ) {
                        Ok(out_of_band) => out_of_band,
                        Err(_) => {
                            self.wr.restore_state(at_gap);
                            return if at_frame_start { Err(()) } else { Ok(false) };
                        }
                    };
                    self.wr.align_byte();
                    start
                };
                // Start extends till the end of the frame and must leave at least 1 byte for End
                let take = self.wr.bytes_left().min(message.len().saturating_sub(1));
                if take == 0 {
                    self.wr.restore_state(at_gap);
                    if at_frame_start {
                        // nothing fits even into an empty frame, message can never be sent
                        return Err(());
                    }
                    // at least head + 1 byte must fit, otherwise use next frame
                    return Ok(false);
                }
                _ = self.wr.write_raw_slice(&message[..take]);
                if packs::<H>() {
                    let after_msg = self.wr.save_state();
                    self.wr.restore_state(at_head);
                    _ = H::write(MessageKind::Start, user_kind, message.len(), &mut self.wr);
                    self.wr.restore_state(after_msg);
                }
                self.state = State::WroteN(take);
                self.took(start);
                Ok(false)
            }
            State::WroteN(n) => {
                let message_left = message.len() - n;
                // Continue and End carry the remaining length, so that receiver can skip an End
                // whose Start was lost and continue with the rest of the frame
                let cont =
                    match H::write(MessageKind::Continue, user_kind, message_left, &mut self.wr) {
                        Ok(out_of_band) => out_of_band,
                        Err(_) => {
                            self.wr.restore_state(at_gap);
                            if at_frame_start {
                                self.state = State::Gap;
                                return Err(());
                            }
                            return Ok(false);
                        }
                    };
                self.wr.align_byte();
                let buf_left = self.wr.bytes_left();
                // End must fit into one frame together with checksum and tail
                if buf_left >= message_left + C::LEN_BYTES_SPLIT + T::LEN_BYTES {
                    let header = self.end_header(user_kind, message_left);
                    _ = self.wr.write_raw_slice(&message[n..]);
                    _ = C::write(header.get(), message, true, &mut self.wr);
                    _ = T::write(&mut self.wr);
                    let after_msg = self.wr.save_state();
                    // last bytes of message fit, change kind to End
                    // receiver already knows total length of a message, so it can correctly read only the remaining bytes
                    self.wr.restore_state(at_head);
                    // can't fail, the Continue's head of the same length was just written there
                    let end = H::write(MessageKind::End, user_kind, message_left, &mut self.wr)
                        .unwrap_or(cont);
                    self.wr.restore_state(after_msg);
                    self.state = State::Gap;
                    self.took(end);
                    return Ok(true);
                }
                // Continue extends till the end of the frame and must leave at least 1 byte for End
                let take = buf_left.min(message_left - 1);
                if take == 0 {
                    self.wr.restore_state(at_gap);
                    if at_frame_start {
                        // head alone fills the whole frame or End can never fit, message can never progress
                        self.state = State::Gap;
                        return Err(());
                    }
                    // at least head + 1 byte must fit, otherwise use next frame
                    return Ok(false);
                }
                _ = self.wr.write_raw_slice(&message[n..n + take]);
                self.state = State::WroteN(n + take);
                self.took(cont);
                Ok(false)
            }
        }
    }

    /// Write a message only if it fits fully into the current frame, never splitting it.
    ///
    /// For stream media (UART, RTT, TCP), where frames are just chunks of bytes and their boundaries
    /// are not preserved, so that Start / Continue / End messages cannot be used.
    /// Ok(false) means the message does not fit into what is left of the current frame: call
    /// [Self::flush], send out the frame and call again. Err(()) means the message does not fit
    /// even into an empty frame and can never be sent.
    ///
    /// Must not be mixed with a partially written [Self::write].
    pub fn write_full(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        debug_assert!(matches!(self.state, State::Gap));
        let at_gap = self.wr.save_state();
        let at_frame_start = self.wr.pos().0 == 0;
        if !packs::<H>() && self.out_of_band.is_some() {
            // a head out of band takes the whole frame
            return Ok(false);
        }
        let no_fit = |wr: &mut BufWriter<'i>| {
            wr.restore_state(at_gap);
            if at_frame_start { Err(()) } else { Ok(false) }
        };
        if self.begin_frame(at_frame_start).is_err() {
            return no_fit(&mut self.wr);
        }
        let head_start = self.wr.pos().0;
        let full = match H::write(MessageKind::Full, user_kind, message.len(), &mut self.wr) {
            Ok(out_of_band) => out_of_band,
            Err(WrError::OutOfBounds) => return no_fit(&mut self.wr),
            Err(WrError::TooBig) => {
                self.wr.restore_state(at_gap);
                return Err(());
            }
        };
        self.wr.align_byte();
        if self.wr.bytes_left() < message.len() + C::LEN_BYTES_FULL + T::LEN_BYTES {
            return no_fit(&mut self.wr);
        }
        let header = self.full_header(head_start..self.wr.pos().0);
        _ = self.wr.write_raw_slice(message);
        _ = C::write(header.get(), message, false, &mut self.wr);
        _ = T::write(&mut self.wr);
        self.took(full);
        Ok(true)
    }

    /// A piece of a message went into the frame, with these out-of-band head bits.
    #[inline(always)]
    fn took(&mut self, out_of_band: H::OutOfBand) {
        if !packs::<H>() {
            self.out_of_band = Some(out_of_band);
        }
    }

    /// Get next assembled frame size or 0 if called again without writing new messages.
    /// Frame bytes can be obtained via `&Self::buf()[..len]`.
    ///
    /// Note that frame can be shorter than the maximum, as at least head + length + 1 byte must fit.
    /// Or if called before whole frame is accumulated to lower delays.
    ///
    /// For frame media, this length must be preserved, otherwise receiver will not work.
    /// This is usually trivially achieved on e.g., USB or CAN.
    ///
    /// For stream media, frame is simply next chunk of bytes to send. On real hardware having a
    /// chunk is more efficient than an actual stream of bytes, as it can be fed into DMA.
    ///
    /// With a head out of band ([Head::OutOfBand]), use [Self::flush_frame]: a frame can hold a message and no
    /// byte.
    pub fn flush(&mut self) -> usize {
        self.flush_frame().map_or(0, |(len, _)| len)
    }

    /// Same as [Self::flush], with the out-of-band head bits of the frame's message ([Head::OutOfBand], `Default`
    /// for a head all in-band), to send in the medium's metadata. None if nothing was written since the last
    /// flush; a frame can be empty and still hold an empty message, when its head is all out of band.
    ///
    /// On a medium with padded frames ([Head::FRAME_LENS]), the frame is padded with zero bytes up to the next
    /// length the medium sends, and the length returned includes them.
    pub fn flush_frame(&mut self) -> Option<(usize, H::OutOfBand)> {
        let mut len = self.wr.pos().0;
        if len > 0 && !H::FRAME_LENS.is_empty() {
            // new() checked that the buffer is one of the lengths, so a frame in it always has one
            let padded = padded_len::<H>(len);
            debug_assert!(padded.is_some(), "a frame no longer than the buffer");
            if let Some(padded) = padded {
                while self.wr.pos().0 < padded && self.wr.write_u8(0).is_ok() {}
                len = self.wr.pos().0;
            }
        }
        self.wr.reset();
        let out_of_band = if packs::<H>() {
            if len == 0 {
                return None;
            }
            H::OutOfBand::default()
        } else {
            self.out_of_band.take()?
        };
        self.frame.seq = self.frame.seq.wrapping_add(1);
        Some((len, out_of_band))
    }

    /// Get a reference to the internal buffer.
    /// Call `flush()` first to get the length of the frame.
    pub fn buf(&self) -> &[u8] {
        self.wr.buf()
    }
}

impl<H: Head, C: Checksum, T: Tail, P: FramePrefix> FrameWriter for Tx<'_, H, C, T, P>
where
    H::UserKind: Copy,
{
    type UserKind = H::UserKind;
    type OutOfBand = H::OutOfBand;

    #[inline(always)]
    fn write(&mut self, user_kind: H::UserKind, message: &[u8]) -> Result<bool, ()> {
        Tx::write(self, user_kind, message)
    }

    #[inline(always)]
    fn flush(&mut self) -> usize {
        Tx::flush(self)
    }

    #[inline(always)]
    fn buf(&self) -> &[u8] {
        Tx::buf(self)
    }

    #[inline(always)]
    fn flush_frame(&mut self) -> Option<(usize, H::OutOfBand)> {
        Tx::flush_frame(self)
    }

    #[inline(always)]
    fn reset(&mut self) {
        Tx::reset(self);
    }

    #[inline(always)]
    fn new_session(&mut self) {
        Tx::new_session(self);
    }

    #[inline(always)]
    fn frame_ctx(&mut self) -> FrameCtx {
        Tx::frame_ctx(self)
    }

    #[inline(always)]
    fn continue_at(&mut self, frame: FrameCtx) {
        Tx::continue_at(self, frame);
    }
}
