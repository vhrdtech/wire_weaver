//! C variables and functions as items of a registry.

use core::cell::Cell;
use core::ffi::c_void;

use critical_section::Mutex;
use shrink_wrap::{BufReader, BufWriter};
use ww_registry::{Callee, Limits, Refusal, Shape, Source, Value};

use crate::app::WwCallback;

/// A type of C variables: its bits tell a change.
pub(crate) trait Plain: Value<Raw = Self> + Copy {
    fn bits(self) -> u32;
}

impl Plain for bool {
    fn bits(self) -> u32 {
        self.into()
    }
}

impl Plain for f32 {
    fn bits(self) -> u32 {
        self.to_bits()
    }
}

/// A C variable behind a property.
pub(crate) struct Variable<T> {
    value: *mut T,
    shape: Shape,
    /// The bits at the last [revision](Source::revision) and its number: C code writes the variable without telling.
    seen: Mutex<Cell<(u32, u16)>>,
}

// SAFETY: `value` is only used in a critical section, the lock the header asks the firmware to share
unsafe impl<T: Plain> Sync for Variable<T> {}

impl<T: Plain> Variable<T> {
    /// # Safety
    ///
    /// `value` points to a valid `T` from now on, written elsewhere only under the critical section or in one access.
    pub unsafe fn new(value: *mut T, shape: Shape) -> Self {
        Variable {
            value,
            shape,
            seen: Mutex::new(Cell::new((0, 0))),
        }
    }

    fn get(&self) -> T {
        // SAFETY: valid by the condition of `new`; volatile, as C code changes it at any time
        critical_section::with(|_| unsafe { self.value.read_volatile() })
    }
}

impl<T: Plain> Source for Variable<T> {
    fn shape(&self) -> Shape {
        self.shape
    }

    fn limits(&self) -> Limits {
        Limits::None
    }

    fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        T::write(&self.get(), value).map_err(|_: shrink_wrap::Error| Refusal::TooLong)
    }

    fn write(&self, value: &[u8], limits: &Limits) -> Result<(), Refusal> {
        let new = T::read(&mut BufReader::new(value))
            .map_err(|_: shrink_wrap::Error| Refusal::Undecodable)?;
        if !T::is_within(&new, limits) {
            return Err(Refusal::Undecodable);
        }
        // SAFETY: valid by the condition of `new`
        critical_section::with(|_| unsafe { self.value.write_volatile(new) });
        Ok(())
    }

    fn revision(&self) -> u16 {
        let bits = self.get().bits();
        critical_section::with(|cs| {
            let (before, revision) = self.seen.borrow(cs).get();
            let revision = revision.wrapping_add((bits != before).into());
            self.seen.borrow(cs).set((bits, revision));
            revision
        })
    }
}

/// A C function behind a method.
pub(crate) struct Function {
    pub run: WwCallback,
    pub context: *mut c_void,
}

// SAFETY: `context` is only handed back to the C function, which the header says where it runs
unsafe impl Sync for Function {}

impl Callee for Function {
    fn argument(&self, _at: usize) -> Option<Shape> {
        None
    }

    fn returns(&self) -> Option<Shape> {
        None
    }

    fn call(&self, _args: &[u8], _output: &mut BufWriter<'_>) -> Result<(), Refusal> {
        // SAFETY: `run` is a C function that takes the context it was registered with
        unsafe { (self.run)(self.context) };
        Ok(())
    }
}

/// An item of the C side in the caller's memory.
pub(crate) enum Item {
    Bool(Variable<bool>),
    F32(Variable<f32>),
    Method(Function),
    MethodInInterrupt(Function),
}
