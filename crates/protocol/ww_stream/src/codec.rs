//! Compressed counted streams (API-55): a counted stream's events carry their serialized item through a codec that
//! keeps history across events (LZ4 with the items before as its dictionary), declared by the device when the host
//! opens the stream. Book chapter: `docs/advanced/stream_compression.md`.
//!
//! A counted stream's state is anything that implements [CountedState]: a plain [Counted] sends items as they are,
//! [Compressed] puts them through an [ItemCodec] unless the host asked for them `raw`. Generated code goes through the
//! trait, so a firmware opts a stream in by what its `stream_<name>()` returns, the API doesn't change.
//!
//! The device and the host keep the same history only while every event that went through the codec reaches the
//! host. So [Compressed] starts the history over (and marks that event with [HeadExt::codec_restart]):
//!
//! - at every open and resume;
//! - after an event it couldn't send ([CountedState::unsent]): the codec saw it, the host never will;
//! - every [Compressed::restart_every] bytes of items, so a loss on the link the device can't see costs at most
//!   that much: the host drops the events it can't decode until the next restart and reports their units lost.
//!
//! Units the producer drops before they reach the stream ([Counted::lost]) never went through the codec and need no
//! restart.

use crate::tx::Counted;
use crate::{HeadExt, Opened, ResumeError, StreamCursor, StreamHead};
use core::mem::MaybeUninit;
use wire_weaver::shrink_wrap::Error;
use ww_client_server::stream::{StreamCodec, StreamStatus};
use ww_si::Second;

/// Default of [Compressed::restart_every]: 32 KiB of items. With a few KiB of history the events right after a
/// restart compress worse; every 32 KiB that costs a few percent of the ratio, and a link loss heals within 32 KiB.
pub const DEFAULT_RESTART_EVERY: u32 = 32 * 1024;

/// A codec that compresses a stream's items one at a time with the items before as history (API-55).
pub trait ItemCodec {
    /// The codec as the device declares it in `StreamOpened::codec`.
    fn codec(&self) -> StreamCodec;

    /// Start over: the next item references nothing before it.
    fn restart(&mut self);

    /// Serialize the next item with `item` (it writes into the buffer it is given and returns how many bytes) into
    /// the codec's own buffer, and write its compressed form into `out`. Returns the length of the item and of its
    /// compressed form. The item is in the history from here on, whether the event gets sent or not. An error leaves
    /// the history as it was: the same item may come again with a longer `out`.
    fn compress(
        &mut self,
        item: impl FnOnce(&mut [u8]) -> Result<usize, Error>,
        out: &mut [u8],
    ) -> Result<(usize, usize), Error>;
}

/// State of a counted stream as generated code uses it: [Counted] itself, or [Compressed] around it.
///
/// Generated `<name>_send` asks for the [CountedState::head], writes the event's data with
/// [CountedState::write_item] and calls [CountedState::unsent] when sending failed.
pub trait CountedState {
    /// The positions and sessions.
    fn counted(&mut self) -> &mut Counted;

    /// The host opened the stream, asking for the items as they are when `raw`: a new session, and the codec the
    /// events go through, if any.
    fn open_session(&mut self, session: u32, raw: bool) -> (Opened, Option<StreamCodec>) {
        let _ = raw;
        (self.counted().open(session), None)
    }

    /// The host resumes from `cursor` (see [Counted::resume]), `raw` as in [CountedState::open_session], and the codec the
    /// events go through, if any.
    fn resume_session(
        &mut self,
        cursor: StreamCursor,
        raw: bool,
    ) -> Result<(Opened, Option<StreamCodec>), ResumeError<()>> {
        let _ = raw;
        Ok((self.counted().resume(cursor)?, None))
    }

    /// The host closed the stream or the link went down, see [Counted::detach].
    fn detach(&mut self) {
        self.counted().detach();
    }

    /// State for a read on the stream.
    fn status(&mut self) -> StreamStatus {
        self.counted().status()
    }

    /// Head of the next event, see [Counted::head].
    fn head(&mut self, units: u64, t: Option<Second>) -> Option<StreamHead> {
        self.counted().head(units, t)
    }

    /// Write the event's data into `buf`: the item as `item` serializes it, or its compressed form. Returns the
    /// length written.
    fn write_item(
        &mut self,
        buf: &mut [u8],
        item: impl FnOnce(&mut [u8]) -> Result<usize, Error>,
    ) -> Result<usize, Error> {
        item(buf)
    }

    /// The event with `head` couldn't be sent, see [Counted::unsent].
    fn unsent(&mut self, head: &StreamHead) {
        self.counted().unsent(head);
    }
}

impl CountedState for Counted {
    fn counted(&mut self) -> &mut Counted {
        self
    }
}

/// A counted stream whose items go through `codec` (API-55), unless the host opened it `raw`: then events go as they
/// are. Big (the codec's history and tables): keep it in a `static` and build it in place, see
/// [Compressed::new].
pub struct Compressed<C> {
    /// Positions and sessions.
    pub stream: Counted,
    /// The codec, with its history.
    pub codec: C,
    /// The host didn't ask for `raw`: events go through the codec.
    on: bool,
    /// The next event starts the history over.
    restart: bool,
    /// Item bytes since the last restart.
    since_restart: u32,
    restart_every: u32,
}

