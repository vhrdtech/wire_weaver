//! What a firmware shows of its holds, for a property of the whole device. Nothing of it has the token of a hold.

use core::fmt;

use wire_weaver::lifecycle::{Instant, Place};
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::hold::{
    HOLDER_NAME_LEN_MAX, HoldEvent, HoldProgress, ItemCount, holder_name,
};

use super::{DEVICE, Holds, Millis, State};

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

/// What the device did last with a level, or with all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastAction {
    /// What ended the hold. A lost one stays [HoldEvent::Lost] when the level keeps its outputs, see `kept`.
    pub event: HoldEvent,
    /// The level that was held, `None` when the whole device started or went down.
    pub place: Option<Place>,
    /// Who held it, empty for the whole device.
    pub who: HolderName,
    /// How long ago the hold ended.
    pub ago: Millis<u32>,
    /// How far the device is with the steps and values of all levels the hold covered.
    pub progress: HoldProgress,
    /// Every output stayed as it was: the holder left the level, or a person chose that it keeps going.
    pub kept: bool,
    /// Values that could not be written.
    pub failed: ItemCount,
}

/// [LastAction] as the table keeps it. All zeros at first, so that it takes no flash.
pub(super) struct Last {
    is_known: bool,
    event: HoldEvent,
    /// [Hold::root](super::Hold) of the action
    root: u8,
    who: HolderName,
    at: Instant,
    progress: HoldProgress,
    kept: bool,
    failed: u32,
}

impl Last {
    pub(super) const NONE: Self = Last {
        is_known: false,
        event: HoldEvent::Closed,
        root: 0,
        who: HolderName::NONE,
        at: Instant::from_micros(0),
        progress: HoldProgress::Acting,
        kept: false,
        failed: 0,
    };

    /// The hold of `root` ended. Of two that end at once the one that changes outputs is the last.
    pub(super) fn ended(
        &mut self,
        root: u8,
        event: HoldEvent,
        who: HolderName,
        now: Instant,
        acts: bool,
    ) {
        if self.is_known && !self.kept && !acts && self.at == now {
            return;
        }
        *self = Last {
            is_known: true,
            event,
            root,
            who,
            at: now,
            progress: if acts {
                HoldProgress::Acting
            } else {
                HoldProgress::Done
            },
            kept: !acts,
            failed: 0,
        };
    }

    /// Whether the action of `root`, which is on, is the last one.
    fn is_of(&self, root: u8) -> bool {
        self.is_known && !self.kept && self.root == root
    }

    pub(super) fn step_failed(&mut self, root: u8, failure: HoldProgress) {
        if self.is_of(root) {
            self.progress = failure;
        }
    }

    pub(super) fn write_failed(&mut self, root: u8) {
        if self.is_of(root) {
            self.failed = self.failed.saturating_add(1);
        }
    }

    /// The last place of the action of `root` is over.
    pub(super) fn done(&mut self, root: u8) {
        if self.is_of(root) && self.progress == HoldProgress::Acting {
            self.progress = HoldProgress::Done;
        }
    }
}

impl<const PLACES: usize, const BYTES: usize, const SERVERS: usize> Holds<PLACES, BYTES, SERVERS> {
    /// The last action of the device, whichever level it was for. `None` when no hold ended since the start and the
    /// device was told of none ([on_device_start](crate::Server::on_device_start)).
    ///
    /// [ends](super::HoldTable::ends) counts when it begins and when it is over. The last action of each level is in
    /// the answer to `Describe`.
    pub fn last_action(&self, now: Instant) -> Option<LastAction> {
        self.lock(|table| {
            let last = table.last.is_known.then_some(&table.last)?;
            let ago = now.saturating_duration_since(last.at).as_millis();
            Some(LastAction {
                event: last.event,
                place: Some(last.root)
                    .filter(|root| *root != DEVICE)
                    .and_then(Place::new),
                who: last.who,
                ago: Millis::new(u32::try_from(ago).unwrap_or(u32::MAX)),
                progress: last.progress,
                kept: last.kept,
                failed: ItemCount::new(UNib32(last.failed)),
            })
        })
    }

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
