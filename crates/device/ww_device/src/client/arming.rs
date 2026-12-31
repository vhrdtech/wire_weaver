//! A level of another board that this one arms through the trait `ww_arming::Arming` (SRV-122): it takes the level,
//! pings, and the other board writes the level's safe values when the pings stop.
//!
//! The generated client of a level that mounts the trait has an `arm_path()`. The firmware makes one [Program], gives
//! it and the path to `arm`, and keeps the [Armed] it gets:
//!
//! ```ignore
//! let program = Program::new(random_u64(), "conveyor");
//!
//! // async: from any task, beside the loop of the link
//! let link = board.link();
//! let mut armed = link.arm(&program, &board.motor().arm_path(), None).await?;
//! select(link.ping_while_armed(&mut armed), drive(&board)).await;
//! link.disarm(armed, End::Closed).await?;
//!
//! // blocking: from the main loop, so a loop that hangs is noticed too
//! let path = board.motor().arm_path();
//! let mut armed = board.link().arm(&program, &path, None)?;
//! while is_running() {
//!     // an error says that the arming is over and the outputs went, or go, to their safe values
//!     board.link().ping(&mut armed)?;
//!     step(&mut board)?;
//! }
//! board.link().disarm(armed, End::Closed)?;
//! ```
//!
//! # A dropped `Armed`
//!
//! It can't send anything: dropping it, or forgetting to ping, tells the other board nothing. The level stays armed
//! until the time in force is over, then the other board writes the safe values. A board that resets does the same.
//! Call `disarm` to end an arming at once. Until the time is over, `arm` with the same [Program] gets the level back.
//!
//! # Pings
//!
//! A ping is due every quarter of the time, so two in a row may be lost. The arming is not tied to the link: it goes on
//! over a new one, if a ping arrives within the time. With a time near 500 ms, give the link a shorter pause between
//! attempts than its 500 ms ([with_retry_after](super::PeerLink::with_retry_after)).
//!
//! What can keep a ping from going out in time:
//!
//! * a ping waits for its answer only until the next one is due: choose a time of at least four times the slowest round
//!   trip;
//! * async: a ping is sent ahead of calls that wait for their answers, but it needs a free slot, so give the
//!   [Peer](super::Peer) one slot more than the calls that run at once;
//! * blocking: a call that runs sends no pings, so none may take as long as the time.
//!
//! # A lost arming
//!
//! It is over for good, also when a late answer arrives: arm the level again. The other board refuses writes to a level
//! that must not run without a program. A level that may run without one takes them, so stop writing there after an
//! [ArmingLost].
//!
//! # Memory
//!
//! The slots of a [Peer](super::Peer) hold the calls and their answers, [ARMING_SLOT_LEN] bytes are enough for them. An
//! error with a text is returned without it by the async client: who has the level is in the property `state` of the
//! trait, where the other board shows it. A client that arms nothing links nothing of this module.

use core::convert::Infallible;

use wire_weaver::lifecycle::SAFE_PATH_LEN_MAX;
use wire_weaver::shrink_wrap::UNib32;
use ww_arming::calls::{ARM, ArmArgs, DISARM, DisarmArgs, PING, PingArgs};
use ww_arming::{ArmId, Granted, Take};
pub use ww_arming::{End, EndRecord, Ended, NotArmed, Steps};
use ww_client_core::{Feeding, Time};
use ww_client_server::builder::{PlainKind, RequestWriter};
use ww_client_server::terms::holder_name;
use ww_client_server::ww_si::{Bytes, Millis};
use ww_client_server::{ResourceIndex, resource_path};

use super::answer::{Returned, decode};
use super::blocking;
use super::error::Failure;
use super::session::WriteArgs;
use super::{CallError, Caller};
use crate::Priority;
use crate::server::Clock;
use crate::time::Instant;

/// Bytes of a slot that holds the calls of an arming on a level a few ids deep, and the answers to them.
pub const ARMING_SLOT_LEN: usize = 64;

