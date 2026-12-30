//! Numbers and `bool` variables as properties, and what is said about an item after it.

use core::ffi::c_char;

use ww_registry::{Limits, Millis, SetupErrorKind};

use crate::app::{WwApp, text, with};
use crate::error::WW_NULL;
use crate::item::{Item, Variable};
use crate::raw::{CType, Ends};
use crate::units;

/// Register the variable at `value`.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `name` is null or a string ending with 0 that stays as it is. `value`
/// is null or a variable that stays, written elsewhere under the lock or in one access. `unit` is null or a string
/// ending with 0.
unsafe fn property<T: CType>(
    app: *mut WwApp,
    name: *const c_char,
    value: *mut T,
    unit: *const c_char,
) -> u8 {
    if value.is_null() {
        return WW_NULL;
    }
    // SAFETY: by this function's own conditions
    unsafe {
        let name = match text(name) {
            Ok(name) => name,
            Err(code) => return code,
        };
        let unit = match text(unit) {
            Ok(unit) => unit,
            Err(WW_NULL) => "",
            Err(code) => return code,
        };
        with(app, |inner| {
            inner.add_with(name, |_| {
                let shape = units::shape(T::PLAIN, unit).ok_or(SetupErrorKind::UnknownUnit)?;
                let variable = Variable::new(value.cast(), T::PLAIN, shape);
                Ok(Item::Variable(variable))
            })
        })
    }
}

/// A `bool` clients read and write.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `name` is null or a string ending with 0 that stays as it is. `value`
/// is null or a variable that stays, written elsewhere under the lock or in one access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_property_bool(
    app: *mut WwApp,
    name: *const c_char,
    value: *mut bool,
) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe { property(app, name, value, core::ptr::null()) }
}

macro_rules! numbers {
    ($(fn $name:ident($ty:ty);)*) => {$(
        /// A number clients read and write.
        ///
        /// # Safety
        ///
        /// As for [ww_property_bool]; `unit` is null or a string ending with 0.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            app: *mut WwApp,
            name: *const c_char,
            value: *mut $ty,
            unit: *const c_char,
        ) -> u8 {
            // SAFETY: by this function's own conditions
            unsafe { property(app, name, value, unit) }
        }
    )*};
}

numbers! {
    fn ww_property_u8(u8);
    fn ww_property_u16(u16);
    fn ww_property_u32(u32);
    fn ww_property_u64(u64);
    fn ww_property_i8(i8);
    fn ww_property_i16(i16);
    fn ww_property_i32(i32);
    fn ww_property_i64(i64);
    fn ww_property_f32(f32);
    fn ww_property_f64(f64);
}

/// A line of text about the item registered last.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `doc` is null or a string ending with 0 that stays as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_doc(app: *mut WwApp, doc: *const c_char) -> u8 {
    // SAFETY: by this function's own conditions
    unsafe {
        match text(doc) {
            Ok(doc) => with(app, |inner| inner.last(|item| _ = item.doc(doc))),
            Err(code) => code,
        }
    }
}

/// Clients can't write the item registered last.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_read_only(app: *mut WwApp) -> u8 {
    // SAFETY: by this function's own condition
    unsafe { with(app, |inner| inner.last(|item| _ = item.read_only())) }
}

/// The least time between two batches of the stream registered last.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_batched(app: *mut WwApp, interval_ms: u16) -> u8 {
    let interval = Millis::new(interval_ms);
    // SAFETY: by this function's own condition
    unsafe { with(app, |inner| inner.last(|item| _ = item.batched(interval))) }
}

/// Limit the number registered last to `ends`.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new).
unsafe fn range(app: *mut WwApp, ends: Ends) -> u8 {
    // SAFETY: by this function's own condition
    unsafe {
        with(app, |inner| {
            // what is no number has no range
            let limits = inner
                .last_number()
                .map_or(Limits::Invalid, |base| ends.limits(base));
            inner.last(|mut item| match limits {
                Limits::Invalid => item.fail(SetupErrorKind::BadRange),
                limits => _ = item.limits(limits),
            })
        })
    }
}

macro_rules! ranges {
    ($(fn $name:ident($ty:ty, $ends:ident);)*) => {$(
        /// The values clients may write to the number registered last, the ends included.
        ///
        /// # Safety
        ///
        /// `app` is null or from [ww_new](crate::ww_new).
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(app: *mut WwApp, min: $ty, max: $ty) -> u8 {
            // SAFETY: by this function's own condition
            unsafe { range(app, Ends::$ends(min, max)) }
        }
    )*};
}

ranges! {
    fn ww_range_f32(f32, F32);
    fn ww_range_f64(f64, F64);
    fn ww_range_i64(i64, I64);
    fn ww_range_u64(u64, U64);
}
