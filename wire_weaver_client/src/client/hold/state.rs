//! What a connection knows of the holds taken on it, and which requests it refuses once one is lost.

use super::clock;
use crate::Error;
use crate::locked::Locked;
use crate::rt::StdInstant;
use std::fmt::{Display, Formatter};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned, UNib32, UVlq32Backfill,
};
use ww_client_core::Feeding;
use ww_client_server::hold::{
    HoldEvent, HoldOpOwned, HoldRecordOwned, HoldStateOwned, HoldToken, Millis,
};
use ww_client_server::{
    MultiIndexOwned, PathKindOwned, RequestKindOwned, RequestOwned, ResourceIndex,
};

/// A hold this program had and has no more: on which level, since when and why. See [Error::HoldLost].
#[derive(Clone, Debug)]
pub struct HoldLost {
    level: String,
    since: StdInstant,
    why: HoldLoss,
}

/// Why a hold is lost.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum HoldLoss {
    /// The device ended it, and says at which event, how far its action came and what failed.
    Ended(HoldRecordOwned),
    /// The device knows no such hold: it restarted since, or another program took the level.
    Unknown,
    /// No sign of life was answered within the hold time, so the device took the program for lost. Its record comes
    /// with the next answer.
    Silent {
        /// The hold time that passed.
        time: Millis<u32>,
    },
}

impl HoldLost {
    /// The level, by its name in the API: `supply[1]`.
    pub fn level(&self) -> &str {
        &self.level
    }

    /// Why.
    pub fn why(&self) -> &HoldLoss {
        &self.why
    }

    /// The time since the hold ended. For [HoldLoss::Unknown], since this program learned of it.
    pub fn ago(&self) -> Duration {
        clock::now().saturating_duration_since(self.since)
    }
}

impl Display for HoldLost {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let ago = Duration::from_millis(self.ago().as_millis().try_into().unwrap_or(u64::MAX));
        write!(f, "the hold on {} was lost {ago:?} ago: ", self.level)?;
        match &self.why {
            HoldLoss::Ended(record) => f.write_str(match record.event {
                HoldEvent::Lost => "the device got no sign of life in time",
                HoldEvent::Closed => "it was ended",
                HoldEvent::Left => "it was ended, the outputs were left as they are",
                HoldEvent::GoingDown => "the device was about to restart or to lose its power",
                HoldEvent::Start => "the device started again",
                HoldEvent::Unknown(_) => {
                    "the device ended it for a reason this client doesn't know"
                }
            }),
            HoldLoss::Unknown => f.write_str(
                "the device knows no such hold, it restarted or another program took the level",
            ),
            HoldLoss::Silent { time } => {
                write!(f, "no sign of life was answered within {} ms", time.get())
            }
        }
    }
}

impl std::error::Error for HoldLost {}

/// One hold, shared by its handle, what feeds it and the connection's [HoldRegistry].
pub(crate) struct HoldShared {
    path: PathKindOwned,
    /// Its level for people.
    level: String,
    time: Millis<u32>,
    /// When it was asked for
    taken: StdInstant,
    state: Mutex<State>,
}

struct State {
    /// When the newest answered sign of life was sent: the device's time runs from there at the earliest.
    answered: StdInstant,
    /// The loss, once the device or the program was told of it: from then on the hold is never open again.
    lost: Option<HoldLost>,
    signs: Signs,
}

/// What a sign of life is good for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Signs {
    /// It keeps the hold, or gets the device's record of the loss.
    Wanted,
    /// The program knows of the loss and the device still holds: a sign would only delay the safe state.
    Harmful,
    /// The hold is over on the device, or another one took its place: a sign or an end could only reach that one,
    /// which has the same token.
    Gone,
}

impl HoldShared {
    /// A hold granted for `time`, asked for at `taken`.
    pub(crate) fn new(
        path: PathKindOwned,
        level: String,
        time: Millis<u32>,
        taken: StdInstant,
    ) -> Self {
        HoldShared {
            path,
            level,
            time,
            taken,
            state: Mutex::new(State {
                answered: taken,
                lost: None,
                signs: Signs::Wanted,
            }),
        }
    }

    pub(crate) fn level(&self) -> &str {
        &self.level
    }

