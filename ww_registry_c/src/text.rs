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
    array.get(..len.unwrap_or(array.len())).unwrap_or_default()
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
    /// The text up to its 0, copied into `copy` in a critical section, which does nothing but that: checks, hashes and
    /// the wire work on the copy.
    fn copied<'c>(&self, copy: &'c mut [u8; WW_TEXT_SIZE_MAX]) -> &'c [u8] {
        // the last byte is the 0's, also when the firmware forgot it
        let len = self.size.saturating_sub(1).min(copy.len());
        let to = copy.as_mut_ptr();
        // SAFETY: `len` bytes are in the array, which stays and is written under the lock only by the condition of
        // `ww_property_text`, and in the copy, which is the caller's own
        critical_section::with(|_| unsafe { to.copy_from_nonoverlapping(self.value, len) });
        until_nul(copy.get(..len).unwrap_or_default())
    }
}

/// The 32-bit FNV-1a of `bytes`: a small core has no 64-bit multiplication, and this runs in every poll while the text
/// is observed. Two texts of one length that differ in a single byte never have the same hash.
fn hash(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

impl Source for TextVariable {
    fn shape(&self) -> Shape {
        shape(self.size).unwrap_or(Shape::Text(0))
    }

    fn limits(&self) -> Limits {
        Limits::None
    }

    fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        let mut copy = [0; WW_TEXT_SIZE_MAX];
        match as_text(self.copied(&mut copy)) {
            Some(text) => value.write_str(text).map_err(|_: Error| Refusal::TooLong),
            None => {
                let reason = Detail::text("the firmware's text is not UTF-8");
                Err(Refusal::Common(CommonError::WrongState { reason }))
            }
        }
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
                self.value.copy_from_nonoverlapping(new.as_ptr(), new.len());
                self.value.add(new.len()).write(0);
            }
        });
        Ok(())
    }

    fn revision(&self) -> u16 {
        // a new text with the hash of the one before it is a missed change, about 1 in 4 billion: observers then show
        // the old one until the next change, and a read gives the new one
        let mut copy = [0; WW_TEXT_SIZE_MAX];
        self.seen.revision(hash(self.copied(&mut copy)).into())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Memory;

    /// The published values of the 32-bit FNV-1a.
    #[test]
    fn the_hash_is_fnv_1a() {
        let hashes = [b"".as_slice(), b"a", b"foobar"].map(hash);
        assert_eq!(hashes, [0x811c_9dc5, 0xe40c_292c, 0xbf9c_f968]);
    }

    /// The longest array, without a 0 at first: each change of the text is a new revision, one behind its 0 is none.
    #[test]
    fn a_changed_text_is_a_new_revision() {
        static ARRAY: Memory<{ WW_TEXT_SIZE_MAX / 8 }> = Memory::new();
        let value = ARRAY.take().as_mut_ptr().cast::<u8>();
        let text = TextVariable {
            value,
            size: WW_TEXT_SIZE_MAX,
            seen: Seen::new(),
        };
        // SAFETY: inside the array of this test, which one thread uses
        let set = |at: usize, byte: u8| unsafe { value.add(at).write(byte) };
        (0..WW_TEXT_SIZE_MAX).for_each(|at| set(at, b'x'));
        let mut copy = [0; WW_TEXT_SIZE_MAX];
        assert_eq!(text.copied(&mut copy), [b'x'; WW_TEXT_SIZE_MAX - 1]);

        let first = text.revision();
        assert_eq!(text.revision(), first);
        set(WW_TEXT_SIZE_MAX - 2, b'y');
        let second = text.revision();
        assert_ne!(second, first);
        set(3, 0);
        let third = text.revision();
        assert_ne!(third, second);
        set(5, b'z');
        assert_eq!(text.revision(), third);
        assert_eq!(text.copied(&mut copy), b"xxx");
    }
}