/// Ids of the longest path a device takes for a call of the trait: its level, the trait and the method.
const CALL_PATH_LEN_MAX: usize = SAFE_PATH_LEN_MAX + 2;

/// Who arms, to the other board: one for all levels this firmware arms.
///
/// The other board tells programs apart by the id in it, which is a secret and never shown. A second [Program] is
/// another one: it gets `InUse` for a level the first one has.
#[derive(Clone, Copy, Debug)]
pub struct Program<'a> {
    id: ArmId,
    name: &'a str,
}

impl<'a> Program<'a> {
    /// A program with an id made of 64 random bits, new ones after each reset. `name` is shown to others, its first
    /// [NAME_LEN_MAX](ww_arming::NAME_LEN_MAX) bytes.
    pub const fn new(random_bits: u64, name: &'a str) -> Self {
        Program {
            id: ArmId::from_random(random_bits),
            name,
        }
    }

    /// The arguments of `arm`.
    fn args(&self, time: Option<Millis<u32>>) -> ArmArgs<'a> {
        ArmArgs {
            id: self.id,
            take: Take {
                time: time.map(|time| Millis::new(UNib32(time.get()))),
                who: holder_name(self.name),
            },
        }
    }
}

/// Why a level is no longer armed. The other board writes, or wrote, its safe values, unless a person chose that the
/// outputs stay on ([Armed::keeps_going]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmingLost {
    /// The other board says so, and why.
    NotArmed(NotArmed),
    /// No ping was answered within the time.
    Silent,
}

/// What an [Armed] knows, whatever its path: the code that works on it is there once.
#[derive(Debug)]
struct Kept {
    id: ArmId,
    time: Millis<u32>,
    keeps_going: bool,
    pings: Feeding<u64>,
    lost: Option<ArmingLost>,
}

impl Kept {
    /// The arming the other board granted to `id` for the call sent at `taken`.
    fn new(id: ArmId, granted: &Granted, taken: Instant) -> Self {
        let time = Millis::new(granted.time.get().0);
        Kept {
            id,
            time,
            keeps_going: granted.keeps_going,
            pings: Feeding::new(time, taken.as_micros()),
            lost: None,
        }
    }

    fn next(&self) -> Instant {
        Instant::from_micros(self.pings.next().min(self.pings.lost_at()))
    }

    fn lost(&self, now: Instant) -> Option<ArmingLost> {
        let is_silent = self.pings.lost_at().is_due(now.as_micros());
        self.lost.or(is_silent.then_some(ArmingLost::Silent))
    }

    /// The loss at `now`, which then stays: a late answer doesn't arm the level again.
    fn check(&mut self, now: Instant) -> Result<(), ArmingLost> {
        self.lost = self.lost(now);
        self.lost.map_or(Ok(()), Err)
    }

    /// Counts a ping as sent when one is due, and says how long it waits for its answer: until the next one is due, so
    /// lost ones leave room for those after them.
    fn ping(&mut self, now: Instant) -> Option<Millis<u32>> {
        let at = now.as_micros();
        if !self.pings.next().is_due(at) {
            return None;
        }
        self.pings.sent(at);
        let wait = self.pings.next().since(at) / 1000;
        Some(Millis::new(wait.max(1)))
    }

    /// Takes in how a ping went. Only the other board's word ends the arming: after an error the next ping may arrive,
    /// and without answers the time runs out.
    fn answered(&mut self, answer: &Result<(), CallError<'_, NotArmed>>) {
        match answer {
            Ok(()) => self.pings.answered(),
            Err(CallError::Api(why)) => {
                self.lost.get_or_insert(ArmingLost::NotArmed(*why));
            }
            Err(_) => {}
        }
    }
}

