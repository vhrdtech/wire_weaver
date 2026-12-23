//! Which sequence number a request gets.

/// The largest number that takes one byte in a request.
const ONE_BYTE_MAX: u32 = 127;

/// Hands out sequence numbers: 1 to 127 in turn, which take one byte, larger ones only when these are in use.
///
/// Zero is never handed out: a request with it gets no answer.
#[derive(Clone, Debug)]
pub struct SeqNumbers {
    next: u32,
    next_large: u32,
    max: u32,
}

impl SeqNumbers {
    /// Numbers from 1 to `max`.
    pub const fn new(max: u32) -> Self {
        Self {
            next: 1,
            next_large: ONE_BYTE_MAX + 1,
            max,
        }
    }

    /// Goes on with the numbers of a link that another program started.
    #[must_use]
    pub fn starting_at(mut self, next: u32) -> Self {
        self.next = next.clamp(1, self.one_byte_max().max(1));
        self
    }

    /// The largest number handed out.
    pub const fn max(&self) -> u32 {
        self.max
    }

    /// The number the next search starts at.
    pub const fn next(&self) -> u32 {
        self.next
    }

    /// The next number that isn't in use, `None` when all are.
    pub fn take(&mut self, is_used: impl Fn(u32) -> bool) -> Option<u32> {
        for _ in 0..self.one_byte_max() {
            let seq = self.next;
            self.next = if seq >= self.one_byte_max() {
                1
            } else {
                seq + 1
            };
            if !is_used(seq) {
                return Some(seq);
            }
        }
        // the lowest one: it is the shortest
        (ONE_BYTE_MAX + 1..=self.max).find(|seq| !is_used(*seq))
    }

    /// The next number above 127, each in turn, so that one comes back as late as possible.
    ///
    /// For a table that couldn't remember which number to hold back ([Requests::forgot](crate::Requests::forgot)).
    pub fn take_large(&mut self, is_used: impl Fn(u32) -> bool) -> Option<u32> {
        let first = ONE_BYTE_MAX + 1;
        for _ in first..=self.max {
            let seq = self.next_large;
            self.next_large = if seq >= self.max { first } else { seq + 1 };
            if !is_used(seq) {
                return Some(seq);
            }
        }
        None
    }

    fn one_byte_max(&self) -> u32 {
        self.max.min(ONE_BYTE_MAX)
    }
}