    /// Its level as requests name it, `None` for one named by a global trait: only the device knows its place.
    pub(crate) fn path(&self) -> Option<&[ResourceIndex]> {
        match &self.path {
            PathKindOwned::Absolute { path } => Some(path),
            _ => None,
        }
    }

    pub(crate) fn time(&self) -> Millis<u32> {
        self.time
    }

    /// The device answered the sign of life sent at `sent`.
    pub(crate) fn fed(&self, sent: StdInstant, answer: &HoldStateOwned) {
        let now = clock::now();
        let (why, ago) = match answer {
            HoldStateOwned::Held => {
                let mut state = self.state.locked();
                state.answered = state.answered.max(sent);
                // the device counts from when a sign arrives, so it may hold for a moment longer than was told
                if state.lost.is_some() && state.signs == Signs::Wanted {
                    state.signs = Signs::Harmful;
                }
                return;
            }
            HoldStateOwned::Ended { record } => (
                HoldLoss::Ended(record.clone()),
                Duration::from_millis(record.ago.get().0.into()),
            ),
            HoldStateOwned::NotHeld => (HoldLoss::Unknown, Duration::ZERO),
            // a newer device's: not an answer that keeps the hold
            HoldStateOwned::Unknown(_) => return,
        };
        let lost = HoldLost {
            level: self.level.clone(),
            since: now.checked_sub(ago).unwrap_or(now),
            why,
        };
        let mut state = self.state.locked();
        if state.signs != Signs::Gone {
            // the device knows better than the clock here
            state.lost = Some(lost);
            state.signs = Signs::Gone;
        }
    }

    /// The hold is over for good: the device said so, or another one was asked for in its place.
    pub(crate) fn is_over(&self) -> bool {
        self.state.locked().signs == Signs::Gone
    }

    /// Whether another sign of life may go out.
    pub(crate) fn wants_signs(&self) -> bool {
        self.state.locked().signs == Signs::Wanted
    }

    /// Whether the hold is lost at `now`; then it stays lost, whatever the device answers to what is under way.
    fn give_up(&self, now: StdInstant) -> bool {
        let lost = self.tell(now).is_err();
        if lost {
            self.state.locked().signs = Signs::Gone;
        }
        lost
    }

    /// [check](Self::check) for the program: a loss it is told of stays one, whatever the device answers later.
    pub(crate) fn tell(&self, now: StdInstant) -> Result<(), HoldLost> {
        let mut state = self.state.locked();
        let checked = self.check_state(&state, now);
        state.lost = checked.as_ref().err().cloned();
        checked
    }

    /// Whether the hold is open at `now`, as far as this program can know: `Err` once the device ended it, or once it
    /// must have.
    pub(crate) fn check(&self, now: StdInstant) -> Result<(), HoldLost> {
        self.check_state(&self.state.locked(), now)
    }

    fn is_open(&self, now: StdInstant) -> bool {
        self.check(now).is_ok()
    }

    fn check_state(&self, state: &State, now: StdInstant) -> Result<(), HoldLost> {
        if let Some(lost) = &state.lost {
            return Err(lost.clone());
        }
        let lost_at = Feeding::new(self.time, state.answered).lost_at();
        if now < lost_at {
            return Ok(());
        }
        Err(HoldLost {
            level: self.level.clone(),
            since: lost_at,
            why: HoldLoss::Silent { time: self.time },
        })
    }
}

/// The holds of this program on a device: shared by its Commander's clones and mount views, and kept over a new
/// connection.
#[derive(Clone)]
pub struct HoldRegistry(Arc<Program>);

struct Program {
    /// One for all the holds: by it the device knows that a level above or under a held one is taken by the same
    /// program.
    token: HoldToken,
    known: Mutex<Vec<Entry>>,
    /// The lowest priority a call or write was sent with
    lowest: Mutex<Priority>,
}

enum Entry {
    /// Asked for, not answered yet
    Taking(PathKindOwned),
    /// Taken, for as long as its handle lives
    Taken(Arc<HoldShared>),
}

impl Default for HoldRegistry {
    fn default() -> Self {
        HoldRegistry(Arc::new(Program {
            token: HoldToken::from_random(crate::rt::random()),
            known: Mutex::default(),
            lowest: Mutex::new(Priority::HIGHEST),
        }))
    }
}

