//! Which sequence number a request gets.

/// The largest number that takes one byte in a request.
const ONE_BYTE_MAX: u32 = 127;

/// Hands out sequence numbers: 1 to 127 in turn, which take one byte, larger ones only when these are in use.
///
/// Zero is never handed out: a request with it gets no answer. The largest number comes with every call, since a link
/// says it in its setup.
#[derive(Clone, Debug, Default)]
pub struct SeqNumbers {
    /// The last one of one byte, zero before the first.
    last: u32,
    /// The last one from [Self::take_large], zero before the first.
    last_large: u32,
}

impl SeqNumbers {
    /// Numbers from 1.
    pub const fn new() -> Self {
        Self::starting_at(1)
    }

    /// Goes on with the numbers of a link that another program started.
    pub const fn starting_at(next: u32) -> Self {
        Self {
            last: next.saturating_sub(1),
            last_large: 0,
        }
    }

    /// The number the next search starts at.
    pub fn next(&self, max: u32) -> u32 {
        if self.last < max.min(ONE_BYTE_MAX) {
            self.last + 1
        } else {
            1
        }
    }

    /// The next number up to `max` that isn't in use, `None` when all are.
    pub fn take(&mut self, max: u32, is_used: impl Fn(u32) -> bool) -> Option<u32> {
        for _ in 0..max.min(ONE_BYTE_MAX) {
            self.last = self.next(max);
            if !is_used(self.last) {
                return Some(self.last);
            }
        }
        // the lowest one: it is the shortest
        (ONE_BYTE_MAX + 1..=max).find(|seq| !is_used(*seq))
    }

    /// The next number above 127, each in turn, so that one comes back as late as possible.
    ///
    /// For a table that couldn't remember which number to hold back ([Requests::forgot](crate::Requests::forgot)).
    pub fn take_large(&mut self, max: u32, is_used: impl Fn(u32) -> bool) -> Option<u32> {
        for _ in ONE_BYTE_MAX..max {
            let last = self.last_large.max(ONE_BYTE_MAX);
            self.last_large = if last < max { last } else { ONE_BYTE_MAX } + 1;
            if !is_used(self.last_large) {
                return Some(self.last_large);
            }
        }
        None
    }
}