impl<C: ItemCodec> Compressed<C> {
    /// A counted stream with no session yet that compresses with `codec` once a host opens it.
    pub const fn new(codec: C) -> Self {
        Compressed {
            stream: Counted::new(),
            codec,
            on: false,
            restart: true,
            since_restart: 0,
            restart_every: DEFAULT_RESTART_EVERY,
        }
    }

    /// Sets up a counted stream with no session yet in `slot` (a `StaticCell`'s `uninit()`), its codec set up in
    /// place by `codec`, e.g. `|c| ww_lz4::Encoder::init(c, 4096)`: a `static` built by [Compressed::new] keeps the
    /// codec's buffers as an initializer in flash (`.data`), one set up here takes RAM only.
    pub fn init(
        slot: &mut MaybeUninit<Self>,
        codec: impl FnOnce(&mut MaybeUninit<C>) -> &mut C,
    ) -> &mut Self {
        let p = slot.as_mut_ptr();
        // each field written once, through raw pointers: nothing of `slot` is read before it is set
        unsafe {
            (&raw mut (*p).stream).write(Counted::new());
            codec(&mut *(&raw mut (*p).codec).cast::<MaybeUninit<C>>());
            (&raw mut (*p).on).write(false);
            (&raw mut (*p).restart).write(true);
            (&raw mut (*p).since_restart).write(0);
            (&raw mut (*p).restart_every).write(DEFAULT_RESTART_EVERY);
            slot.assume_init_mut()
        }
    }

    /// Start the history over every `bytes` bytes of items ([DEFAULT_RESTART_EVERY] by default), so a loss on the
    /// link costs at most that much; 0 only at open, resume and after an unsent event.
    pub const fn restart_every(mut self, bytes: u32) -> Self {
        self.restart_every = bytes;
        self
    }

    /// The session's events go through the codec (the host didn't ask for `raw`).
    pub fn is_compressing(&self) -> bool {
        self.on
    }

    fn start(&mut self, raw: bool) -> Option<StreamCodec> {
        self.on = !raw;
        self.restart = true;
        (!raw).then(|| self.codec.codec())
    }
}

impl<C: ItemCodec> CountedState for Compressed<C> {
    fn counted(&mut self) -> &mut Counted {
        &mut self.stream
    }

    fn open_session(&mut self, session: u32, raw: bool) -> (Opened, Option<StreamCodec>) {
        let codec = self.start(raw);
        (self.stream.open(session), codec)
    }

    fn resume_session(
        &mut self,
        cursor: StreamCursor,
        raw: bool,
    ) -> Result<(Opened, Option<StreamCodec>), ResumeError<()>> {
        let opened = self.stream.resume(cursor)?;
        Ok((opened, self.start(raw)))
    }

    fn head(&mut self, units: u64, t: Option<Second>) -> Option<StreamHead> {
        let mut head = self.stream.head(units, t)?;
        if self.on
            && (self.restart
                || (self.restart_every > 0 && self.since_restart >= self.restart_every))
        {
            self.codec.restart();
            self.restart = false;
            self.since_restart = 0;
            head.ext.get_or_insert_with(HeadExt::default).codec_restart = true;
        }
        Some(head)
    }

    fn write_item(
        &mut self,
        buf: &mut [u8],
        item: impl FnOnce(&mut [u8]) -> Result<usize, Error>,
    ) -> Result<usize, Error> {
        if !self.on {
            return item(buf);
        }
        match self.codec.compress(item, buf) {
            Ok((item_len, len)) => {
                self.since_restart = self.since_restart.saturating_add(item_len as u32);
                Ok(len)
            }
            // the history is as it was: a sender with a growing buffer comes again with a longer one, any other says
            // `unsent`, which restarts
            Err(e) => Err(e),
        }
    }

    fn unsent(&mut self, head: &StreamHead) {
        self.stream.unsent(head);
        // the next event starts the history over and marks it again
        self.stream.clear_codec_restart();
        self.restart = true;
    }
}

/// LZ4 with the items before as history (`ww_lz4`), declared as [StreamCodec::Lz4].
#[cfg(any(feature = "lz4", test))]
impl<const HASH: usize, const BUF: usize> ItemCodec for ww_lz4::Encoder<HASH, BUF> {
    fn codec(&self) -> StreamCodec {
        StreamCodec::Lz4 {
            history: ww_si::Bytes::new(wire_weaver::shrink_wrap::UVlq32(Self::HISTORY as u32)),
        }
    }

    fn restart(&mut self) {
        self.reset();
    }

    fn compress(
        &mut self,
        item: impl FnOnce(&mut [u8]) -> Result<usize, Error>,
        out: &mut [u8],
    ) -> Result<(usize, usize), Error> {
        // the longest item whose worst case block still fits `out`
        let fits = out.len().saturating_sub(16) * 255 / 256;
        let want = fits.min(self.max_chunk());
        let input = self
            .input(want)
            .map_err(|_| Error::OutOfBoundsWriteRawSlice)?;
        let len = item(&mut input[..want])?;
        let n = ww_lz4::Encoder::compress(self, len, out)
            .map_err(|_| Error::OutOfBoundsWriteRawSlice)?;
        Ok((len, n))
    }
}