/// The place of a hold in its [HoldRegistry]: from before it is asked for until its handle goes.
pub(crate) struct Place {
    registry: HoldRegistry,
    path: PathKindOwned,
    hold: Option<Arc<HoldShared>>,
}

impl Place {
    /// The hold is taken.
    pub(crate) fn taken(&mut self, hold: Arc<HoldShared>) {
        let mut known = self.registry.0.known.locked();
        known.retain(|entry| !matches!(entry, Entry::Taking(path) if same(path, &self.path)));
        known.push(Entry::Taken(hold.clone()));
        self.hold = Some(hold);
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut known = self.registry.0.known.locked();
        known.retain(|entry| match (entry, &self.hold) {
            (Entry::Taken(other), Some(hold)) => !Arc::ptr_eq(other, hold),
            (Entry::Taking(path), None) => !same(path, &self.path),
            _ => true,
        });
    }
}

impl HoldRegistry {
    /// The program's token on this device. Never logged.
    pub(crate) fn token(&self) -> HoldToken {
        self.0.token
    }

    /// Every hold taken and not dropped.
    fn taken(&self) -> Vec<Arc<HoldShared>> {
        let known = self.0.known.locked();
        let taken = known.iter().filter_map(|entry| match entry {
            Entry::Taken(hold) => Some(hold.clone()),
            Entry::Taking(_) => None,
        });
        taken.collect()
    }

    /// Makes a place for a hold on the level at `path`, before it is asked for. One this program lost there is over for
    /// good.
    ///
    /// # Errors
    ///
    /// When this program has the level already, or is taking it. A level above or under it is no error.
    pub(crate) fn take(&self, path: PathKindOwned, level: &str) -> Result<Place, Error> {
        let again = || Error::User(format!("this program has a hold on {level} already"));
        let now = clock::now();
        for hold in self.taken().iter().filter(|hold| same(&hold.path, &path)) {
            if !hold.give_up(now) {
                return Err(again());
            }
        }
        let mut known = self.0.known.locked();
        let taking = |entry: &Entry| matches!(entry, Entry::Taking(other) if same(other, &path));
        if known.iter().any(taking) {
            return Err(again());
        }
        known.push(Entry::Taking(path.clone()));
        drop(known);
        Ok(Place {
            registry: self.clone(),
            path,
            hold: None,
        })
    }

    /// The priority a request of `kind` goes out with, when its sender asked for `asked`. The end of a hold passes no
    /// call or write sent before it: one that still waits would run after the safe state. A take passes no end: that of a
    /// lost hold would end the new one, which has the same token.
    pub(crate) fn priority(&self, asked: Priority, kind: &RequestKindOwned) -> Priority {
        let mut lowest = self.0.lowest.locked();
        if matches!(
            kind.hold(),
            Some(HoldOpOwned::End { .. } | HoldOpOwned::Take { .. })
        ) {
            return asked.min(*lowest);
        }
        // whatever acts on a level acts at or under the root
        if reaches(&[], &[], kind) {
            *lowest = asked.min(*lowest);
        }
        asked
    }

    /// Whether a request of `kind` to `path` may go out. The innermost hold over what a call or write acts on decides:
    /// where that one was lost, the request is refused until a hold taken since covers the level.
    pub(crate) fn allow(
        &self,
        path: &[ResourceIndex],
        kind: &RequestKindOwned,
    ) -> Result<(), Error> {
        let taken = self.taken();
        let now = clock::now();
        for hold in &taken {
            let Some(level) = hold.path().filter(|level| reaches(level, path, kind)) else {
                continue;
            };
            let Err(lost) = hold.check(now) else {
                continue;
            };
            let open = taken.iter().filter(|other| other.is_open(now));
            let open: Vec<_> = open.filter_map(|o| Some((o.path()?, o.taken))).collect();
            let again = |(at, taken): &(&[ResourceIndex], StdInstant)| {
                level.starts_with(at) && *taken >= lost.since
            };
            let held_inside = |target: &[ResourceIndex]| {
                let inside =
                    |at: &[ResourceIndex]| at.len() > level.len() && target.starts_with(at);
                open.iter().any(|(at, _)| inside(at))
            };
            if !open.iter().any(again) && !all_targets(level, path, kind, held_inside) {
                let told = hold.tell(now);
                told.map_err(|lost| Error::HoldLost(Box::new(lost)))?;
            }
        }
        Ok(())
    }

