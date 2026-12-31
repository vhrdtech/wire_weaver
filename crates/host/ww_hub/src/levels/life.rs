//! Whether a level is still armed, for the requests of its program that wait in the hub: one that waits while the time
//! runs out would act on the level after its safe state.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wire_weaver::shrink_wrap::{SerializeShrinkWrap, UVlq32};
use wire_weaver_client::internal::{ForwardCheck, hold_now};
use ww_client_server::{Error, ErrorKind, Event, err_seq};
use ww_device::ww_link::Kind;
use ww_error::{CommonError, Detail};

use super::acts::Acts;
use crate::locked::Locked;
use crate::tunnel::TunnelQueue;

/// The clock of the armed levels: the client's, which goes on while the PC sleeps, as the device's time does.
#[derive(Clone)]
pub(super) struct LevelClock(Arc<dyn Fn() -> Instant + Send + Sync>);

impl Default for LevelClock {
    fn default() -> Self {
        LevelClock(Arc::new(hold_now))
    }
}

impl LevelClock {
    pub(super) fn now(&self) -> Instant {
        (self.0)()
    }

    /// The same clock on a PC that slept for what `slept` says.
    #[cfg(test)]
    pub(super) fn with_sleep(slept: Arc<Mutex<Duration>>) -> Self {
        LevelClock(Arc::new(move || hold_now() + *slept.locked()))
    }
}

/// Shared by an armed level and the requests that wait. It has no id.
#[derive(Default)]
pub(super) struct Life(Mutex<State>);

#[derive(Default)]
struct State {
    /// When the last ping that the device answered came through the hub
    heard: Option<Instant>,
    /// The time in force, `None` while the hub doesn't know it
    time: Option<Duration>,
    /// The device said that it ended
    lost: bool,
}

impl Life {
    pub(super) fn heard(&self, asked: Instant) {
        let mut state = self.0.locked();
        state.heard = state.heard.max(Some(asked));
    }

    pub(super) fn timed(&self, time: Duration) {
        self.0.locked().time = Some(time);
    }

    pub(super) fn lose(&self) {
        self.0.locked().lost = true;
    }

    /// Whether it is over: the device said so, or its time ran out since the last ping it answered.
    pub(super) fn is_over(&self, now: Instant) -> bool {
        let state = self.0.locked();
        let ran_out = |(heard, time)| now.saturating_duration_since(heard) >= time;
        state.lost || state.heard.zip(state.time).is_some_and(ran_out)
    }
}

/// An armed level over something a waiting request acts on.
pub(super) struct Over {
    pub(super) level: Vec<u32>,
    pub(super) life: Arc<Life>,
}

/// Whether what `acts` may go out: a level of `levels` that is over refuses it, except where one further inside that
/// is still armed covers all of it.
fn may_go(acts: &Acts, levels: &[Over], now: Instant) -> bool {
    let (over, living): (Vec<&Over>, Vec<&Over>) =
        levels.iter().partition(|one| one.life.is_over(now));
    over.iter().all(|lost| {
        let further_in = |at: &&Vec<u32>| at.len() > lost.level.len();
        let inner: Vec<_> = living
            .iter()
            .map(|one| &one.level)
            .filter(further_in)
            .collect();
        acts.all_in(&lost.level, |target| {
            inner.iter().any(|at| target.starts_with(at))
        })
    })
}

/// Lets a request that `acts` go out while the innermost of `levels` are armed. One that is refused is answered in the
/// queue of its program, unless its seq is 0.
pub(super) fn check(
    acts: Acts,
    levels: Vec<Over>,
    clock: LevelClock,
    (queue, seq): (Arc<TunnelQueue>, u32),
) -> ForwardCheck {
    Box::new(move || {
        if may_go(&acts, &levels, clock.now()) {
            return Ok(());
        }
        if seq != 0 {
            queue.push(Kind::Data2, refusal(seq));
        }
        let why = "the arming of its level ended while the request waited";
        Err(wire_weaver_client::Error::Other(why.into()))
    })
}

fn refusal(seq: u32) -> Vec<u8> {
    let reason = Detail::text("its arming ended");
    let kind = ErrorKind::Common(CommonError::WrongState { reason });
    let event = Event {
        seq: UVlq32(seq),
        result: Err(Error::new(err_seq::HOLD_REQUIRED, kind)),
    };
    let mut buf = [0; 64];
    let refusal = event.to_ww_bytes(&mut buf);
    refusal.map(<[u8]>::to_vec).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use wire_weaver::shrink_wrap::UNib32;
    use ww_client_server::MultiIndexOwned;

    use super::*;

    /// With the levels `living` armed and those on `lost` over.
    fn goes(acts: &Acts, living: &[&[u32]], lost: &[&[u32]]) -> bool {
        let over = |level: &&[u32], is_lost: bool| {
            let life = Arc::<Life>::default();
            if is_lost {
                life.lose();
            }
            Over {
                level: level.to_vec(),
                life,
            }
        };
        let living = living.iter().map(|level| over(level, false));
        let all = living.chain(lost.iter().map(|level| over(level, true)));
        let reached = all.filter(|over| acts.reaches(&over.level));
        may_go(acts, &reached.collect::<Vec<_>>(), hold_now())
    }

    #[test]
    fn the_innermost_level_decides() {
        let on = |path: &[u32]| Acts::On(path.to_vec());
        let (parent, child): (&[u32], &[u32]) = (&[0], &[0, 1]);
        assert!(goes(&on(&[0, 1, 0]), &[child], &[parent]));
        assert!(!goes(&on(&[0, 2, 0]), &[child], &[parent]), "beside it");
        assert!(!goes(&on(&[0, 1, 0]), &[parent], &[child]));
        assert!(goes(&on(&[0, 2, 0]), &[parent], &[child]));
        assert!(goes(&on(&[3]), &[], &[parent]), "not under it");

        let staged = |path: &[u32]| Acts::Staged(path.to_vec());
        assert!(goes(&staged(child), &[child], &[parent]));
        assert!(!goes(&staged(parent), &[child], &[parent]));
        assert!(!goes(&staged(parent), &[parent], &[child]));
        assert!(!goes(&Acts::Anywhere, &[child], &[parent]));
    }

    #[test]
    fn each_item_has_its_own_innermost_level() {
        let each = |path: &[u32], start, end| Acts::Each {
            path: path.to_vec(),
            items: MultiIndexOwned::Range(UNib32(start)..UNib32(end)),
            in_each: None,
        };
        let (parent, child): (&[u32], &[u32]) = (&[0], &[0, 1]);
        assert!(goes(&each(parent, 1, 2), &[child], &[parent]));
        assert!(!goes(&each(parent, 1, 3), &[child], &[parent]));
        assert!(!goes(&each(parent, 0, 2), &[parent], &[child]));
        assert!(goes(&each(parent, 2, 4), &[parent], &[child]), "none in it");
        // under the child as a whole: not asked item by item
        assert!(goes(&each(child, 0, u32::MAX), &[child], &[parent]));

        let in_each = Acts::Each {
            path: vec![0],
            items: MultiIndexOwned::Mask32(0b10),
            in_each: Some(7),
        };
        assert!(!goes(&in_each, &[parent], &[&[0, 1, 7]]));
        assert!(goes(&in_each, &[parent], &[&[0, 1, 8]]));
    }
}
