//! Values shared between the firmware and its clients.

use core::cell::Cell as Unsync;

use critical_section::Mutex;
use shrink_wrap::{BufReader, BufWriter, Error};
use ww_device::mount::flat::Refusal;

use crate::range::Limits;
use crate::value::{Shape, Value};

/// A value in a `static` that the firmware and its clients share.
///
/// Reading and writing copies the value inside a critical section, so any context may do it: the main loop, an
/// interrupt, a method's callback. Two calls are two sections: for a sum use [update](Self::update).
///
/// ```
/// use ww_registry::{Cell, Celsius};
///
/// static SETPOINT: Cell<Celsius> = Cell::new(20.0);
///
/// SETPOINT.set(21.5);
/// assert_eq!(SETPOINT.get(), 21.5);
/// ```
pub struct Cell<T: Value> {
    value: Mutex<Unsync<(T::Raw, u16)>>,
}

impl<T: Value> Cell<T> {
    /// A cell holding `raw`, the plain number for a type with a unit.
    pub const fn new(raw: T::Raw) -> Self {
        Cell {
            value: Mutex::new(Unsync::new((raw, 0))),
        }
    }

    /// The value, as a plain number for a type with a unit.
    #[inline]
    pub fn get(&self) -> T::Raw {
        critical_section::with(|cs| self.value.borrow(cs).get().0)
    }

    /// Set the value. The firmware is not held to the range registered for clients: a client shows a value outside
    /// of it as an error.
    #[inline]
    pub fn set(&self, raw: T::Raw) {
        self.update(|_| raw);
    }

    /// Replace the value by `change` of it, in one critical section: keep `change` short.
    #[inline]
    pub fn update(&self, change: impl FnOnce(T::Raw) -> T::Raw) {
        critical_section::with(|cs| {
            let cell = self.value.borrow(cs);
            let (raw, revision) = cell.get();
            cell.set((change(raw), revision.wrapping_add(1)));
        });
    }

    /// The value in its type, `None` when the number set is outside the bounds of the type.
    pub fn get_typed(&self) -> Option<T> {
        T::from_raw(self.get())
    }

    /// Set the value from its type.
    pub fn set_typed(&self, value: T) {
        self.set(value.to_raw());
    }
}

/// The value behind a property, without its type. [Cell] is one; the C interface has its own, over a C variable.
pub trait Source: Sync {
    /// How clients see the type.
    fn shape(&self) -> Shape;

    /// The bounds of the type itself, [Limits::None] when it has none.
    fn limits(&self) -> Limits;

    /// Write the value as its type's own serializer does.
    ///
    /// # Errors
    ///
    /// [Refusal::TooLong] when it doesn't fit, or a refusal of the source's own.
    fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal>;

    /// Take a client's value when it is within `limits`; otherwise nothing changes.
    ///
    /// # Errors
    ///
    /// [Refusal::Undecodable] for bytes that are no value of the type or a value outside, or a refusal of the
    /// source's own.
    fn write(&self, value: &[u8], limits: &Limits) -> Result<(), Refusal>;

    /// A number that differs after a write, for observers. The server's poll asks for it when an update may be due.
    ///
    /// It wraps: after exactly 65,536 writes between two updates it is the same again, and observers get the value
    /// with the next write.
    fn revision(&self) -> u16;
}

impl<T: Value> Source for Cell<T> {
    fn shape(&self) -> Shape {
        T::SHAPE
    }

    fn limits(&self) -> Limits {
        T::limits()
    }

    fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        T::write(&self.get(), value).map_err(too_long)
    }

    fn write(&self, value: &[u8], limits: &Limits) -> Result<(), Refusal> {
        let raw = T::read(&mut BufReader::new(value)).map_err(undecodable)?;
        if !T::is_within(&raw, limits) {
            return Err(Refusal::Undecodable);
        }
        self.set(raw);
        Ok(())
    }

    fn revision(&self) -> u16 {
        critical_section::with(|cs| self.value.borrow(cs).get().1)
    }
}

/// The refusal of a value that doesn't fit the reply: the writer has no other error.
pub(crate) fn too_long(_: Error) -> Refusal {
    Refusal::TooLong
}

/// The refusal of bytes that are no value; the protocol has one error for all of them.
pub(crate) fn undecodable(_: Error) -> Refusal {
    Refusal::Undecodable
}
