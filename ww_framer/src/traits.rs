use shrink_wrap::{BufReader, BufWriter};

use crate::framed_rx::SlotStats;
use crate::prefix::{FrameCtx, FrameReport, MAX_PREFIX_LEN, PrefixStats};

pub trait Head {
    type UserKind;
    /// The head bits a frame carries outside its bytes, in the medium's own metadata (the identifier of a CAN
    /// frame): `()` for a head that is all in the frame. A head with bits out of band (any type but a zero-sized
    /// one) takes one message per frame, since a frame has room for only one such head: [Tx](crate::Tx) closes the
    /// frame after each message and hands the bits over with it ([Tx::flush_frame](crate::Tx::flush_frame)), and
    /// [FramedRx](crate::FramedRx) takes them with the frame
    /// ([FramedRx::commit_staged_with](crate::FramedRx::commit_staged_with)).
    type OutOfBand: Copy + Default + PartialEq + core::fmt::Debug + Send + Sync;
    /// Longest serialized head in bytes (byte aligned), used to size buffers for stream media,
    /// where every message must fit into a frame together with its head.
    const MAX_HEAD_SIZE: usize;
    /// Smallest frame that can carry anything: the longest head plus one payload byte.
    const MIN_FRAME_SIZE: usize = Self::MAX_HEAD_SIZE + 1;
    /// The frame lengths of a medium that can't send every length (CAN FD's DLC steps), shortest first: [Tx]
    /// pads a frame with zero bytes up to the next one, and [Self::read] takes a zero byte where a head would start
    /// for the start of the padding ([RdError::Padding]). Empty for a medium that sends a frame as long as it is.
    ///
    /// [Tx]: crate::Tx
    const FRAME_LENS: &'static [usize] = &[];

    /// Write the head's in-band bytes, returning its out-of-band bits.
    ///
    /// Implementation details:
    /// - For [MessageKind::Full] and [MessageKind::Start], len is the total message length.
    /// - For [MessageKind::Continue] and [MessageKind::End], len is the remaining message length,
    ///   so that a receiver can skip an End whose Start was lost and continue with the rest of the frame.
    /// - [MessageKind::Continue] can be re-written to [MessageKind::End] and serialized length must not change.
    fn write(
        kind: MessageKind,
        user_kind: Self::UserKind,
        len: usize,
        wr: &mut BufWriter<'_>,
    ) -> Result<Self::OutOfBand, WrError>;

    /// Read a head from its in-band bytes and the frame's out-of-band bits (`Default` for a head without any).
    fn read(
        rd: &mut BufReader<'_>,
        out_of_band: Self::OutOfBand,
    ) -> Result<(MessageKind, Self::UserKind, HeadLen), RdError>;
}

/// The length a [Head] gives, see [Head::write] for what it counts.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HeadLen {
    /// The head carries it.
    Field(usize),
    /// The piece takes the rest of the frame, as a head out of band leaves it to the medium's frame length (the
    /// DLC of a CAN frame). Valid for [MessageKind::Full] and [MessageKind::End], whose payload is the rest less
    /// the checksum and tail, and for [MessageKind::Continue], whose remaining length is then not checked: a lost
    /// frame shows at the End, whose length no longer matches. Not for [MessageKind::Start], which must carry the
    /// total length.
    FrameRest,
}

/// Whether frames of `H` can carry several messages: only with a head that is all in-band.
#[inline(always)]
pub(crate) const fn packs<H: Head>() -> bool {
    core::mem::size_of::<H::OutOfBand>() == 0
}

/// The length a frame of `len` bytes goes out with: the shortest of [Head::FRAME_LENS] that holds it, or `len`
/// itself when the medium sends every length. None when no frame of the medium is that long.
#[inline(always)]
pub(crate) fn padded_len<H: Head>(len: usize) -> Option<usize> {
    if H::FRAME_LENS.is_empty() {
        return Some(len);
    }
    H::FRAME_LENS.iter().copied().find(|l| *l >= len)
}

// Message bytes

/// Checksum written after message bytes (byte aligned).
///
/// A checksum covers `header` and the whole `message`. `header` is the [frame prefix](crate::prefix) of the frame
/// the checksum is written in (empty without one), followed by the head of the piece the checksum belongs to (the
/// Full, or the End of a split message), so that a frame whose prefix or head was corrupted (a user kind, a
/// length) fails it too, not only one whose payload was.
///
/// Must be of fixed length: [Checksum::read] must consume exactly [Checksum::LEN_BYTES_FULL] or
/// [Checksum::LEN_BYTES_SPLIT] bytes, so that a receiver can tell upfront whether a whole message
/// is present in a frame.
pub trait Checksum {
    /// For messages that fit fully into one frame, can be 0.
    /// No need for this checksum for media, whose frames are already checked (USB, CAN, etc.)
    const LEN_BYTES_FULL: usize;
    /// For messages that are split across one or more frames, can be 0.
    /// Theoretically can be 0 for USB as well, as it's not supposed to loose packets.
    const LEN_BYTES_SPLIT: usize;