    /// [allow](Self::allow) for a request that waited, its bytes with a place for the seq in front: a hold can be lost
    /// meanwhile, and the request would run after the safe state.
    pub(crate) fn allow_waiting(&self, request: &[u8]) -> Result<(), Error> {
        let now = clock::now();
        if self.taken().iter().all(|hold| hold.is_open(now)) {
            return Ok(());
        }
        // the last byte of the place is a whole seq 0
        let request = request.get(UVlq32Backfill::LEN - 1..).unwrap_or_default();
        match RequestOwned::from_ww_bytes_owned(request) {
            Ok(RequestOwned {
                path_kind: PathKindOwned::Absolute { path },
                kind,
                ..
            }) => self.allow(&path, &kind),
            // no place to compare, or not a request: as when it was made
            Ok(_) | Err(_) => Ok(()),
        }
    }
}

/// Whether both name the same level the same way.
fn same(a: &PathKindOwned, b: &PathKindOwned) -> bool {
    if let (PathKindOwned::Absolute { path: a }, PathKindOwned::Absolute { path: b }) = (a, b) {
        return a == b;
    }
    matches!((a.to_ww_bytes_owned(), b.to_ww_bytes_owned()), (Ok(a), Ok(b)) if a == b)
}

/// Whether a request of `kind` to `path` acts on something at or under the level `held`.
fn reaches(held: &[ResourceIndex], path: &[ResourceIndex], kind: &RequestKindOwned) -> bool {
    let several = |idx: &MultiIndexOwned, in_each: &Option<ResourceIndex>| {
        // its items are at `path`, an index and, over an array of traits, the resource in each
        path.starts_with(held)
            || match held.strip_prefix(path) {
                Some([index]) => holds_index(idx, index),
                Some([index, id]) => in_each.as_ref() == Some(id) && holds_index(idx, index),
                _ => false,
            }
    };
    match kind {
        RequestKindOwned::Call { .. }
        | RequestKindOwned::Write { .. }
        | RequestKindOwned::SinkWrite { .. }
        | RequestKindOwned::SinkWriteUnits { .. } => path.starts_with(held),
        RequestKindOwned::MultiCall {
            multi_idx,
            in_each_array_id,
            ..
        }
        | RequestKindOwned::MultiWrite {
            multi_idx,
            in_each_array_id,
            ..
        } => several(multi_idx, in_each_array_id),
        // applies what was staged at and under the path
        RequestKindOwned::Commit => path.starts_with(held) || held.starts_with(path),
        RequestKindOwned::At { kind, .. } => reaches(held, path, kind),
        _ => false,
    }
}

/// Whether `is` holds for everything a request of `kind` to `path` acts on at or under `level`, which it
/// [reaches]. What holds for a place must hold for all under it.
fn all_targets(
    level: &[ResourceIndex],
    path: &[ResourceIndex],
    kind: &RequestKindOwned,
    is: impl Fn(&[ResourceIndex]) -> bool,
) -> bool {
    match kind {
        // what holds for the path holds for all its items: a range may name billions of them
        RequestKindOwned::MultiCall { .. } | RequestKindOwned::MultiWrite { .. } if is(path) => {
            true
        }
        RequestKindOwned::MultiCall {
            multi_idx,
            in_each_array_id,
            ..
        }
        | RequestKindOwned::MultiWrite {
            multi_idx,
            in_each_array_id,
            ..
        } => {
            let target = |index: ResourceIndex| {
                let ids = [Some(index), *in_each_array_id];
                let target: Vec<_> = path
                    .iter()
                    .copied()
                    .chain(ids.into_iter().flatten())
                    .collect();
                is(&target)
            };
            match level.get(path.len()) {
                // the level is one of its items
                Some(index) => target(*index),
                // ends at the first item outside: no more steps than there are holds
                None => multi_idx
                    .iter_u32()
                    .all(|index| target(ResourceIndex::new(UNib32(index)))),
            }
        }
        RequestKindOwned::At { kind, .. } => all_targets(level, path, kind, is),
        // what is staged anywhere in the level
        RequestKindOwned::Commit if level.len() > path.len() => false,
        _ => is(path),
    }
}

