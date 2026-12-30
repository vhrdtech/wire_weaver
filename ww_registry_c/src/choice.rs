//! Enums of C: a `uint8_t` with a name for each value.

use core::ffi::c_char;

use shrink_wrap::{BufReader, BufWriter, Error};
use ww_error::Detail;
use ww_registry::{ChoiceDef, CommonError, Limits, Refusal, SetupErrorKind, Shape, Source};

use crate::app::{WwApp, text, with};
use crate::error::WW_NULL;
use crate::item::{Item, Seen};
use crate::raw::{CType as _, Plain};
use crate::room::{Room, fill};

/// Bytes of the longest name of an enum and of its values.
const CHOICE_NAME_LEN_MAX: usize = 32;

/// Names that take the room of one item, `WW_ITEMS_CHOICE` of the header.
pub(crate) const NAMES_PER_ITEM: usize = 4;

/// Read `Off, Heat, Hold` into an enum named `name`, in the caller's memory.
pub(crate) fn definition(
    room: &mut Room,
    name: &'static str,
    names: &'static str,
) -> Result<&'static ChoiceDef, SetupErrorKind> {
    let all = || names.split(',').map(str::trim);
    let is_distinct = all()
        .enumerate()
        .all(|(at, name)| !all().take(at).any(|other| other == name));
    // a value is a `uint8_t`
    let count = all().count();
    if !is_name(name) || !all().all(is_name) || !is_distinct || count > 256 {
        return Err(SetupErrorKind::BadName);
    }
    let full = SetupErrorKind::TableFull;
    let place = room.places::<ChoiceDef, 1>(1).ok_or(full)?;
    let list = room
        .places::<&'static str, NAMES_PER_ITEM>(count.div_ceil(NAMES_PER_ITEM))
        .ok_or(full)?;
    let variants: &'static [&'static str] = fill(list, all()).ok_or(full)?;
    let def = ChoiceDef { name, variants };
    let def: &'static [ChoiceDef] = fill(place, core::iter::once(def)).ok_or(full)?;
    def.first().ok_or(full)
}

/// Whether `name` names a type or a value of Rust and of Python, as `Mode` and `Heat` do.
fn is_name(name: &str) -> bool {
    name.len() <= CHOICE_NAME_LEN_MAX
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Read a value of `def`.
pub(crate) fn read(def: &ChoiceDef, rd: &mut BufReader<'_>) -> Result<u8, Error> {
    let number = rd.read_unib32()?;
    match u8::try_from(number) {
        Ok(value) if usize::from(value) < def.variants.len() => Ok(value),
        _ => Err(Error::EnumFutureVersionOrMalformedData),
    }
}

/// Whether `value` has a name.
pub(crate) fn is_value(def: &ChoiceDef, value: u8) -> bool {
    usize::from(value) < def.variants.len()
}

/// A `uint8_t` with named values behind a property.
pub(crate) struct ChoiceVariable {
    value: *mut u8,
    def: &'static ChoiceDef,
    seen: Seen,
}

// SAFETY: `value` is only used in a critical section, the lock the header asks the firmware to share
unsafe impl Sync for ChoiceVariable {}

impl ChoiceVariable {
    fn get(&self) -> u8 {
        // SAFETY: a byte that stays, by the condition of `ww_property_choice`, and any byte is a value
        let bits = critical_section::with(|_| unsafe { Plain::BYTE.load(self.value) });
        u8::from_bits(bits)
    }
}

impl Source for ChoiceVariable {
    fn shape(&self) -> Shape {
        Shape::Choice(self.def)
    }

    fn limits(&self) -> Limits {
        Limits::None
    }

    fn read(&self, value: &mut BufWriter<'_>) -> Result<(), Refusal> {
        let number = self.get();
        if !is_value(self.def, number) {
            let reason = Detail::text("the firmware holds a value without a name");
            return Err(Refusal::Common(CommonError::WrongState { reason }));
        }
        value
            .write_unib32(number.into())
            .map_err(|_: Error| Refusal::TooLong)
    }

    fn write(&self, value: &[u8], _limits: &Limits) -> Result<(), Refusal> {
        let new = read(self.def, &mut BufReader::new(value))
            .map_err(|_: Error| Refusal::Undecodable)?;
        // SAFETY: as in `get`
        critical_section::with(|_| unsafe { Plain::BYTE.store(self.value, new.into()) });
        Ok(())
    }

    fn revision(&self) -> u16 {
        self.seen.revision(self.get().into())
    }
}

/// A `uint8_t` with a name for each of its values, that clients read and write.
///
/// # Safety
///
/// `app` is null or from [ww_new](crate::ww_new). `name`, `type_name` and `names` are null or strings ending with 0
/// that stay as they are. `value` is null or a variable that stays, written elsewhere under the lock or in one access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ww_property_choice(
    app: *mut WwApp,
    name: *const c_char,
    value: *mut u8,
    type_name: *const c_char,
    names: *const c_char,
) -> u8 {
    if value.is_null() {
        return WW_NULL;
    }
    // SAFETY: by this function's own conditions
    unsafe {
        let (name, type_name, names) = match (text(name), text(type_name), text(names)) {
            (Ok(name), Ok(type_name), Ok(names)) => (name, type_name, names),
            (Err(code), ..) | (_, Err(code), _) | (.., Err(code)) => return code,
        };
        with(app, |inner| {
            inner.add_with(name, |room| {
                let def = definition(room, type_name, names)?;
                Ok(Item::Choice(ChoiceVariable {
                    value,
                    def,
                    seen: Seen::new(),
                }))
            })
        })
    }
}
