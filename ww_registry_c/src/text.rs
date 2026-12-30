//! Texts of C: an array of `char` that ends with 0.

use core::ffi::c_char;

use shrink_wrap::{BufReader, BufWriter, Error};
use ww_error::Detail;
use ww_registry::{CommonError, Limits, Refusal, Shape, Source};

use crate::app::{WwApp, text, with};
use crate::error::{WW_BAD_LENGTH, WW_NULL, WW_OK};
use crate::item::{Item, Seen};

/// Bytes of the longest array of a text: with its 0 it fits a request, `WW_TEXT_SIZE_MAX` of the header.
pub const WW_TEXT_SIZE_MAX: usize = 200;

/// The shape of a text in an array of `size` bytes, `None` for an array that is no text's.
pub(crate) fn shape(size: usize) -> Option<Shape> {
    if size > WW_TEXT_SIZE_MAX {
        return None;
    }
    let len_max = u32::try_from(size.checked_sub(1)?).ok()?;
    (len_max > 0).then_some(Shape::Text(len_max))
}

/// The bytes before the first 0.
pub(crate) fn until_nul(array: &[u8]) -> &[u8] {
    let len = array.iter().position(|byte| *byte == 0);
    array
        .get(..len.unwrap_or(array.len()))
        .unwrap_or_default()
}

/// The text in `bytes`. A character cut at the end, as `snprintf` does, is left out; `None` when it is not UTF-8.
fn as_text(bytes: &[u8]) -> Option<&str> {
    match core::str::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(e) if e.error_len().is_none() => {
            let whole = bytes.get(..e.valid_up_to())?;
            core::str::from_utf8(whole).ok()
        }
        Err(_) => None,
    }
}

/// An array of `char` behind a property.
pub(crate) struct TextVariable {
    value: *mut u8,
    size: usize,
    seen: Seen,
}

// SAFETY: `value` is only used in a critical section, the lock the header asks the firmware to share
unsafe impl Sync for TextVariable {}

impl TextVariable {
    /// Run `with` on the text up to its 0, in a critical section.
    fn with<R>(&self, with: impl FnOnce(&[u8]) -> R) -> R {
        critical_section::with(|_| {
            // SAFETY: an array of this size that stays and is written under the lock only, by the condition of
            // `ww_property_text`; the reference ends with the critical section
            let array = unsafe { core::slice::from_raw_parts(self.value, self.size) };
            // the last byte is the 0's, also when the firmware forgot it
            let (_, array) = array.split_last().unwrap_or((&0, &[]));
            with(until_nul(array))
        })
    }
}

impl Source for TextVariable {
    fn shape(&self) -> Shape {
        shape(self.size).unwrap_or(Shape::Text(0))
    }

    fn limits(&self) -> Limits {
        Limits::None
    }

    fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        self.with(|bytes| match as_text(bytes) {
            Some(text) => value.write_str(text).map_err(|_: Error| Refusal::TooLong),
            None => {
                let reason = Detail::text("the firmware's text is not UTF-8");
                Err(Refusal::Common(CommonError::WrongState { reason }))
            }
        })
    }

    fn write(&self, value: &[u8], _limits: &Limits) -> Result<(), Refusal> {
        let new = BufReader::new(value)
            .read_str()
            .map_err(|_: Error| Refusal::Undecodable)?;
        // a 0 inside would cut the text in C
        if new.len() >= self.size || new.bytes().any(|byte| byte == 0) {
            return Err(Refusal::Undecodable);
        }
        critical_section::with(|_| {
            // SAFETY: the text and its 0 are at most as long as the array, which only the lock's holder uses
            unsafe {
                self.value
                    .copy_from_nonoverlapping(new.as_ptr(), new.len());
                self.value.add(new.len()).write(0);
            }
        });
        Ok(())
    }

    fn revision(&self) -> u16 {
        // FNV-1a: two texts of one hash one after another would be a missed change, 1 in 2^64
        let hash = self.with(|bytes| {
            bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
            })
        });
        self.seen.revision(hash)
    }
}

/// An array of `char` with a text that clients read and write.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `name` is null or a string ending with 0 that stays as it is.
/// `value` is null or an array of `size` bytes that stays, read and written elsewhere under the lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_property_text(
    app: *mut WwApp,
    name: *const c_char,
    value: *mut c_char,
    size: usize,
) -> u8 {
    if value.is_null() {
        return WW_NULL;
    }
    if shape(size).is_none() {
        return WW_BAD_LENGTH;
    }
    // SAFETY: by this function's own conditions
    unsafe {
        let name = match text(name) {
            Ok(name) => name,
            Err(code) => return code,
        };
        let item = Item::Text(TextVariable {
            value: value.cast(),
            size,
            seen: Seen::new(),
        });
        with(app, |inner| inner.add(name, item))
    }
}

/// Copy `text` with a 0 behind it to the array at `to`; an error when it doesn't fit.
///
/// # Safety
///
/// `to` is null or an array of `size` bytes that nothing else uses during the call.
pub(crate) unsafe fn copy_out(text: &str, to: *mut c_char, size: usize) -> u8 {
    if to.is_null() {
        return WW_NULL;
    }
    if text.len() >= size {
        return WW_BAD_LENGTH;
    }
    let to = to.cast::<u8>();
    // SAFETY: the text and its 0 fit, by the check above and this function's own condition
    unsafe {
        to.copy_from_nonoverlapping(text.as_ptr(), text.len());
        to.add(text.len()).write(0);
    }
    WW_OK
}
