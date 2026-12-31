//! What a firmware shows of its armed levels, for a property of the whole device. Nothing of it has the id of a program.

use wire_weaver::lifecycle::{Instant, Place};
use wire_weaver::shrink_wrap::ArrayString;
use ww_arming::{EndRecord, Ended, NAME_LEN_MAX};
use ww_client_server::terms::Millis;

use super::{Arms, Ending, Phase, Slot};
use crate::timed::ago;

/// [Last::number] before any arming ended.
const NOTHING: u8 = u8::MAX;
/// [Last::number] of a start and of a way down: every place.
const DEVICE: u8 = u8::MAX - 1;

/// A level a program has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArmedLevel {
    /// Of the generated server's `Levels`
    pub place: Place,
    /// The program's name, as far as the device keeps it
    pub by: ArrayString<NAME_LEN_MAX>,
    /// How long the device waits for a ping
    pub time: Millis<u32>,
    /// How long ago the program took the level
    pub ago: Millis<u32>,
}

/// The arming of a device that ended last, or the last start or way down of the whole device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastEnd {
    /// The level, `None` when the whole device started or went down
    pub place: Option<Place>,
    /// The program that had it, empty for the whole device
    pub by: ArrayString<NAME_LEN_MAX>,
    /// How long ago it ended
    pub ago: Millis<u32>,
    /// Why, and what came of it: of all levels together for the whole device
    pub end: EndRecord,
}

/// [LastEnd] as the table keeps it, also after another program has the level.
pub(super) struct Last {
    /// The place, [NOTHING] or [DEVICE]
    number: u8,
    at: Instant,
    by: ArrayString<NAME_LEN_MAX>,
    pub(super) ending: Ending,
}

impl Last {
    pub(super) const NONE: Self = Last {
        number: NOTHING,
        at: Instant::from_micros(0),
        by: ArrayString::new(),
        ending: Ending::new(Ended::Closed, false),
    };

    /// The arming of a place ended. Of two that end at once, the one that changes outputs is the last.
    pub(super) fn ended(&mut self, number: usize, slot: &Slot) {
        let acts = self.number != NOTHING && !self.ending.kept;
        if slot.ending.kept && acts && self.at == slot.since {
            return;
        }
        *self = Last {
            number: number as u8,
            at: slot.since,
            by: slot.by,
            ending: slot.ending,
        };
    }

    /// The last end was one of all places.
    pub(super) fn is_of_device(&mut self) {
        self.number = DEVICE;
        self.by = ArrayString::new();
    }

    /// Whether the end of a place is the last one, or a part of it.
    pub(super) fn is_of(&self, number: usize) -> bool {
        self.number == DEVICE || usize::from(self.number) == number
    }
}

impl<const PLACES: usize> Arms<PLACES> {
    /// The levels programs have, by their places.
    ///
    /// Each is read by itself: when [changes](Self::changes) differs after the last one, a level was armed or its
    /// arming ended meanwhile.
    pub fn armed(&self, now: Instant) -> impl Iterator<Item = ArmedLevel> + '_ {
        (0..PLACES).filter_map(move |number| {
            let place = Place::new(u8::try_from(number).ok()?)?;
            self.lock(|table| {
                let slot = table.slots.get(number)?;
                (slot.phase == Phase::Armed).then(|| ArmedLevel {
                    place,
                    by: slot.by,
                    time: slot.time,
                    ago: ago(slot.since, now),
                })
            })
        })
    }

    /// The last end of an arming, whichever level it was for. `None` when none ended since the start and the device was
    /// told of none ([on_device_start](crate::Server::on_device_start)).
    pub fn last_end(&self, now: Instant) -> Option<LastEnd> {
        self.lock(|table| {
            let last = &table.last;
            if last.number == NOTHING {
                return None;
            }
            let mut slots = table.slots.iter().enumerate();
            let acts =
                slots.any(|(number, slot)| slot.phase == Phase::Acting && last.is_of(number));
            Some(LastEnd {
                place: Some(last.number)
                    .filter(|number| *number != DEVICE)
                    .and_then(Place::new),
                by: last.by,
                ago: ago(last.at, now),
                end: last.ending.record(!acts),
            })
        })
    }

    /// Counts what [armed](Self::armed) and [last_end](Self::last_end) show: a level that is armed or gets other terms,
    /// an arming that ended, its safe values written. Never a ping.
    pub fn changes(&self) -> u32 {
        // an event counts in one of the two or in both, each time upwards: it never leaves the sum as it was
        self.lock(|table| table.armed_changes.wrapping_add(table.end_changes))
    }

    /// Counts what [armed](Self::armed) shows: a level that is armed or gets other terms, an arming that ended.
    pub fn armed_changes(&self) -> u32 {
        self.lock(|table| table.armed_changes)
    }

    /// Counts what [last_end](Self::last_end) shows: an arming that ended, its safe values written. Never a level that
    /// is armed, so a property over the last end isn't sent again for one.
    pub fn end_changes(&self) -> u32 {
        self.lock(|table| table.end_changes)
    }
}