    fn write(
        header: &[u8],
        message: &[u8],
        is_split: bool,
        wr: &mut BufWriter<'_>,
    ) -> Result<(), WrError>;
    fn read(
        header: &[u8],
        message: &[u8],
        is_split: bool,
        rd: &mut BufReader<'_>,
    ) -> Result<(), RdError>;
}

/// Longest head a [Checksum] covers: [Head::MAX_HEAD_SIZE] must not be above it.
pub const MAX_COVERED_HEAD: usize = 8;

/// The bytes before a message a [Checksum] covers: frame prefix and head, copied out of the frame.
pub(crate) struct Header {
    bytes: [u8; MAX_PREFIX_LEN + MAX_COVERED_HEAD],
    len: usize,
}

impl Header {
    /// `prefix` followed by `head`, or nothing when `covered` is false (no checksum).
    #[inline(always)]
    pub(crate) fn new(covered: bool, prefix: &[u8], head: &[u8]) -> Self {
        let mut bytes = [0u8; MAX_PREFIX_LEN + MAX_COVERED_HEAD];
        if !covered {
            return Header { bytes, len: 0 };
        }
        bytes[..prefix.len()].copy_from_slice(prefix);
        bytes[prefix.len()..prefix.len() + head.len()].copy_from_slice(head);
        Header {
            bytes,
            len: prefix.len() + head.len(),
        }
    }

