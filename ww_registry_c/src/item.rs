//! What the C side keeps of its items.

use core::cell::Cell;

use critical_section::Mutex;
use shrink_wrap::{BufReader, BufWriter, Error};
use ww_registry::{Limits, Refusal, Shape, Source};

use crate::choice::ChoiceVariable;
use crate::method::Function;
use crate::raw::Plain;
use crate::text::TextVariable;

/// An item of the C side in the caller's memory.
pub(crate) enum Item {
    Variable(Variable),
    Text(TextVariable),
    Choice(ChoiceVariable),
    Method(Function),
    MethodInInterrupt(Function),
}

/// The bits a variable had when it was last looked at, and how often they changed: C code writes it without telling.
pub(crate) struct Seen(Mutex<Cell<(u64, u16)>>);

impl Seen {
    pub const fn new() -> Self {
        Seen(Mutex::new(Cell::new((0, 0))))
    }

    /// The number of the revision, now that the variable has these `bits`.
    pub fn revision(&self, bits: u64) -> u16 {
        critical_section::with(|cs| {
            let (before, revision) = self.0.borrow(cs).get();
            let revision = revision.wrapping_add((bits != before).into());
            self.0.borrow(cs).set((bits, revision));
            revision
        })
    }
}

/// A C variable of a fixed size behind a property.
pub(crate) struct Variable {
    value: *mut u8,
    plain: Plain,
    shape: Shape,
    seen: Seen,
}

// SAFETY: `value` is only used in a critical section, the lock the header asks the firmware to share
unsafe impl Sync for Variable {}

impl Variable {
    /// A variable described as `shape`, which is stored as `plain`.
    ///
    /// # Safety
    ///
    /// `value` points to a variable of the type `plain` from now on, written elsewhere only under the critical section
    /// or in one access.
    pub unsafe fn new(value: *mut u8, plain: Plain, shape: Shape) -> Self {
        Variable {
            value,
            plain,
            shape,
            seen: Seen::new(),
        }
    }

    fn get(&self) -> u64 {
        // SAFETY: valid by the condition of `new`
        critical_section::with(|_| unsafe { self.plain.load(self.value) })
    }
}

impl Source for Variable {
    fn shape(&self) -> Shape {
        self.shape
    }

    fn limits(&self) -> Limits {
        Limits::None
    }

    fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        self.plain
            .write(self.get(), value)
            .map_err(|_: Error| Refusal::TooLong)
    }

    fn write(&self, value: &[u8], limits: &Limits) -> Result<(), Refusal> {
        let new = self
            .plain
            .read(&mut BufReader::new(value))
            .map_err(|_: Error| Refusal::Undecodable)?;
        if !self.plain.is_within(new, limits) {
            return Err(Refusal::Undecodable);
        }
        // SAFETY: valid by the condition of `new`
        critical_section::with(|_| unsafe { self.plain.store(self.value, new) });
        Ok(())
    }

    fn revision(&self) -> u16 {
        self.seen.revision(self.get())
    }
}
