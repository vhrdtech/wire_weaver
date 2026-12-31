//! Buffers of a host that start small and grow to the message that needs them ([GrowBuffer]), up to the link's
//! message limit, and give the memory back once messages are small again ([HighWater]).

use crate::shrink_wrap::Error as ShrinkWrapError;

/// The length a [GrowBuffer] starts with, unless its limit is lower.
pub const GROW_START_LEN: usize = 4 * 1024;

/// Uses a [HighWater] looks at before it says how much is worth keeping.
const WINDOW_USES: u8 = 16;

/// The longest use of a buffer in the last few uses: what is worth keeping of it. A run of long messages keeps its
/// buffer, one long message among small ones gives it back after at most twice 16 uses.
#[derive(Debug, Default)]
pub struct HighWater {
    longest: usize,
    uses: u8,
}

impl HighWater {
    /// Count a use of `len` bytes. Every 16 uses, returns the length to shrink to when a buffer of `now` bytes
    /// that started with `start` is at least twice as long as those uses needed.
    pub fn note(&mut self, len: usize, now: usize, start: usize) -> Option<usize> {
        self.longest = self.longest.max(len);
        self.uses += 1;
        if self.uses < WINDOW_USES {
            return None;
        }
        let keep = self.longest.next_power_of_two().max(start);
        *self = HighWater::default();
        (keep <= now / 2).then_some(keep)
    }
}

/// A buffer to build messages in: nothing until its first use, then [GROW_START_LEN] and twice as long whenever a
/// message doesn't fit, up to a limit. Long messages gone, it shrinks again ([HighWater]).
#[derive(Debug)]
pub struct GrowBuffer {
    bytes: Vec<u8>,
    len_max: usize,
    high: HighWater,
    /// The length to shrink to before the next use; the bytes of the last one are read until then.
    shrink_to: Option<usize>,
}

impl GrowBuffer {
    /// An empty buffer that never gets longer than `len_max`.
    pub const fn new(len_max: usize) -> Self {
        GrowBuffer {
            bytes: Vec::new(),
            len_max,
            high: HighWater {
                longest: 0,
                uses: 0,
            },
            shrink_to: None,
        }
    }

    /// The limit.
    pub const fn len_max(&self) -> usize {
        self.len_max
    }

    /// The whole buffer, at least `len` bytes long or as long as the limit lets it be. What was in it is lost.
    pub fn room(&mut self, len: usize) -> &mut [u8] {
        self.shrink();
        self.grow(len);
        self.note(len);
        &mut self.bytes
    }