    #[inline(always)]
    pub(crate) fn get(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// Tail written after checksum (byte aligned), e.g. a frame delimiter for stream media.
///
/// Must be of fixed length: [Tail::read] must consume exactly [Tail::LEN_BYTES] bytes, so that
/// a receiver can tell upfront whether a whole message is present in a frame.
pub trait Tail {
    const LEN_BYTES: usize;

    fn write(wr: &mut BufWriter<'_>) -> Result<(), WrError>;
    fn read(rd: &mut BufReader<'_>) -> Result<(), RdError>;
}

/// Start and Continue messages extend till the end of a frame. End must fit into one frame
/// together with checksum and tail, otherwise Continue is used and the rest is sent in the
/// next frame.
///
/// When frames are CRC checked and with known length (USB, CAN, etc.), knowing
/// what kind of message is ahead can prevent returning wrong ones.
/// For example if one frame is lost (not applicable to USB in theory), then the next received might contain data that
/// looks like a message.
/// Without this information and if CRC is not used on all messages only length is left.
///
/// For stream media, only Full can be returned from [Head::read] and not serialized.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum MessageKind {
    Full = 0,
    Start = 1,
    Continue = 2,
    End = 3,
}

impl MessageKind {
    /// From the 2 framer bits of a head (only the lowest 2 bits of `bits` are used).
    pub(crate) fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            0 => MessageKind::Full,
            1 => MessageKind::Start,
            2 => MessageKind::Continue,
            _ => MessageKind::End,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrError {
    OutOfBounds,
    TooBig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RdError {
    NeedMoreData,
    BadHead,
    BadTail,
    BadLength,
    ChecksumMismatch,
    /// A zero byte where a head would start, on a medium whose frames are padded ([Head::FRAME_LENS]): the frame's
    /// messages ended before it.
    Padding,
}

pub struct NopChecksum;

impl Checksum for NopChecksum {
    const LEN_BYTES_FULL: usize = 0;
    const LEN_BYTES_SPLIT: usize = 0;

    fn write(
        _header: &[u8],
        _message: &[u8],
        _is_split: bool,
        _wr: &mut BufWriter<'_>,
    ) -> Result<(), WrError> {
        Ok(())
    }

    fn read(
        _header: &[u8],
        _message: &[u8],
        _is_split: bool,
        _rd: &mut BufReader<'_>,
    ) -> Result<(), RdError> {
        Ok(())
    }
}

pub struct NopTail;

impl Tail for NopTail {
    const LEN_BYTES: usize = 0;

    fn write(_wr: &mut BufWriter<'_>) -> Result<(), WrError> {
        Ok(())
    }

    fn read(_rd: &mut BufReader<'_>) -> Result<(), RdError> {
        Ok(())
    }
}

/// 1 byte tail
pub struct ByteTail<const BYTE: u8>;

impl<const BYTE: u8> Tail for ByteTail<BYTE> {
    const LEN_BYTES: usize = 1;

    fn write(wr: &mut BufWriter<'_>) -> Result<(), WrError> {
        wr.write_u8(BYTE)?;
        Ok(())
    }

    fn read(rd: &mut BufReader<'_>) -> Result<(), RdError> {
        if rd.read_u8()? == BYTE {
            Ok(())
        } else {
            Err(RdError::BadTail)
        }
    }
}

impl From<shrink_wrap::Error> for WrError {
    fn from(_: shrink_wrap::Error) -> Self {
        WrError::OutOfBounds
    }
}

impl From<shrink_wrap::Error> for RdError {
    fn from(_: shrink_wrap::Error) -> Self {
        RdError::NeedMoreData
    }
}

/// What a frame sender needs of a framer, whether it borrows its frame buffer ([Tx](crate::Tx)) or owns it
/// (`TxOwned`, feature `std`), so that one sender serves both. See [Tx](crate::Tx) for what each method does.
pub trait FrameWriter {
    /// The user kind of a message, as the framer's [Head] carries it.
    type UserKind;
    /// The head bits a frame carries out of band, see [Head::OutOfBand].
    type OutOfBand: Copy + Default;

    /// See [Tx::write](crate::Tx::write).
    fn write(&mut self, user_kind: Self::UserKind, message: &[u8]) -> Result<bool, ()>;

    /// See [Tx::flush](crate::Tx::flush).
    fn flush(&mut self) -> usize;

    /// See [Tx::buf](crate::Tx::buf).
    fn buf(&self) -> &[u8];

    /// See [Tx::flush_frame](crate::Tx::flush_frame).
    fn flush_frame(&mut self) -> Option<(usize, Self::OutOfBand)>;

    /// See [Tx::reset](crate::Tx::reset).
    fn reset(&mut self);

    /// See [Tx::new_session](crate::Tx::new_session).
    fn new_session(&mut self);

    /// See [Tx::frame_ctx](crate::Tx::frame_ctx).
    fn frame_ctx(&mut self) -> FrameCtx;

    /// See [Tx::continue_at](crate::Tx::continue_at).
    fn continue_at(&mut self, frame: FrameCtx);
}

/// What a frame receiver needs of a framer, whether it borrows its assembly buffer ([FramedRx](crate::FramedRx))
/// or owns it (`FramedRxOwned`, feature `std`). See [FramedRx](crate::FramedRx) for what each method does.
pub trait FrameReader {
    /// The user kind of a message, as the framer's [Head] carries it.
    type UserKind;
    /// What tells the medium's senders apart, see [FramedRx#senders](crate::FramedRx#senders).
    type Key;
    /// The head bits a frame carries out of band, see [Head::OutOfBand].
    type OutOfBand: Copy + Default;

    /// See [FramedRx::reset](crate::FramedRx::reset).
    fn reset(&mut self);

    /// See [FramedRx::free](crate::FramedRx::free).
    fn free(&self) -> usize;

    /// See [FramedRx::staging_buf](crate::FramedRx::staging_buf).
    fn staging_buf(&mut self) -> &mut [u8];

    /// See [FramedRx::commit_staged_keyed](crate::FramedRx::commit_staged_keyed).
    #[inline(always)]
    fn commit_staged_keyed(&mut self, key: Self::Key, len: usize) -> Result<FrameReport, ()> {
        self.commit_staged_with(key, Self::OutOfBand::default(), len)
    }

    /// See [FramedRx::commit_staged_with](crate::FramedRx::commit_staged_with).
    fn commit_staged_with(
        &mut self,
        key: Self::Key,
        out_of_band: Self::OutOfBand,
        len: usize,
    ) -> Result<FrameReport, ()>;

    /// See [FramedRx::reassemble](crate::FramedRx::reassemble).
    fn reassemble(&mut self);

    /// See [FramedRx::message](crate::FramedRx::message).
    fn message(&self) -> Option<(Self::UserKind, &[u8])>;

    /// See [FramedRx::keyed_message](crate::FramedRx::keyed_message).
    fn keyed_message(&self) -> Option<(Self::Key, Self::UserKind, &[u8])>;

    /// See [FramedRx::restart](crate::FramedRx::restart).
    fn restart(&mut self, key: Self::Key);

    /// See [FramedRx::abort](crate::FramedRx::abort).
    fn abort(&mut self, key: Self::Key) -> bool;

    /// See [FramedRx::prefix_stats](crate::FramedRx::prefix_stats).
    fn prefix_stats(&self) -> PrefixStats;

    /// See [FramedRx::slot_stats](crate::FramedRx::slot_stats).
    fn slot_stats(&self) -> SlotStats;
}
