//! A ring of records in a `static`, between a task and the loop: received items on their way to a task, or a sink's
//! items on their way out. A record is never split, so it is read and sent where it lies.
//!
//! One side writes ([Writer]) and one reads ([Reader]), each lent to one owner at a time, on any two priorities. The
//! bytes are copied outside of the critical sections.

use core::cell::{Cell, UnsafeCell};
use core::ops::Range;
use core::ptr;

use critical_section::Mutex;

use super::lend::{LendCell, Lent};

/// Bytes of a record in front of its content: the length.
pub(super) const RECORD_HEAD_LEN: usize = 2;

/// Where the records are. All zero is an empty ring, so that a `static` one is in `.bss`.
#[derive(Copy, Clone, Debug, Default)]
struct Marks {
    /// The oldest record.
    read: u16,
    /// Behind the newest one.
    write: u16,
    /// Where the records at the end of the bytes stop, when newer ones follow at the start; else 0.
    wrap: u16,
    count: u16,
    /// Changes when the reader starts anew: what was being written for the one before is dropped.
    epoch: u16,
}

impl Marks {
    /// Where a record of `total` bytes goes, and whether it is back at the start of the `capacity` bytes.
    fn place(&mut self, total: usize, capacity: usize) -> Option<(usize, bool)> {
        if self.count == 0 {
            (self.read, self.write, self.wrap) = (0, 0, 0);
        }
        let (read, write) = (usize::from(self.read), usize::from(self.write));
        if self.wrap != 0 {
            return (read - write >= total).then_some((write, false));
        }
        if capacity - write >= total {
            return Some((write, false));
        }
        (read >= total).then_some((0, true))
    }

    /// The free bytes: behind the newest record, then at the start. `true`: a record there comes after the wrap.
    fn free(&mut self, capacity: usize) -> [(Range<usize>, bool); 2] {
        if self.count == 0 {
            (self.read, self.write, self.wrap) = (0, 0, 0);
        }
        let (read, write) = (usize::from(self.read), usize::from(self.write));
        if self.wrap != 0 {
            [(write..read, false), (0..0, true)]
        } else {
            [(write..capacity, false), (0..read, true)]
        }
    }

    /// The reader comes to the start when it is through with the end.
    fn follow_wrap(&mut self) {
        if self.wrap != 0 && self.read == self.wrap {
            (self.read, self.wrap) = (0, 0);
        }
    }
}

/// Records in `B`, an array of bytes; `[u8]` where its length doesn't matter.
pub(super) struct RecordRing<B: ?Sized = [u8]> {
    marks: Mutex<Cell<Marks>>,
    writer: LendCell<()>,
    reader: LendCell<()>,
    bytes: UnsafeCell<B>,
}

// SAFETY: `bytes` is reached only through the one `Writer` and the one `Reader`. The writer touches free bytes, the
// reader those of records; `marks`, changed in critical sections, hands a record from the first to the second and
// back, which orders their accesses.
unsafe impl<B: ?Sized + Send> Sync for RecordRing<B> {}

impl<const N: usize> RecordRing<[u8; N]> {
    pub(super) const fn new() -> Self {
        const { assert!(N <= u16::MAX as usize, "a ring is shorter than 64 KB") };
        Self {
            marks: Mutex::new(Cell::new(Marks {
                read: 0,
                write: 0,
                wrap: 0,
                count: 0,
                epoch: 0,
            })),
            writer: LendCell::new(()),
            reader: LendCell::new(()),
            bytes: UnsafeCell::new([0; N]),
        }
    }
}

/// What became of a record to write.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Pushed {
    Stored,
    /// There is no room until the reader took more.
    Full,
    /// It is longer than the whole ring.
    TooLong,
    /// The reader it was for is gone, see [Reader::restart].
    Stale,
}

impl RecordRing {
    fn with<R>(&self, f: impl FnOnce(&mut Marks) -> R) -> R {
        critical_section::with(|cs| {
            let cell = self.marks.borrow(cs);
            let mut marks = cell.get();
            let result = f(&mut marks);
            cell.set(marks);
            result
        })
    }