fn holds_index(indices: &MultiIndexOwned, index: &ResourceIndex) -> bool {
    let number = index.get().0;
    match indices {
        MultiIndexOwned::Range(range) => (range.start.0..range.end.0).contains(&number),
        MultiIndexOwned::List(list) => list.contains(index),
        MultiIndexOwned::Mask32(mask) => mask.checked_shr(number).is_some_and(|m| m & 1 == 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_loop::command::Command;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
    use ww_client_server::hold::HoldEnd;
    use ww_client_server::{MultiArgsOwned, resource_path};

    const TIME: Millis<u32> = Millis::new(500);

    fn at(path: &[u32]) -> PathKindOwned {
        PathKindOwned::Absolute {
            path: resource_path_of(path),
        }
    }

    fn resource_path_of(path: &[u32]) -> Vec<ResourceIndex> {
        path.iter()
            .map(|n| ResourceIndex::new(UNib32(*n)))
            .collect()
    }

    fn hold(registry: &HoldRegistry, path: &[u32], taken: StdInstant) -> Place {
        let mut place = registry.take(at(path), "supply[1]").expect("free");
        let hold = HoldShared::new(at(path), "supply[1]".into(), TIME, taken);
        place.taken(Arc::new(hold));
        place
    }

    fn alone(taken: StdInstant) -> HoldShared {
        HoldShared::new(at(&[0]), "motor".into(), TIME, taken)
    }

    fn write() -> RequestKindOwned {
        RequestKindOwned::Write {
            data: TailBytesOwned(vec![1]),
        }
    }

    fn write_each(indices: MultiIndexOwned) -> RequestKindOwned {
        RequestKindOwned::MultiWrite {
            multi_idx: indices,
            in_each_array_id: Some(resource_path([0])[0]),
            multi_data: MultiArgsOwned::Same(vec![1]),
        }
    }

    /// A time as far back that a hold taken then is over.
    fn long_ago() -> StdInstant {
        clock::now()
            .checked_sub(Duration::from_millis(600))
            .expect("the clock reaches back that far")
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_hold_refuses_what_acts_on_its_level() {
        let registry = HoldRegistry::default();
        let _lost = hold(&registry, &[1, 1], long_ago());
        let refused = |path: &[ResourceIndex], kind| {
            matches!(registry.allow(path, &kind), Err(Error::HoldLost(_)))
        };
        assert!(refused(&resource_path([1, 1, 0]), write()));
        assert!(!refused(&resource_path([1, 0, 0]), write()));
        assert!(!refused(&resource_path([1, 1, 0]), RequestKindOwned::Read));
        assert!(refused(&[], RequestKindOwned::Commit));
        assert!(!refused(&resource_path([0]), RequestKindOwned::Commit));

        let supply = resource_path([1]);
        let range =
            |r: std::ops::Range<u32>| MultiIndexOwned::Range(UNib32(r.start)..UNib32(r.end));
        assert!(refused(&supply, write_each(range(0..2))));
        assert!(!refused(&supply, write_each(range(0..1))));
        assert!(refused(&supply, write_each(MultiIndexOwned::Mask32(0b10))));
        assert!(!refused(&supply, write_each(MultiIndexOwned::Mask32(0b01))));
        let list = MultiIndexOwned::List(resource_path([3, 1]).to_vec());
        assert!(refused(&supply, write_each(list)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_hold_taken_again_opens_the_level() {
        let registry = HoldRegistry::default();
        let lost = hold(&registry, &[0], long_ago());
        let path = resource_path([0, 0]);
        assert!(registry.allow(&path, &write()).is_err());
        let open = hold(&registry, &[0], clock::now());
        assert!(registry.allow(&path, &write()).is_ok());
        drop(open);
        assert!(registry.allow(&path, &write()).is_err());
        drop(lost);
        assert!(registry.allow(&path, &write()).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn another_open_hold_excuses_no_loss() {
        let registry = HoldRegistry::default();
        let now = clock::now();
        let before = now.checked_sub(Duration::from_millis(400)).unwrap();
        let allowed = |path: &[u32], kind| registry.allow(&resource_path_of(path), &kind).is_ok();

        // the motor is held on, its bridge alone was lost since
        let _motor = hold(&registry, &[0], before);
        let _bridge = hold(&registry, &[0, 1], long_ago());
        assert!(!allowed(&[0, 1, 0], write()));
        assert!(allowed(&[0, 0], write()), "beside the bridge");
        let again = hold(&registry, &[0, 1], now);
        assert!(allowed(&[0, 1, 0], write()));
        drop(again);

        // one axis of two is lost
        let _lost = hold(&registry, &[1, 0], long_ago());
        let _open = hold(&registry, &[1, 1], now);
        let both = || write_each(MultiIndexOwned::Range(UNib32(0)..UNib32(2)));
        assert!(!allowed(&[1], both()));
        let _all = hold(&registry, &[1], now);
        assert!(allowed(&[1], both()));

        // a level under a lost one, taken alone since
        let _root = hold(&registry, &[2], long_ago());
        let _under = hold(&registry, &[2, 3], now);
        assert!(allowed(&[2, 3, 0], write()));
        assert!(!allowed(&[2, 0], write()));
    }

    /// The parent was lost, a level under it is held on, from before the loss too.
    #[tokio::test(start_paused = true)]
    async fn the_innermost_hold_decides() {
        let registry = HoldRegistry::default();
        let before = clock::now()
            .checked_sub(Duration::from_millis(400))
            .expect("the clock reaches back that far");
        let allowed = |path: &[u32], kind| registry.allow(&resource_path_of(path), &kind).is_ok();
        let _parent = hold(&registry, &[0], long_ago());
        let _child = hold(&registry, &[0, 1], before);
        assert!(allowed(&[0, 1, 0], write()));
        assert!(!allowed(&[0, 2, 0], write()), "beside the child");
        assert!(allowed(&[0, 1], RequestKindOwned::Commit));
        assert!(!allowed(&[0], RequestKindOwned::Commit));

        let each = |end| write_each(MultiIndexOwned::Range(UNib32(1)..UNib32(end)));
        assert!(allowed(&[0], each(2)));
        assert!(
            !allowed(&[0], each(3)),
            "its second one is beside the child"
        );
        assert!(!allowed(&[0], each(u32::MAX)));
        assert!(allowed(&[0, 1], each(u32::MAX)), "answered without a walk");

        // a lost one inside the child decides there
        let inside = hold(&registry, &[0, 1, 0], long_ago());
        assert!(!allowed(&[0, 1, 0], write()));
        assert!(allowed(&[0, 1, 1], write()));
        drop(inside);

        // the parent can be taken again, and opens the rest
        let _again = hold(&registry, &[0], clock::now());
        assert!(allowed(&[0, 2, 0], write()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_program_holds_a_level_once() {
        let registry = HoldRegistry::default();
        let now = clock::now();
        let taking = registry.take(at(&[1, 0]), "supply[0]").expect("free");
        assert!(registry.take(at(&[1, 0]), "supply[0]").is_err());
        drop(taking);
        let open = hold(&registry, &[1, 0], now);
        assert!(registry.take(at(&[1, 0]), "supply[0]").is_err());
        // a level above and another element are places of their own
        let _above = hold(&registry, &[], now);
        let _beside = hold(&registry, &[1, 1], now);
        drop(open);
        assert!(registry.take(at(&[1, 0]), "supply[0]").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_hold_taken_in_its_place_ends_a_lost_one_for_good() {
        let registry = HoldRegistry::default();
        let lost = hold(&registry, &[0], long_ago());
        let _open = hold(&registry, &[0], clock::now());
        let lost = lost.hold.as_ref().expect("taken");
        // the answer to a late sign of the lost one is about the new one
        lost.fed(clock::now(), &HoldStateOwned::Held);
        assert!(lost.is_over());
        assert!(lost.check(clock::now()).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_keeps_a_hold_from_when_it_was_asked() {
        let taken = clock::now();
        let hold = alone(taken);
        let sent = taken + Duration::from_millis(400);
        hold.fed(sent, &HoldStateOwned::Held);
        assert!(hold.check(taken + Duration::from_millis(899)).is_ok());
        let lost = hold.check(taken + Duration::from_millis(900));
        let lost = lost.expect_err("the time is over");
        assert!(matches!(lost.why(), HoldLoss::Silent { time } if *time == TIME));
        // silent, but the device still answers that it holds: the clock of the device decides
        hold.fed(taken + Duration::from_millis(800), &HoldStateOwned::Held);
        assert!(hold.check(taken + Duration::from_millis(900)).is_ok());
    }

    /// The next request in the queue: its priority, and whether it ends a hold.
    fn queued(commands: &mut tokio::sync::mpsc::Receiver<Command>) -> (Priority, bool) {
        let Ok(Command::SendMessage { bytes, .. }) = commands.try_recv() else {
            panic!("no request is queued");
        };
        let request = RequestOwned::from_ww_bytes_owned(&bytes).unwrap();
        let ends = matches!(request.kind.hold(), Some(HoldOpOwned::End { .. }));
        (Priority::from_wire(request.priority), ends)
    }

    /// Requests go out by priority: an end that passes a write of the program would let it run after the safe state.
    #[tokio::test(start_paused = true)]
    async fn an_end_passes_no_write_sent_before_it() {
        let (tx, mut commands) = tokio::sync::mpsc::channel(8);
        let commander = crate::Commander::new(tx);
        let mut handle = commander.transport();
        let end = || {
            RequestKindOwned::from_hold(HoldOpOwned::End {
                token: HoldToken::from_random(1),
                how: HoldEnd::Closed,
            })
        };
        let normal = Priority::NORMAL;
        handle.try_send_forget(at(&[0]), end()).unwrap();
        assert_eq!(queued(&mut commands), (normal, true));

        handle.priority = Priority::LOWEST;
        // a read changes nothing on the device
        handle
            .try_send_forget(at(&[0, 0]), RequestKindOwned::Read)
            .unwrap();
        queued(&mut commands);
        handle.priority = normal;
        handle.try_send_forget(at(&[0]), end()).unwrap();
        assert_eq!(queued(&mut commands), (normal, true));

        // through another handle of the program
        let mut other = commander.transport();
        other.priority = Priority::LOWEST;
        other.try_send_forget(at(&[0, 0]), write()).unwrap();
        assert_eq!(queued(&mut commands), (Priority::LOWEST, false));
        handle.try_send_forget(at(&[0]), end()).unwrap();
        assert_eq!(queued(&mut commands), (Priority::LOWEST, true));
        // taken again, it stays behind the end of the lost one
        let take = RequestKindOwned::from_hold(HoldOpOwned::Take {
            token: HoldToken::from_random(1),
            time: None,
            who: "bench".into(),
        });
        handle.try_send_forget(at(&[0]), take).unwrap();
        assert_eq!(queued(&mut commands), (Priority::LOWEST, false));
        handle.try_send_forget(at(&[0, 0]), write()).unwrap();
        assert_eq!(queued(&mut commands), (normal, false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_loss_the_program_was_told_of_stays() {
        let hold = alone(long_ago());
        let now = clock::now();
        assert!(hold.tell(now).is_err());
        assert!(hold.wants_signs(), "the device may have a record");
        // the device's clock runs a little behind
        hold.fed(now, &HoldStateOwned::Held);
        assert!(hold.tell(now).is_err() && hold.check(now).is_err());
        assert!(!hold.wants_signs(), "it would be held on");
        assert!(!hold.is_over(), "dropped, it still ends the hold");
        // the device's word replaces the guess
        hold.fed(now, &HoldStateOwned::NotHeld);
        let lost = hold.tell(now).expect_err("lost");
        assert!(matches!(lost.why(), HoldLoss::Unknown), "{lost:?}");
        assert!(hold.is_over());
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_hold_says_when_and_why() {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let hold = alone(clock::now());
        hold.fed(clock::now(), &HoldStateOwned::NotHeld);
        tokio::time::sleep(Duration::from_millis(250)).await;
        // what comes later doesn't open it again
        hold.fed(clock::now(), &HoldStateOwned::Held);
        let lost = hold.check(clock::now()).expect_err("not held");
        assert_eq!(
            lost.to_string(),
            "the hold on motor was lost 250ms ago: the device knows no such hold, it restarted or another program \
             took the level"
        );
    }
}