/// A level this board has armed. `N` ids lead from the root to the trait in it.
///
/// It needs a ping every quarter of [time](Self::time). Dropping it sends nothing: the other board writes the safe
/// values once the time is over.
#[derive(Debug)]
#[must_use = "dropping it tells the other board nothing: the level stays armed until the time is over"]
pub struct Armed<const N: usize> {
    path: [ResourceIndex; N],
    kept: Kept,
}

impl<const N: usize> Armed<N> {
    fn new(path: &[ResourceIndex; N], kept: Kept) -> Self {
        const {
            assert!(
                N < CALL_PATH_LEN_MAX,
                "no device arms a level this many ids deep"
            );
        }
        Armed { path: *path, kept }
    }

    /// The time in force: the other board waits this long for a ping.
    pub fn time(&self) -> Millis<u32> {
        self.kept.time
    }

    /// Whether the outputs stay on when this board is gone, as a person chose on the other one. A program that relies
    /// on the safe values looks at this first.
    pub fn keeps_going(&self) -> bool {
        self.kept.keeps_going
    }

    /// When to ping next.
    pub fn next(&self) -> Instant {
        self.kept.next()
    }

    /// Why the arming is over, `None` while the level is armed as far as this board can know. Sends nothing.
    pub fn lost(&self, now: Instant) -> Option<ArmingLost> {
        self.kept.lost(now)
    }
}

/// A call of the trait mounted at `arming`, without its types: a client links the code that sends it once.
#[derive(Clone, Copy)]
pub(super) struct ArmingCall<'a> {
    arming: &'a [ResourceIndex],
    method: u32,
    args: &'a (dyn WriteArgs + Sync),
}

impl ArmingCall<'_> {
    /// Writes the request with the number `seq` into `buf` and gives its length, at most `max`.
    pub(super) fn write(&self, buf: &mut [u8], seq: u32, max: u32) -> Result<usize, Failure> {
        let too_long = |len| Failure::TooLong {
            len,
            max: Bytes::new(max),
        };
        let mut path = resource_path([0; CALL_PATH_LEN_MAX]);
        let len = self.arming.len();
        // `Armed::new` has the length checked
        let (Some(level), Some(path_len)) = (path.get_mut(..len), len.checked_add(1)) else {
            return Err(too_long(None));
        };
        level.copy_from_slice(self.arming);
        if let Some(method) = path.get_mut(len) {
            *method = ResourceIndex::new(UNib32(self.method));
        }
        let path = path.get(..path_len).ok_or(too_long(None))?;
        // a ping and an end don't wait for the link's accumulation window
        let priority = match self.method {
            ARM => Priority::NORMAL,
            _ => Priority::URGENT,
        };
        let written = RequestWriter::new(buf, seq, priority, path, PlainKind::Call(&[])).and_then(
            |mut writer| {
                self.args.write(writer.data())?;
                Ok(writer.finish()?.len())
            },
        );
        let Ok(len) = written else {
            return Err(too_long(None));
        };
        match u32::try_from(len) {
            Ok(long) if long > max => Err(too_long(Some(Bytes::new(long)))),
            _ => Ok(len),
        }
    }
}