    /// The number of bytes.
    pub(super) fn capacity(&self) -> usize {
        self.bytes.get().len()
    }

    /// Bytes of the longest record that fits now; another one can have less room beside it.
    pub(super) fn room(&self) -> usize {
        let capacity = self.capacity();
        self.with(|marks| {
            let (read, write) = (usize::from(marks.read), usize::from(marks.write));
            let free = if marks.count == 0 {
                capacity
            } else if marks.wrap != 0 {
                read - write
            } else {
                read.max(capacity - write)
            };
            free.saturating_sub(RECORD_HEAD_LEN)
        })
    }

    /// How many records there are.
    pub(super) fn len(&self) -> usize {
        self.with(|marks| marks.count.into())
    }

    /// The current epoch, for [Writer::push].
    pub(super) fn epoch(&self) -> u16 {
        self.with(|marks| marks.epoch)
    }

    /// The writing side, `None` while somebody has it.
    pub(super) fn writer(&self) -> Option<Writer<'_>> {
        let role = self.writer.lend()?;
        Some(Writer {
            ring: self,
            _role: role,
        })
    }

    /// The reading side, `None` while somebody has it.
    pub(super) fn reader(&self) -> Option<Reader<'_>> {
        let role = self.reader.lend()?;
        Some(Reader {
            ring: self,
            _role: role,
        })
    }

    /// Where the bytes of `range` are, `None` past the end.
    fn at(&self, range: &Range<usize>) -> Option<*mut u8> {
        let bytes = self.bytes.get();
        let is_inside = range.start <= range.end && range.end <= bytes.len();
        // SAFETY: the start is inside of the allocation, or one past its end.
        is_inside.then(|| unsafe { bytes.cast::<u8>().add(range.start) })
    }
}

/// The side of a [RecordRing] that adds records.
pub(super) struct Writer<'r> {
    ring: &'r RecordRing,
    _role: Lent<'r, ()>,
}

impl Writer<'_> {
    /// Adds a record made of `parts`, for the reader of `epoch`.
    pub(super) fn push(&mut self, epoch: u16, parts: &[&[u8]]) -> Pushed {
        let ring = self.ring;
        let capacity = ring.capacity();
        let len: usize = parts.iter().map(|part| part.len()).sum();
        let total = RECORD_HEAD_LEN + len;
        let Some(head) = u16::try_from(len).ok().filter(|_| total <= capacity) else {
            return Pushed::TooLong;
        };
        let place = ring.with(|marks| {
            if marks.epoch != epoch {
                return Err(Pushed::Stale);
            }
            marks.place(total, capacity).ok_or(Pushed::Full)
        });
        let (at, is_wrapped) = match place {
            Ok(place) => place,
            Err(pushed) => return pushed,
        };
        let mut to = at;
        for part in [&head.to_le_bytes()[..]].iter().chain(parts) {
            let range = to..to + part.len();
            let Some(place) = ring.at(&range) else {
                return Pushed::TooLong;
            };
            // SAFETY: `at` checked the range. `Marks::place` found it free: no record is there, so the reader has no
            // reference to it, and this is the only writer. `part` is a reference, so it isn't in these bytes.
            unsafe { ptr::copy_nonoverlapping(part.as_ptr(), place, part.len()) };
            to = range.end;
        }
        self.commit(epoch, to, is_wrapped)
    }

    /// Adds a record that `write` puts into the free bytes; it says how long it is, or `None` when it doesn't fit.
    pub(super) fn push_with(
        &mut self,
        epoch: u16,
        write: &mut dyn FnMut(&mut [u8]) -> Option<usize>,
    ) -> Pushed {
        let ring = self.ring;
        let capacity = ring.capacity();
        let free = ring
            .with(|marks| (marks.epoch == epoch).then(|| (marks.count == 0, marks.free(capacity))));
        let Some((is_empty, areas)) = free else {
            return Pushed::Stale;
        };
        for (area, is_wrapped) in areas {
            let content = area.start + RECORD_HEAD_LEN;
            if content > area.end {
                continue;
            }
            let Some(at) = ring.at(&area) else {
                continue;
            };
            // SAFETY: `at` checked the range. `Marks::free` found it free: no record is there, so the reader has no
            // reference to it, and this is the only writer. The bytes are initialized since `RecordRing::new`.
            let bytes = unsafe { core::slice::from_raw_parts_mut(at, area.len()) };
            let (head, rest) = bytes.split_at_mut(RECORD_HEAD_LEN);
            let Some(len) = write(rest).filter(|len| *len <= rest.len()) else {
                continue;
            };
            let Ok(len_head) = u16::try_from(len) else {
                continue;
            };
            head.copy_from_slice(&len_head.to_le_bytes());
            return self.commit(epoch, content + len, is_wrapped);
        }
        if is_empty {
            Pushed::TooLong
        } else {
            Pushed::Full
        }
    }

    /// Hands the record that ends at `to` to the reader of `epoch`.
    fn commit(&self, epoch: u16, to: usize, is_wrapped: bool) -> Pushed {
        self.ring.with(|marks| {
            if marks.epoch != epoch {
                return Pushed::Stale;
            }
            if is_wrapped {
                marks.wrap = marks.write;
            }
            // a ring is shorter than 64 KB: [RecordRing::new]
            marks.write = u16::try_from(to).unwrap_or(u16::MAX);
            marks.count += 1;
            marks.follow_wrap();
            Pushed::Stored
        })
    }
}

