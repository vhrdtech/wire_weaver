//! What a firmware shows of its holds, for a property of the whole device. Nothing of it has the token of a hold.

use core::fmt;

use wire_weaver::lifecycle::Place;
use ww_client_server::hold::{HOLDER_NAME_LEN_MAX, holder_name};

use super::{Holds, Millis, State};

/// Name of a program that holds a level, as far as the device keeps it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HolderName {
    bytes: [u8; HOLDER_NAME_LEN_MAX],
    len: u8,
}

impl HolderName {
    /// Of the device itself.
    pub(super) const NONE: Self = HolderName {
        bytes: [0; HOLDER_NAME_LEN_MAX],
        len: 0,
    };

    /// `who` up to the last character that fits.
    pub(super) fn cut(who: &str) -> Self {
        let mut name = HolderName::NONE;
        for (to, byte) in name.bytes.iter_mut().zip(holder_name(who).as_bytes()) {
            *to = *byte;
            name.len += 1;
        }
        name
    }

    /// Empty for the device itself, and for a program that gave none.
    pub fn as_str(&self) -> &str {
        let who = self.bytes.get(..usize::from(self.len));
        who.and_then(|who| core::str::from_utf8(who).ok())
            .unwrap_or_default()
    }
}

impl fmt::Debug for HolderName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}

/// A level a program holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenHold {
    /// Of the generated server's `Levels`
    pub place: Place,
    /// The program
    pub who: HolderName,
    /// How long the device waits for a sign of life, as granted
    pub time: Millis<u32>,
}

impl<const PLACES: usize, const BYTES: usize, const SERVERS: usize> Holds<PLACES, BYTES, SERVERS> {
    /// The holds that are open, by their places.
    ///
    /// Each is read by itself: when [open_changes](Self::open_changes) differs after the last one, a hold was taken or
    /// ended meanwhile.
    pub fn open_holds(&self) -> impl Iterator<Item = OpenHold> + '_ {
        (0..PLACES).filter_map(|number| {
            let place = Place::new(u8::try_from(number).ok()?)?;
            self.lock(|table| {
                let hold = table.holds.get(number)?;
                (hold.state == State::Open).then_some(OpenHold {
                    place,
                    who: hold.who,
                    time: hold.time,
                })
            })
        })
    }

    /// Counts what changes [open_holds](Self::open_holds): a hold taken or ended, never a sign of life or a step.
    pub fn open_changes(&self) -> u32 {
        self.lock(|table| table.open_changes)
    }
}