/// What the other board answered to `arm`.
fn read_granted(answer: Returned<'_>) -> Result<Granted, CallError<'_, Infallible>> {
    decode(answer, false)
}

/// What the other board answered to `ping` or `disarm`.
fn read_done(answer: Returned<'_>) -> Result<(), CallError<'_, NotArmed>> {
    decode(answer, true)
}

impl<C: Clock> Caller<'_, C> {
    /// Arms the level whose trait `Arming` is at `path`, for `program`. `time`: ask for this time instead of the
    /// author's. The other board cuts a longer one than the level allows, [Armed::time] is the one in force.
    ///
    /// # Errors
    ///
    /// `InUse` while another program has the level, and while it is on its way to its safe values, also after an own
    /// arming. [CallError::Refused] from an element of an array the other board arms nothing for, and from a board that
    /// arms nothing at all.
    ///
    /// When the answer is lost, or this future is dropped after the call went out, the level may be armed with nobody
    /// pinging: it goes to its safe values when the time is over. Arming it again with the same [Program] before that
    /// goes on with the same arming.
    pub async fn arm<const N: usize>(
        self,
        program: &Program<'_>,
        path: &[ResourceIndex; N],
        time: Option<Millis<u32>>,
    ) -> Result<Armed<N>, CallError<'static, Infallible>> {
        let kept = self.arm_at(program, path, time).await?;
        Ok(Armed::new(path, kept))
    }

    async fn arm_at(
        &self,
        program: &Program<'_>,
        arming: &[ResourceIndex],
        time: Option<Millis<u32>>,
    ) -> Result<Kept, CallError<'static, Infallible>> {
        let taken = self.clock().now();
        let args = program.args(time);
        let call = ArmingCall {
            arming,
            method: ARM,
            args: &args,
        };
        let answer = self.arming_exchange(call, None).await?;
        let granted = read_granted(answer.returned()?).map_err(CallError::into_static)?;
        Ok(Kept::new(program.id, &granted, taken))
    }

    /// Pings when it is time, at [Armed::next], and waits for the answer. A ping without one is no error while the
    /// level may still be armed.
    ///
    /// # Errors
    ///
    /// [ArmingLost] once the arming is over, from then on for every call.
    pub async fn ping<const N: usize>(self, armed: &mut Armed<N>) -> Result<(), ArmingLost> {
        self.ping_at(&armed.path, &mut armed.kept).await
    }

    async fn ping_at(&self, arming: &[ResourceIndex], kept: &mut Kept) -> Result<(), ArmingLost> {
        let now = self.clock().now();
        kept.check(now)?;
        let Some(timeout) = kept.ping(now) else {
            return Ok(());
        };
        let args = PingArgs { id: kept.id };
        let call = ArmingCall {
            arming,
            method: PING,
            args: &args,
        };
        if let Ok(answer) = self.arming_exchange(call, Some(timeout)).await
            && let Ok(returned) = answer.returned()
        {
            kept.answered(&read_done(returned));
        }
        kept.check(self.clock().now())
    }

    /// Pings until the arming is over, and says why. Drop the future to stop: the level stays armed until the time is
    /// over, so ping on or [disarm](Self::disarm) it before that.
    pub async fn ping_while_armed<const N: usize>(self, armed: &mut Armed<N>) -> ArmingLost {
        let Armed { path, kept } = armed;
        loop {
            if let Err(lost) = self.ping_at(path, kept).await {
                return lost;
            }
            let next = kept.next();
            if next > self.clock().now() {
                self.clock().wait_until(next).await;
            }
        }
    }

    /// Ends the arming: [End::Closed] when the program is done, [End::Leave] to keep the outputs as they are. The other
    /// board answers before it writes the safe values.
    ///
    /// # Errors
    ///
    /// [CallError::Api] with [NotArmed] when the arming was over before. `Refused` for [End::Leave] on a level that
    /// must not run without a program.
    ///
    /// After a refusal or without an answer the level may still be armed, with nobody pinging: it goes to its safe
    /// values when the time is over. To go on, or to end it in another way, arm it again with the same [Program] before
    /// that.
    pub async fn disarm<const N: usize>(
        self,
        armed: Armed<N>,
        how: End,
    ) -> Result<(), CallError<'static, NotArmed>> {
        self.disarm_at(&armed.path, armed.kept.id, how).await
    }

    async fn disarm_at(
        &self,
        arming: &[ResourceIndex],
        id: ArmId,
        how: End,
    ) -> Result<(), CallError<'static, NotArmed>> {
        let args = DisarmArgs { id, how };
        let call = ArmingCall {
            arming,
            method: DISARM,
            args: &args,
        };
        let answer = self.arming_exchange(call, None).await?;
        read_done(answer.returned()?).map_err(CallError::into_static)
    }
}

