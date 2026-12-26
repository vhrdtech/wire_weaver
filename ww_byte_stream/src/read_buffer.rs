//! The buffer both readers take their messages from.

use std::io;

use futures_util::io::{AsyncRead, AsyncReadExt};
use wire_weaver::grow::HighWater;

/// Bytes a read can take at least, so a batch of small messages comes in with one read.
const READ_AHEAD: usize = 16 * 1024;

/// Bytes read ahead of a stream. It grows when what was received fills it, never because a peer says that a long
/// message follows, and shrinks after long messages ([HighWater]).
pub(crate) struct ReadBuffer {
    buf: Vec<u8>,
    /// Unread bytes are `buf[start..end]`.
    start: usize,
    end: usize,
    /// The longest `buf` gets: a message of the longest length.
    len_max: usize,
    high: HighWater,
    /// What to shrink to before the next read.
    shrink_to: Option<usize>,
    /// Bytes read from the stream so far.
    received: u64,
}

impl ReadBuffer {
    /// For messages of up to `message_len_max` bytes, framing included, with `received` in it already.
    pub(crate) fn new(message_len_max: usize, received: &[u8]) -> Self {
        let len_max = message_len_max.max(received.len());
        let mut buf = vec![0; READ_AHEAD.min(len_max).max(received.len())];
        buf[..received.len()].copy_from_slice(received);
        ReadBuffer {
            len_max,
            buf,
            start: 0,
            end: received.len(),
            high: HighWater::default(),
            shrink_to: None,
            received: 0,
        }
    }

    /// Bytes read from the stream so far, those of a message still coming in included.
    pub(crate) fn received(&self) -> u64 {
        self.received
    }

    #[cfg(feature = "ws")]
    pub(crate) fn len_max(&self) -> usize {
        self.len_max
    }

    /// Where the unread bytes start in [bytes](Self::bytes).
    #[cfg(feature = "ws")]
    pub(crate) fn start(&self) -> usize {
        self.start
    }

    pub(crate) fn unread(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    /// The whole buffer: what was read before is still there until the next [fill](Self::fill).
    #[cfg(any(feature = "ws", test))]
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.buf
    }

    #[cfg(feature = "ws")]
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.buf
    }

    /// `len` unread bytes are used up: a message.
    pub(crate) fn advance(&mut self, len: usize) {
        self.start += len;
        if let Some(keep) = self.high.note(len, self.buf.len(), READ_AHEAD) {
            self.shrink_to = Some(keep);
        }
    }

    /// One read after the unread bytes, which move to the front when a message of `need` bytes doesn't fit where
    /// they are. Cancel-safe: what was read is in the buffer already.
    pub(crate) async fn fill<R: AsyncRead + Unpin>(
        &mut self,
        r: &mut R,
        need: usize,
    ) -> io::Result<()> {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        } else if self.buf.len() - self.start < need || self.end == self.buf.len() {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        if let Some(keep) = self.shrink_to.take()
            && self.end < keep
            && need <= keep
        {
            self.buf.truncate(keep);
            self.buf.shrink_to_fit();
        }
        if self.end == self.buf.len() {
            let len = (self.buf.len() * 2).min(self.len_max);
            self.buf.reserve_exact(len - self.buf.len());
            self.buf.resize(len, 0);
        }
        match r.read(&mut self.buf[self.end..]).await? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            n => {
                self.end += n;
                self.received += n as u64;
                Ok(())
            }
        }
    }
}

/// Empty `buf`, a writer's queue that is written out, and give its memory back after long messages.
pub(crate) fn written_out(buf: &mut Vec<u8>, high: &mut HighWater) {
    let keep = high.note(buf.len(), buf.capacity(), WRITE_AHEAD);
    buf.clear();
    if let Some(keep) = keep {
        buf.shrink_to(keep);
    }
}

/// What a writer's queue starts with.
pub(crate) const WRITE_AHEAD: usize = 4 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream that has `left` bytes more, as many as fit in each read.
    struct Zeros {
        left: usize,
    }

    impl AsyncRead for Zeros {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut [u8],
        ) -> std::task::Poll<io::Result<usize>> {
            let n = self.left.min(buf.len());
            self.left -= n;
            std::task::Poll::Ready(Ok(n))
        }
    }

    const MESSAGE: usize = 1 << 20;

    async fn read(buffer: &mut ReadBuffer, len: usize) {
        let mut r = Zeros { left: len };
        while buffer.unread().len() < len {
            buffer.fill(&mut r, len).await.expect("bytes are left");
        }
        buffer.advance(len);
    }

    /// A length alone allocates nothing: the buffer follows the bytes received.
    #[tokio::test]
    async fn grows_with_the_bytes_received() {
        let mut buffer = ReadBuffer::new(MESSAGE, &[]);
        let mut r = Zeros { left: 100 };
        buffer.fill(&mut r, MESSAGE).await.expect("100 bytes");
        assert_eq!(buffer.bytes().len(), READ_AHEAD);
        let mut r = Zeros { left: MESSAGE };
        while buffer.unread().len() < MESSAGE {
            buffer.fill(&mut r, MESSAGE).await.expect("bytes are left");
            assert!(buffer.bytes().len() <= (2 * buffer.unread().len()).max(READ_AHEAD));
        }
        assert_eq!(buffer.bytes().len(), MESSAGE, "never over the longest");
    }

    #[tokio::test]
    async fn shrinks_after_a_long_message_and_not_between_them() {
        let mut buffer = ReadBuffer::new(MESSAGE, &[]);
        for _ in 0..20 {
            read(&mut buffer, MESSAGE).await;
            for _ in 0..7 {
                read(&mut buffer, 10).await;
                assert_eq!(buffer.bytes().len(), MESSAGE);
            }
        }
        for _ in 0..40 {
            read(&mut buffer, 10).await;
        }
        assert_eq!(buffer.bytes().len(), READ_AHEAD);
    }

    #[test]
    fn a_queue_shrinks_after_a_long_message() {
        let (mut buf, mut high) = (Vec::with_capacity(WRITE_AHEAD), HighWater::default());
        buf.resize(MESSAGE, 0);
        written_out(&mut buf, &mut high);
        assert!(buf.capacity() >= MESSAGE, "kept for the next one");
        for _ in 0..40 {
            buf.push(1);
            written_out(&mut buf, &mut high);
        }
        assert!(buf.capacity() < 2 * WRITE_AHEAD, "{}", buf.capacity());
    }
}