    /// Run `ser`, which writes a message to the start of the buffer it is given and returns its length. When it
    /// runs out of room it is run again in a longer buffer, so only a message over the limit fails for its length.
    ///
    /// # Errors
    ///
    /// The error of `ser`.
    pub fn write(
        &mut self,
        mut ser: impl FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    ) -> Result<usize, ShrinkWrapError> {
        self.shrink();
        self.grow(0);
        loop {
            match ser(&mut self.bytes) {
                Ok(len) => {
                    self.note(len);
                    return Ok(len);
                }
                Err(e) if is_out_of_room(&e) && self.bytes.len() < self.len_max => {
                    self.grow(self.bytes.len() + 1);
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// What the last [write](Self::write) or the user of the last [room](Self::room) left in the buffer.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Count a use that needed nothing, so a buffer nobody uses gives its memory back too. What was in it may be
    /// lost.
    pub fn idle(&mut self) {
        self.note(0);
        self.shrink();
    }

    fn note(&mut self, len: usize) {
        let start = GROW_START_LEN.min(self.len_max);
        // a long use cancels a shrink that didn't happen yet
        self.shrink_to = self
            .high
            .note(len, self.bytes.len(), start)
            .or(self.shrink_to.filter(|keep| *keep >= len));
    }

    fn shrink(&mut self) {
        if let Some(len) = self.shrink_to.take() {
            self.bytes = vec![0; len.min(self.len_max)];
        }
    }

    /// At least `len` bytes and the start length, doubling, never over the limit.
    fn grow(&mut self, len: usize) {
        let now = self.bytes.len();
        if now >= len.max(1) || now >= self.len_max {
            return;
        }
        let len = len.max(now * 2).max(GROW_START_LEN).min(self.len_max);
        // the old bytes are not needed: freed first, never copied
        self.bytes = Vec::new();
        self.bytes = vec![0; len];
    }
}

/// The message `ser` writes to the start of the buffer it is given, in a buffer of its own. `ser` returns the
/// message's length and is run again in a longer buffer until the message fits.
///
/// # Errors
///
/// The error of `ser`.
pub fn written_bytes(
    ser: impl FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError>,
) -> Result<Vec<u8>, ShrinkWrapError> {
    let mut buf = GrowBuffer::new(isize::MAX.unsigned_abs());
    let len = buf.write(ser)?;
    buf.bytes.truncate(len);
    Ok(buf.bytes)
}

/// Whether `error` says that the buffer written to was too short, so a longer one may do.
pub fn is_out_of_room(error: &ShrinkWrapError) -> bool {
    use ShrinkWrapError as E;
    matches!(
        error,
        E::OutOfBoundsWriteBool
            | E::OutOfBoundsWriteU4
            | E::OutOfBoundsWriteU8
            | E::OutOfBoundsWriteRawSlice
            | E::OutOfBoundsWriteUN
            | E::OutOfBoundsRev
            | E::OutOfBoundsRevCompact
            | E::OutOfBoundsSplit
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(len: usize) -> impl FnMut(&mut [u8]) -> Result<usize, ShrinkWrapError> {
        move |buf| {
            buf.get_mut(..len)
                .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?
                .fill(7);
            Ok(len)
        }
    }

    #[test]
    fn grows_to_the_message_and_up_to_the_limit() {
        let mut buf = GrowBuffer::new(100_000);
        assert_eq!(buf.bytes().len(), 0, "nothing before the first use");
        assert_eq!(buf.write(fill(10)), Ok(10));
        assert_eq!(buf.bytes().len(), GROW_START_LEN);
        assert_eq!(buf.write(fill(9000)), Ok(9000));
        assert_eq!(buf.bytes().len(), 4 * GROW_START_LEN);
        assert!(buf.bytes()[..9000].iter().all(|b| *b == 7));
        assert_eq!(buf.write(fill(100_000)), Ok(100_000));
        assert_eq!(buf.bytes().len(), 100_000);
        assert_eq!(
            buf.write(fill(100_001)),
            Err(ShrinkWrapError::OutOfBoundsWriteRawSlice)
        );
        assert_eq!(buf.room(200_000).len(), 100_000);
    }

    #[test]
    fn a_limit_under_the_start_length_holds() {
        let mut buf = GrowBuffer::new(64);
        assert_eq!(buf.write(fill(64)), Ok(64));
        assert!(buf.write(fill(65)).is_err());
        assert_eq!(buf.bytes().len(), 64);
    }

    #[test]
    fn another_error_is_not_tried_again() {
        let mut runs = 0;
        let error = GrowBuffer::new(100_000).write(|_| {
            runs += 1;
            Err(ShrinkWrapError::MalformedUtf8)
        });
        assert_eq!((error, runs), (Err(ShrinkWrapError::MalformedUtf8), 1));
    }

    #[test]
    fn gives_the_memory_back_after_a_long_message() {
        let mut buf = GrowBuffer::new(1 << 24);
        buf.write(fill(1 << 20)).expect("fits");
        for _ in 0..2 * WINDOW_USES {
            buf.write(fill(10)).expect("fits");
        }
        assert_eq!(buf.bytes().len(), GROW_START_LEN);
        // also when nothing is written any more
        buf.write(fill(1 << 20)).expect("fits");
        for _ in 0..2 * WINDOW_USES {
            buf.idle();
        }
        assert_eq!(buf.bytes().len(), GROW_START_LEN);
    }

    #[test]
    fn a_run_of_long_messages_keeps_its_buffer() {
        let mut buf = GrowBuffer::new(1 << 24);
        for n in 0..200 {
            buf.write(fill(if n % 8 == 0 { 1 << 20 } else { 10 }))
                .expect("fits");
            assert_eq!(buf.bytes().len(), 1 << 20, "use {n}");
        }
    }
}