impl<L: blocking::Line, C: blocking::Clock> blocking::Client<'_, L, C> {
    /// Arms the level whose trait `Arming` is at `path`, for `program`. `time`: ask for this time instead of the
    /// author's. The other board cuts a longer one than the level allows, [Armed::time] is the one in force.
    ///
    /// # Errors
    ///
    /// `InUse` with the program's name while another one has the level, and while it is on its way to its safe values,
    /// also after an own arming. [CallError::Refused] from an element of an array the other board arms nothing for, and
    /// from a board that arms nothing at all.
    ///
    /// When the answer is lost, the level may be armed with nobody pinging: it goes to its safe values when the time is
    /// over. Arming it again with the same [Program] before that goes on with the same arming.
    pub fn arm<const N: usize>(
        &mut self,
        program: &Program<'_>,
        path: &[ResourceIndex; N],
        time: Option<Millis<u32>>,
    ) -> Result<Armed<N>, CallError<'_, Infallible>> {
        let kept = self.arm_at(program, path, time)?;
        Ok(Armed::new(path, kept))
    }

    fn arm_at(
        &mut self,
        program: &Program<'_>,
        arming: &[ResourceIndex],
        time: Option<Millis<u32>>,
    ) -> Result<Kept, CallError<'_, Infallible>> {
        let taken = self.time();
        let args = program.args(time);
        let call = ArmingCall {
            arming,
            method: ARM,
            args: &args,
        };
        let granted = read_granted(self.arming_exchange(call, None)?)?;
        Ok(Kept::new(program.id, &granted, taken))
    }

    /// Pings when it is time, and waits for the answer. A ping without one is no error while the level may still be
    /// armed. Call it from the main loop, more often than every quarter of the time: in between it sends nothing.
    ///
    /// # Errors
    ///
    /// [ArmingLost] once the arming is over, from then on for every call.
    pub fn ping<const N: usize>(&mut self, armed: &mut Armed<N>) -> Result<(), ArmingLost> {
        self.ping_at(&armed.path, &mut armed.kept)
    }

    fn ping_at(&mut self, arming: &[ResourceIndex], kept: &mut Kept) -> Result<(), ArmingLost> {
        let now = self.time();
        kept.check(now)?;
        let Some(timeout) = kept.ping(now) else {
            return Ok(());
        };
        let args = PingArgs { id: kept.id };
        let call = ArmingCall {
            arming,
            method: PING,
            args: &args,
        };
        if let Ok(returned) = self.arming_exchange(call, Some(timeout)) {
            kept.answered(&read_done(returned));
        }
        kept.check(self.time())
    }

    /// Ends the arming: [End::Closed] when the program is done, [End::Leave] to keep the outputs as they are. The other
    /// board answers before it writes the safe values.
    ///
    /// # Errors
    ///
    /// [CallError::Api] with [NotArmed] when the arming was over before. `Refused` for [End::Leave] on a level that
    /// must not run without a program.
    ///
    /// After a refusal or without an answer the level may still be armed, with nobody pinging: it goes to its safe
    /// values when the time is over. To go on, or to end it in another way, arm it again with the same [Program] before
    /// that.
    pub fn disarm<const N: usize>(
        &mut self,
        armed: Armed<N>,
        how: End,
    ) -> Result<(), CallError<'_, NotArmed>> {
        self.disarm_at(&armed.path, armed.kept.id, how)
    }

    fn disarm_at(
        &mut self,
        arming: &[ResourceIndex],
        id: ArmId,
        how: End,
    ) -> Result<(), CallError<'_, NotArmed>> {
        let args = DisarmArgs { id, how };
        let call = ArmingCall {
            arming,
            method: DISARM,
            args: &args,
        };
        read_done(self.arming_exchange(call, None)?)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::format;

    use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
    use ww_client_server::{PathKind, Request, RequestKind};

    use super::*;

    const ID: ArmId = ArmId::from_random(0x1234_5678_9ABC_DEF0);

    fn at(ms: u64) -> Instant {
        Instant::from_micros(ms * 1000)
    }

    /// Armed at 0 for 300 ms: a ping is due every 75 ms.
    fn kept() -> Kept {
        let granted = Granted {
            time: Millis::new(UNib32(300)),
            keeps_going: false,
        };
        Kept::new(ID, &granted, at(0))
    }

    #[test]
    fn an_arming_is_lost_without_answers() {
        let mut kept = kept();
        assert_eq!(kept.ping(at(50)), None);
        assert_eq!(kept.ping(at(100)), Some(Millis::new(75)));
        assert_eq!(kept.ping(at(100)), None, "one at a time");
        kept.answered(&Ok(()));
        assert!(kept.ping(at(200)).is_some());
        assert!(kept.ping(at(300)).is_some());
        assert_eq!(kept.check(at(399)), Ok(()));
        let silent = Err(ArmingLost::Silent);
        assert_eq!(
            kept.check(at(400)),
            silent,
            "the last answered one was at 100"
        );
        kept.answered(&Ok(()));
        assert_eq!(kept.check(at(401)), silent, "it stays lost");
    }

    #[test]
    fn only_the_other_board_and_the_time_end_an_arming() {
        let mut kept = kept();
        kept.answered(&Err(CallError::Timeout));
        kept.answered(&Err(CallError::NotConnected));
        kept.answered(&Err(CallError::Malformed));
        assert_eq!(kept.lost(at(299)), None);
        kept.answered(&Err(CallError::Api(NotArmed::UnknownId)));
        let lost = Some(ArmingLost::NotArmed(NotArmed::UnknownId));
        assert_eq!(kept.lost(at(1)), lost);
        kept.answered(&Ok(()));
        assert_eq!(kept.lost(at(1000)), lost, "the first reason stays");
    }

    #[test]
    fn the_id_is_never_shown() {
        let program = Program::new(0x1234_5678_9ABC_DEF0, "remote");
        let armed = Armed::new(&resource_path([0, 0]), kept());
        let shown = format!("{program:?} {armed:?}");
        assert_eq!(shown.matches("ArmId(..)").count(), 2, "{shown}");
        assert!(!shown.contains("1311768467463790320"), "{shown}");
    }

    #[test]
    fn a_ping_is_an_urgent_call_of_the_trait() {
        let call = ArmingCall {
            arming: &resource_path([1, 3, 0]),
            method: PING,
            args: &PingArgs { id: ID },
        };
        let mut buf = [0; ARMING_SLOT_LEN];
        let len = call.write(&mut buf, 5, 64).expect("it fits");
        let request = Request::from_ww_bytes(&buf[..len]).expect("a request");
        assert_eq!(request.seq.0, 5);
        assert_eq!(request.priority, Priority::URGENT.to_wire());
        let PathKind::Absolute { path } = &request.path_kind else {
            panic!("not an absolute path");
        };
        let ids = path.iter().map(|id| id.expect("an id").get().0);
        assert!(ids.eq([1, 3, 0, PING]));
        let RequestKind::Call { args } = &request.kind else {
            panic!("not a call");
        };
        let args = PingArgs::from_ww_bytes(args.as_slice()).expect("the arguments");
        assert!(args.id == ID);

        let short = call.write(&mut buf, 5, 8);
        assert!(matches!(short, Err(Failure::TooLong { len: Some(_), .. })));
    }

    #[test]
    fn the_longest_call_fits_a_slot() {
        let program = Program::new(u64::MAX, "a name longer than a device keeps");
        let call = ArmingCall {
            arming: &resource_path([200, 200, 200, 200]),
            method: ARM,
            args: &program.args(Some(Millis::new(u32::MAX))),
        };
        let mut buf = [0; ARMING_SLOT_LEN - super::super::call::SEQ_ROOM];
        call.write(&mut buf, 1, 64).expect("it fits");
    }
}