/// The side of a [RecordRing] that takes records, the oldest first.
pub(super) struct Reader<'r> {
    ring: &'r RecordRing,
    _role: Lent<'r, ()>,
}

impl Reader<'_> {
    /// Where the content of the record `nth` after the oldest one is.
    fn range(&self, nth: usize) -> Option<Range<usize>> {
        let marks = self.ring.with(|marks| *marks);
        if nth >= marks.count.into() {
            return None;
        }
        let (mut at, wrap) = (usize::from(marks.read), usize::from(marks.wrap));
        let mut left = nth;
        loop {
            if wrap != 0 && at == wrap {
                at = 0;
            }
            let content = at + RECORD_HEAD_LEN;
            let head = self.ring.at(&(at..content))?;
            // SAFETY: `at` checked the range, and a record starts there: its writer is done with it, and its bytes
            // change only through `&mut self`.
            let len = unsafe { head.cast::<[u8; RECORD_HEAD_LEN]>().read() };
            let range = content..content + usize::from(u16::from_le_bytes(len));
            if left == 0 {
                return Some(range);
            }
            left -= 1;
            at = range.end;
        }
    }

    /// The content of the record `nth` after the oldest one.
    pub(super) fn record(&self, nth: usize) -> Option<&[u8]> {
        let range = self.range(nth)?;
        let at = self.ring.at(&range)?;
        // SAFETY: `at` checked the range. It is that of a record, which the writer doesn't touch until it is popped,
        // and that takes `&mut self`.
        Some(unsafe { core::slice::from_raw_parts(at, range.len()) })
    }

    /// [record](Self::record), to change it: a sink writes the head of its message there.
    pub(super) fn record_mut(&mut self, nth: usize) -> Option<&mut [u8]> {
        let range = self.range(nth)?;
        let at = self.ring.at(&range)?;
        // SAFETY: as in `record`; `&mut self` of the only reader makes it the only reference.
        Some(unsafe { core::slice::from_raw_parts_mut(at, range.len()) })
    }

    /// Drops the oldest record.
    pub(super) fn pop(&mut self) {
        let Some(range) = self.range(0) else {
            return;
        };
        self.ring.with(|marks| {
            marks.follow_wrap();
            marks.read = u16::try_from(range.end).unwrap_or(u16::MAX);
            marks.count -= 1;
            marks.follow_wrap();
        });
    }

    /// Drops every record, also one that is being written, and gives the epoch of the next ones.
    pub(super) fn restart(&mut self) -> u16 {
        self.ring.with(|marks| {
            marks.read = marks.write;
            marks.wrap = 0;
            marks.count = 0;
            marks.epoch = marks.epoch.wrapping_add(1);
            marks.epoch
        })
    }
}

#[cfg(test)]
mod tests;
