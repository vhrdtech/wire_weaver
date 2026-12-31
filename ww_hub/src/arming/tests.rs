//! What the hub knows of armed levels from what the programs tell, their calls and the device's answers alone.

use std::sync::Mutex;

use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
use wire_weaver::shrink_wrap::tail_bytes::{TailBytes, TailBytesOwned};
use wire_weaver::ww_version::{FullVersion, Version};
use wire_weaver_client::ww_self::{MAGIC, Multiplicity, TypeOwned, VERSION};
use ww_arming::calls::ArmArgsOwned;
use ww_arming::{End, EndRecord, Ended, Granted, NotArmed, Steps, TakeOwned};
use ww_client_server::timed::AT_ONCE;
use ww_client_server::{
    EventKind, MultiArgsOwned, MultiIndexOwned, PathKindOwned, Priority, RequestKindOwned, err_seq,
};
use ww_si::Fixed;

use super::*;
use crate::claims;
use crate::envelope;
use crate::in_slot::Tags;
use crate::in_slot::tests::{changed, tagged, tags};
use crate::levels::{Asked, Levels, NotEnded};

/// The secret of the arming tests, and how it would look in a text.
const ID_BITS: u64 = 7_340_912_655_113;
pub(crate) const ID: ArmId = ArmId::from_random(ID_BITS);
/// As it is in a request.
pub(crate) const ID_BYTES: [u8; 8] = ID_BITS.to_le_bytes();
pub(crate) const ID_TEXT: &str = "7340912655113";
const OTHER_ID: ArmId = ArmId::from_random(50);
/// An element of an array of levels.
pub(crate) const MOTOR: [u32; 2] = [4, 1];
pub(crate) const MOUNT: u32 = 3;
/// A level beside it.
const FAN: [u32; 1] = [6];

pub(crate) fn told() -> ToldLevel {
    told_of(&MOTOR)
}

fn told_of(level: &[u32]) -> ToldLevel {
    ToldLevel {
        level: level.to_vec(),
        mount: MOUNT,
        who: "bench".into(),
        time: Some(Duration::from_millis(500)),
    }
}

/// What a client writes: `kind` at `path`.
pub(crate) fn request(
    seq: u32,
    priority: Priority,
    path: &[u32],
    kind: RequestKindOwned,
) -> Vec<u8> {
    let request = envelope::request(path, priority, kind).unwrap();
    let (_, rest) = envelope::split_seq(&request).unwrap();
    envelope::with_seq(seq, rest)
}

fn call_kind(args: &impl SerializeShrinkWrapOwned) -> RequestKindOwned {
    let args = TailBytesOwned(args.to_ww_bytes_owned().unwrap());
    RequestKindOwned::Call { args }
}

fn arm_args(id: ArmId) -> ArmArgsOwned {
    let who = "bench".into();
    let take = TakeOwned { time: None, who };
    ArmArgsOwned { id, take }
}

fn arm_level(seq: u32, level: &[u32], id: ArmId) -> Vec<u8> {
    let path = call_path(level, MOUNT, calls::ARM);
    request(seq, Priority::NORMAL, &path, call_kind(&arm_args(id)))
}

fn ping_level(seq: u32, level: &[u32], id: ArmId) -> Vec<u8> {
    let path = call_path(level, MOUNT, calls::PING);
    request(seq, Priority::NORMAL, &path, call_kind(&PingArgs { id }))
}

fn disarm_level(seq: u32, level: &[u32], id: ArmId, how: End) -> Vec<u8> {
    let path = call_path(level, MOUNT, calls::DISARM);
    let args = call_kind(&DisarmArgs { id, how });
    request(seq, Priority::NORMAL, &path, args)
}

/// Arms [MOTOR].
pub(crate) fn arm(seq: u32) -> Vec<u8> {
    arm_level(seq, &MOTOR, ID)
}

pub(crate) fn ping(seq: u32) -> Vec<u8> {
    ping_level(seq, &MOTOR, ID)
}

pub(crate) fn disarm(seq: u32, how: End) -> Vec<u8> {
    disarm_level(seq, &MOTOR, ID, how)
}

/// A write of the property at `path`, of its first number.
pub(crate) fn write_to(seq: u32, path: &[u32], priority: Priority) -> Vec<u8> {
    let data = TailBytesOwned(vec![path[0] as u8]);
    request(seq, priority, path, RequestKindOwned::Write { data })
}

/// The device's answer with this value.
fn answer(seq: u32, value: &impl SerializeShrinkWrap) -> Vec<u8> {
    let mut value_buf = [0; 64];
    let data = TailBytes(value.to_ww_bytes(&mut value_buf).unwrap());
    let event = Event {
        seq: UVlq32(seq),
        result: Ok(EventKind::Value { data }),
    };
    let mut buf = [0; 80];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// The device's answer to an `arm`.
pub(crate) fn granted(seq: u32) -> Vec<u8> {
    let granted = Granted {
        time: Millis::new(UNib32(500)),
        keeps_going: false,
    };
    answer(seq, &granted)
}

/// The device's answer to a ping that came in time, and to a disarm that worked.
pub(crate) fn kept(seq: u32) -> Vec<u8> {
    let kept: Result<(), NotArmed> = Ok(());
    answer(seq, &kept)
}

/// The device's answer to a program that hasn't the level armed.
pub(crate) fn not_armed(seq: u32, why: NotArmed) -> Vec<u8> {
    let over: Result<(), NotArmed> = Err(why);
    answer(seq, &over)
}

/// An answer with an error: the device didn't run the call.
pub(crate) fn refused() -> Vec<u8> {
    late_reply(1)
}

/// What a disarm in `request` says of which level.
#[track_caller]
pub(crate) fn disarmed(request: &[u8]) -> (Vec<u32>, ArmId, End) {
    let request = Request::from_ww_bytes(request).unwrap();
    let PathKindOwned::Absolute { path } = request.path_kind.make_owned().unwrap() else {
        panic!("another path");
    };
    let path: Vec<u32> = path.iter().map(|n| n.get().0).collect();
    let [level @ .., MOUNT, calls::DISARM] = path.as_slice() else {
        panic!("{path:?} is no disarm");
    };
    let RequestKind::Call { args } = request.kind.innermost().unwrap() else {
        panic!("not a call");
    };
    let args = DisarmArgs::from_ww_bytes(args.0).unwrap();
    (level.to_vec(), args.id, args.how)
}

fn priority(request: &[u8]) -> Priority {
    Request::peek_priority(request).unwrap()
}

/// The ends of `tunnel`'s levels.
fn left(levels: &mut Levels, tunnel: u32) -> Vec<Vec<u8>> {
    levels.left(tunnel)
}

fn is_armed(levels: &Levels) -> bool {
    !levels.open().is_empty()
}

/// `tunnel` told the hub of [MOTOR], armed it, and the device said yes.
fn armed(tunnel: u32) -> Levels {
    let mut levels = Levels::default();
    levels.tell(tunnel, told());
    let asked = levels.sent(tunnel, &arm(1)).expect("a call the hub knows");
    assert!(!is_armed(&levels), "the device didn't answer");
    levels.answered(asked, &granted(1));
    assert!(is_armed(&levels));
    levels
}

/// How many levels stand in the way of a claim once the PC slept for `slept`.
fn standing_after(levels: &mut Levels, slept: Duration) -> usize {
    levels.sleep_for_test(Arc::new(Mutex::new(slept)));
    levels.standing().len()
}

#[test]
fn a_program_that_left_is_disarmed_as_lost() {
    let mut levels = armed(1);
    levels.sent(1, &arm(2));
    levels.tell(2, told_of(&FAN));
    levels.sent(2, &arm_level(1, &FAN, OTHER_ID));
    let ends = left(&mut levels, 1);
    assert_eq!(ends.len(), 1, "an arm sent again is one level");
    assert!(disarmed(&ends[0]) == (MOTOR.to_vec(), ID, End::Lost));
    let ends = left(&mut levels, 2);
    assert!(disarmed(&ends[0]) == (FAN.to_vec(), OTHER_ID, End::Lost));
    assert!(left(&mut levels, 2).is_empty());
    assert!(!is_armed(&levels));
}

#[test]
fn a_level_stays_armed_through_a_new_connection() {
    let mut levels = armed(1);
    levels.tell(2, told());
    let asked = levels.sent(2, &ping(1)).unwrap();
    levels.answered(asked, &kept(1));
    assert!(
        left(&mut levels, 1).is_empty(),
        "the program is still there"
    );
    let listed = levels.open();
    assert_eq!((listed[0].tunnel, listed[0].who.as_str()), (2, "bench"));
    assert_eq!(left(&mut levels, 2).len(), 1);
}

/// One id for all levels of a program: one it pings through a new connection takes the others along, and each ends by
/// itself.
#[test]
fn a_program_loses_all_its_levels_children_first() {
    let child = [4, 1, 7, 2];
    let mut levels = armed(1);
    for level in [&child[..], &FAN] {
        levels.tell(1, told_of(level));
        levels.sent(1, &arm_level(2, level, ID));
    }
    levels.sent(1, &write_to(3, &[9], Priority::LOWEST));
    let asked = levels.sent(1, &disarm_level(4, &FAN, ID, End::Closed));
    levels.answered(asked.unwrap(), &kept(4));
    levels.tell(2, told());
    levels.sent(2, &ping(1));
    assert!(left(&mut levels, 1).is_empty(), "all of them moved");
    let ends = left(&mut levels, 2);
    let levels = ends.iter().map(|end| {
        let (level, id, how) = disarmed(end);
        assert!((id, how) == (ID, End::Lost));
        assert_eq!(priority(end), Priority::LOWEST, "it keeps the order");
        level
    });
    let levels: Vec<Vec<u32>> = levels.collect();
    assert_eq!(levels, [child.to_vec(), MOTOR.to_vec()], "the fan ended");
}

/// After a handover the next hub never saw the arm.
#[test]
fn a_ping_tells_whose_level_it_is() {
    let mut levels = Levels::default();
    assert!(levels.sent(1, &ping(1)).is_none(), "an ordinary call");
    levels.tell(1, told());
    assert!(levels.sent(2, &ping(1)).is_none(), "tunnel 2 told nothing");
    let asked = levels.sent(1, &ping(1)).unwrap();
    assert!(!is_armed(&levels), "the device didn't say so yet");
    levels.answered(asked, &kept(1));
    let list = levels.open();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].path, MOTOR);
    assert_eq!(list[0].who, "bench");
    assert_eq!(list[0].time, Some(Duration::from_millis(500)));
}

#[test]
fn a_ping_the_device_refused_ends_it() {
    let end = EndRecord {
        why: Ended::TimeOver,
        done: true,
        kept: false,
        steps: Steps::Fine,
        failed: Fixed::new(UNib32(0)),
    };
    for why in [NotArmed::UnknownId, NotArmed::Ended(end)] {
        let mut levels = armed(1);
        let asked = levels.sent(1, &ping(2)).unwrap();
        levels.answered(asked, &not_armed(2, why));
        assert!(!is_armed(&levels));
        assert!(left(&mut levels, 1).is_empty());
    }
}

#[test]
fn a_level_the_program_disarmed_is_not_lost() {
    let mut levels = armed(1);
    let asked = levels.sent(1, &disarm(2, End::Closed)).unwrap();
    // it leaves before the answer
    assert!(left(&mut levels, 1).is_empty());
    levels.answered(asked, &refused());
    assert!(left(&mut levels, 1).is_empty());

    let mut levels = armed(1);
    let asked = levels.sent(1, &disarm(2, End::Leave)).unwrap();
    levels.answered(asked, &refused());
    assert_eq!(
        left(&mut levels, 1).len(),
        1,
        "the device keeps a level armed that it didn't disarm"
    );

    let mut levels = armed(1);
    let asked = levels.sent(1, &disarm(2, End::Closed)).unwrap();
    levels.unanswered(asked);
    assert_eq!(left(&mut levels, 1).len(), 1, "nobody knows");
}

/// The device refuses a disarm, or never answers it, once its program is gone: the level is lost, with a word to the
/// device that passes no request of the program.
#[test]
fn a_disarm_that_failed_behind_its_program_is_a_loss() {
    for is_answered in [false, true] {
        let mut levels = armed(1);
        levels.sent(1, &write_to(2, &MOTOR, Priority::LOWEST));
        let asked = levels.sent(1, &disarm(3, End::Leave)).unwrap();
        assert!(left(&mut levels, 1).is_empty(), "the device decides");
        let more = if is_answered {
            levels.answered(asked, &refused())
        } else {
            levels.unanswered(asked)
        };
        let (end, asked) = more.expect("nobody else ends it");
        assert!(disarmed(&end) == (MOTOR.to_vec(), ID, End::Lost));
        assert_eq!(priority(&end), Priority::LOWEST);
        assert!(levels.answered(asked, &refused()).is_none(), "once");
    }
}

/// After a handover the first call the hub sees can be the disarm.
#[test]
fn a_refused_disarm_of_a_level_the_hub_never_saw_is_a_loss() {
    let mut levels = Levels::default();
    levels.tell(1, told());
    let asked = levels.sent(1, &disarm(1, End::Leave)).unwrap();
    assert!(!is_armed(&levels));
    assert!(levels.standing().is_empty(), "anybody can say so");
    assert!(left(&mut levels, 1).is_empty());
    let (end, _) = levels.answered(asked, &refused()).unwrap();
    assert!(disarmed(&end) == (MOTOR.to_vec(), ID, End::Lost));
}

#[test]
fn a_disarm_behind_its_program_is_no_loss_when_it_worked_or_the_program_is_back() {
    let mut levels = armed(1);
    let asked = levels.sent(1, &disarm(2, End::Closed)).unwrap();
    left(&mut levels, 1);
    assert!(levels.answered(asked, &kept(2)).is_none());

    let mut levels = armed(1);
    let asked = levels.sent(1, &disarm(2, End::Leave)).unwrap();
    left(&mut levels, 1);
    levels.tell(2, told());
    let pinged = levels.sent(2, &ping(1)).unwrap();
    assert!(levels.answered(asked, &refused()).is_none());
    levels.answered(pinged, &kept(1));
    assert!(is_armed(&levels));
}

/// What the program had queued is dropped when one of its levels is lost, the disarm of another one with it.
#[test]
fn a_disarm_that_waits_is_made_up_for() {
    let mut levels = armed(1);
    levels.tell(1, told_of(&FAN));
    levels.sent(1, &arm_level(2, &FAN, ID));
    levels.sent(1, &disarm_level(3, &FAN, ID, End::Closed));
    let ends = left(&mut levels, 1);
    let mut levels: Vec<Vec<u32>> = ends.iter().map(|end| disarmed(end).0).collect();
    levels.sort();
    let mut both = [MOTOR.to_vec(), FAN.to_vec()];
    both.sort();
    assert_eq!(levels, both);
}

/// The safe values are not written before the device says so.
#[test]
fn a_disarmed_level_is_free_once_the_device_answered() {
    for answer in [kept(2), not_armed(2, NotArmed::UnknownId)] {
        let mut levels = armed(1);
        let asked = levels.sent(1, &disarm(2, End::Closed)).unwrap();
        assert!(is_armed(&levels));
        assert_eq!(levels.standing().len(), 1);
        levels.answered(asked, &answer);
        assert!(!is_armed(&levels));
        assert!(levels.standing().is_empty());
    }
    // nobody answers a request without a seq
    let mut levels = armed(1);
    assert!(matches!(
        levels.sent(1, &disarm(0, End::Closed)),
        Some(Asked::Gone)
    ));
    assert!(!is_armed(&levels));
}

/// The answer to the disarm comes after the next arm went out.
#[test]
fn a_level_armed_again_behind_its_end_is_a_new_one() {
    let mut levels = armed(1);
    let before = levels.open()[0].id;
    let ended = levels.sent(1, &disarm(2, End::Closed)).unwrap();
    let again = levels.sent(1, &arm(3)).unwrap();
    levels.answered(ended, &kept(2));
    levels.answered(again, &granted(3));
    let list = levels.open();
    assert_eq!(list.len(), 1);
    assert_ne!(list[0].id, before);
    assert_eq!(left(&mut levels, 1).len(), 1);
}

/// A claim of another program goes over no armed level: not over one just asked for, nor over one only pinged through
/// this hub.
#[test]
fn claims_see_the_armed_levels() {
    let mut levels = Levels::default();
    levels.tell(1, told());
    let pinged = levels.sent(1, &ping(1)).unwrap();
    assert!(levels.standing().is_empty(), "anybody can say so");
    levels.tell(2, told_of(&FAN));
    levels.sent(2, &arm_level(1, &FAN, OTHER_ID));
    levels.answered(pinged, &kept(1));
    let standing = levels.standing();
    let seen: Vec<_> = standing.iter().map(|h| (h.tunnel, &h.path)).collect();
    assert_eq!(seen, [(1, &MOTOR.to_vec()), (2, &FAN.to_vec())]);
    let meets = |path: &[u32]| claims::meets(&standing[0], path);
    assert!(meets(&[]) && meets(&[4]), "above it");
    assert!(meets(&MOTOR) && meets(&[4, 1, 7]), "at and under it");
    assert!(!meets(&[4, 2]) && !meets(&[5]), "beside it");
}

/// A program that stopped its pings but stays connected doesn't keep the level from the others for good.
#[test]
fn a_level_whose_time_ran_out_is_in_no_ones_way() {
    let mut levels = armed(1);
    let mut after = |s| standing_after(&mut levels, Duration::from_secs(s));
    assert_eq!((after(0), after(10)), (1, 0));
}

/// After a handover the hub knows the time from what the program told: pings can be further apart than the shortest
/// silence that ends an arming for claims.
#[test]
fn a_level_with_a_long_time_stands_between_its_pings() {
    let mut levels = Levels::default();
    let time = Some(Duration::from_secs(60));
    levels.tell(1, ToldLevel { time, ..told() });
    let asked = levels.sent(1, &ping(1)).unwrap();
    let more = levels.answered(asked, &kept(1));
    assert!(more.is_none(), "nothing left to ask the device");
    let mut after = |s| standing_after(&mut levels, Duration::from_secs(s));
    assert_eq!((after(100), after(121)), (1, 0));
}

#[test]
fn pings_and_ends_are_the_programs_own() {
    let levels = armed(1);
    assert!(levels.is_pinging(1, &ping(2)));
    assert!(levels.is_pinging(1, &disarm(2, End::Closed)));
    assert!(
        !levels.is_pinging(1, &arm(2)),
        "a claim refuses it as a write"
    );
    assert_eq!(levels.arms(1, &arm(2)), Some(&MOTOR[..]));
    assert_eq!(levels.arms(1, &ping(2)), None);
    assert!(!levels.is_pinging(2, &ping(2)));
    assert!(!levels.is_pinging(1, &write_to(2, &MOTOR, Priority::NORMAL)));
}

#[test]
fn a_refused_arm_is_no_armed_level() {
    let mut levels = Levels::default();
    levels.tell(1, told());
    let asked = levels.sent(1, &arm(1)).unwrap();
    levels.answered(asked, &refused());
    assert!(left(&mut levels, 1).is_empty());
}

/// Another program's disarm is still running: the device refuses the repeated arm, and the level stays armed.
#[test]
fn a_repeated_arm_that_is_refused_loses_no_level() {
    let mut levels = armed(1);
    let asked = levels.sent(1, &arm(2)).unwrap();
    levels.answered(asked, &refused());
    assert_eq!(levels.open().len(), 1);
    assert_eq!(levels.standing().len(), 1);
    assert_eq!(left(&mut levels, 1).len(), 1);
}

/// The device ended the level while the repeated arm was on its way, and refuses it: there is no level to go back to.
#[test]
fn a_level_that_ended_before_a_refused_arm_is_over() {
    for is_stopped in [false, true] {
        let mut levels = armed(1);
        let over = if is_stopped {
            let id = levels.open()[0].id;
            assert!(levels.end(id).is_some());
            let (done, _ended) = tokio::sync::oneshot::channel();
            Asked::ByHub { id, done }
        } else {
            levels.sent(1, &ping(2)).unwrap()
        };
        let again = levels.sent(1, &arm(3)).unwrap();
        levels.answered(over, &not_armed(2, NotArmed::UnknownId));
        levels.answered(again, &refused());
        assert!(!is_armed(&levels), "stopped by a person: {is_stopped}");
        assert!(levels.standing().is_empty());
        assert!(left(&mut levels, 1).is_empty());
    }
}

/// The device refuses the disarm and the arm behind it: the level is armed as before.
#[test]
fn a_refused_disarm_and_a_refused_arm_lose_no_level() {
    let mut levels = armed(1);
    let ended = levels.sent(1, &disarm(2, End::Leave)).unwrap();
    let again = levels.sent(1, &arm(3)).unwrap();
    levels.answered(ended, &refused());
    levels.answered(again, &refused());
    assert!(is_armed(&levels));
    assert_eq!(left(&mut levels, 1).len(), 1);
}

/// The device may serve its queue by priority: the end must not pass a request of the program, also not one from
/// before the arm.
#[test]
fn the_end_passes_no_request_of_the_program() {
    let mut levels = armed(1);
    levels.sent(1, &write_to(2, &MOTOR, Priority::LOWEST));
    levels.sent(1, &write_to(3, &MOTOR, Priority::HIGHEST));
    let ends = left(&mut levels, 1);
    assert_eq!(priority(&ends[0]), Priority::LOWEST);

    let mut levels = Levels::default();
    levels.sent(1, &write_to(1, &MOTOR, Priority::LOWEST));
    levels.tell(1, told());
    levels.sent(1, &arm(2));
    let ends = left(&mut levels, 1);
    assert_eq!(priority(&ends[0]), Priority::LOWEST);
}

/// The old connection is read to its end after the new one has begun.
#[test]
fn a_late_request_takes_no_level_back() {
    let mut levels = armed(1);
    levels.tell(1, told_of(&FAN));
    levels.tell(2, told());
    levels.sent(2, &ping(1));
    levels.sent(1, &ping(2));
    levels.sent(1, &arm_level(3, &FAN, ID));
    assert!(left(&mut levels, 1).is_empty(), "the program lives");
    assert_eq!(left(&mut levels, 2).len(), 2);
}

#[test]
fn a_person_stops_the_program_of_the_list() {
    let mut levels = armed(1);
    let id = levels.open()[0].id;
    let request = levels.end(id).unwrap();
    assert!(disarmed(&request) == (MOTOR.to_vec(), ID, End::Stopped));

    let (done, mut ended) = tokio::sync::oneshot::channel();
    let asked = Asked::ByHub { id, done };
    levels.answered(asked, &kept(1));
    assert_eq!(ended.try_recv().unwrap(), Ok(()));
    assert!(!is_armed(&levels));
    assert!(left(&mut levels, 1).is_empty());
}

#[test]
fn a_program_can_not_fill_the_hub() {
    let mut levels = Levels::default();
    let mut told_of_all = Told::default();
    for n in 0..100 {
        told_of_all.tell(1, told_of(&[n]));
        levels.tell(1, told_of(&[n]));
        levels.sent(1, &arm_level(1, &[n], ID));
    }
    told_of_all.tell(2, told());
    assert_eq!(told_of_all.0.len(), LEVELS_PER_TUNNEL_MAX + 1);
    assert_eq!(left(&mut levels, 1).len(), LEVELS_PER_TUNNEL_MAX);
}

#[test]
fn no_text_has_the_id() {
    let mut levels = armed(1);
    let list = format!("{:?}", levels.open());
    assert!(list.contains("bench"), "{list}");
    let id = levels.open()[0].id;
    let (done, mut ended) = tokio::sync::oneshot::channel();
    assert!(levels.end(id).is_some());
    let asked = Asked::ByHub { id, done };
    levels.answered(asked, &refused());
    let error = format!("{:?}", ended.try_recv().unwrap());
    assert!(error.contains("Refused"), "{error}");
    let told = format!("{:?} {:?}", told(), NotEnded::UnknownId);
    for text in [list, error, told] {
        assert!(!text.contains(ID_TEXT), "{text}");
    }
}

/// `kind` for the shared time 0, which is at once, or a later one.
pub(crate) fn at_time(late: bool, kind: RequestKindOwned) -> RequestKindOwned {
    let later = ww_si::origins::UnixMicros::from_raw(1_700_000_000_000_000);
    RequestKindOwned::At {
        t: if late { later } else { AT_ONCE },
        kind: Box::new(kind),
    }
}

/// Every method of the trait in one request.
pub(crate) fn all_calls() -> RequestKindOwned {
    let args = arm_args(ID).to_ww_bytes_owned().unwrap();
    RequestKindOwned::MultiCall {
        multi_idx: MultiIndexOwned::Range(UNib32(0)..UNib32(3)),
        in_each_array_id: None,
        multi_args: MultiArgsOwned::Same(args),
    }
}

/// The level is armed, pinged and disarmed when the device gets the call, or not at all.
#[test]
fn a_call_for_later_or_for_several_is_known() {
    let mut levels = Told::default();
    let trait_at = [4, 1, MOUNT];
    let send = |path: &[u32], kind| request(7, Priority::NORMAL, path, kind);
    let calls = [
        (calls::ARM, call_kind(&arm_args(ID))),
        (calls::PING, call_kind(&PingArgs { id: ID })),
        (
            calls::DISARM,
            call_kind(&DisarmArgs {
                id: ID,
                how: End::Closed,
            }),
        ),
    ];
    let mut late = vec![
        send(&trait_at, all_calls()),
        send(&trait_at, at_time(true, all_calls())),
    ];
    for (method, kind) in calls {
        let path = call_path(&MOTOR, MOUNT, method);
        assert_eq!(levels.late(1, &send(&path, kind.clone())), None, "at once");
        late.push(send(&path, at_time(true, kind.clone())));
        late.push(send(&path, at_time(false, kind)));
    }
    let known = |levels: &Told, tunnel| -> Vec<Option<u32>> {
        late.iter().map(|call| levels.late(tunnel, call)).collect()
    };
    assert_eq!(known(&levels, 1), vec![None; late.len()], "not told");
    levels.tell(1, told());
    assert_eq!(known(&levels, 1), vec![Some(7); late.len()]);
    assert_eq!(known(&levels, 2), vec![None; late.len()]);

    // the same for other items of the level
    let data = TailBytesOwned(vec![1]);
    let write = at_time(true, RequestKindOwned::Write { data });
    assert_eq!(levels.late(1, &send(&trait_at, write)), None);
    let beside = call_path(&MOTOR, 8, 0);
    let call = at_time(true, call_kind(&PingArgs { id: ID }));
    assert_eq!(levels.late(1, &send(&beside, call)), None);
    assert_eq!(levels.late(1, &send(&MOTOR, all_calls())), None, "0 to 2");
}

/// The words of the device's own refusal, under the seq of the program.
#[test]
fn a_late_call_is_refused_as_the_device_does() {
    let reply = late_reply(7);
    let event = Event::from_ww_bytes(&reply).unwrap();
    assert_eq!(event.seq.0, 7);
    let error = event.result.expect_err("refused");
    let expected = arming_refusal();
    assert_eq!(error.err_seq(), err_seq::ARM_AT_ONCE);
    assert_eq!(
        format!("{:?}", error.kind()),
        format!("{:?}", expected.kind())
    );
}

fn item(id: u32, kind: ApiItemKindOwned, multiplicity: Multiplicity) -> ApiItemOwned {
    ApiItemOwned {
        id: UNib32(id),
        kind,
        multiplicity,
        since: None,
        ident: format!("item_{id}"),
        docs: vec![],
        optional: None,
        meta: None,
        identity: None,
    }
}

fn of_trait(trait_idx: u32, omitted: Option<Vec<UNib32>>) -> ApiItemKindOwned {
    ApiItemKindOwned::Trait {
        trait_idx: UNib32(trait_idx),
        omitted,
    }
}

fn level_of(crate_idx: u32, name: &str, items: Vec<ApiItemOwned>) -> ApiLevelOwned {
    ApiLevelOwned {
        docs: vec![],
        crate_idx: UNib32(crate_idx),
        trait_name: name.into(),
        items,
        compact_id: None,
        meta: None,
    }
}

const ARRAY: Multiplicity = Multiplicity::Array {
    index_type_idx: None,
};

/// An API with the trait in the level [MOTOR], an element of the array 4, and in [FAN]. Also: a level 7 that leaves the
/// trait out, a mount slot 8, and a level 9 whose trait wasn't found. `found`: whether `ww_arming` was.
pub(crate) fn api(found: bool) -> ApiBundleOwned {
    let in_line = |crate_idx, level| ApiLevelLocationOwned::InLine {
        level,
        crate_idx: UNib32(crate_idx),
    };
    let skipped = |crate_idx, name: &str| ApiLevelLocationOwned::SkippedFullVersion {
        crate_idx: UNib32(crate_idx),
        trait_name: name.into(),
        signature: vec![],
    };
    let arming = match found {
        true => in_line(1, level_of(1, "Arming", vec![])),
        false => skipped(1, "Arming"),
    };
    let other = in_line(0, level_of(0, "Arming", vec![]));
    let motor = vec![
        item(MOUNT, of_trait(0, None), Multiplicity::Flat),
        item(MOUNT + 1, of_trait(1, None), Multiplicity::Flat),
    ];
    let motor = in_line(0, level_of(0, "Motor", motor));
    let slot = ApiItemKindOwned::Mount {
        expects: None,
        presence_ty: TypeOwned::Bool,
    };
    let left_out = Some(vec![UNib32(MOUNT)]);
    let root = vec![
        item(4, of_trait(2, None), ARRAY),
        item(FAN[0], of_trait(2, None), Multiplicity::Flat),
        item(7, of_trait(2, left_out), Multiplicity::Flat),
        item(8, slot, Multiplicity::Flat),
        item(9, of_trait(3, None), Multiplicity::Flat),
        item(10, of_trait(2, None), Multiplicity::Flat),
    ];
    let version = |name| FullVersion::new(name, Version::new(1, 0, 0)).make_owned();
    ApiBundleOwned {
        magic: MAGIC,
        ww_self_version: VERSION,
        root: level_of(0, "Machine", root),
        types: vec![],
        traits: vec![arming, other, motor, skipped(0, "Unfound")],
        ext_crates: vec![version("machine_api"), version("ww_arming")],
        root_omitted: Some(vec![UNib32(10)]),
        wire: None,
        ext_wire: None,
        settings: None,
        moved_types: None,
        detail: None,
        short_name: None,
        bus: None,
    }
}

#[test]
fn the_api_says_where_the_trait_is() {
    for found in [true, false] {
        let api = api(found);
        let has = |path: &[u32]| has_trait(&api, path);
        assert_eq!(has(&[4, 1, MOUNT]), Some(true));
        assert_eq!(has(&[6, MOUNT]), Some(true));
        assert_eq!(has(&[6, MOUNT + 1]), Some(false), "of another crate");
        assert_eq!(has(&[6, 9]), Some(false), "no such item");
        assert_eq!(has(&[6]), Some(false), "another trait");
        assert_eq!(has(&[4]), Some(false), "all of the array");
        assert_eq!(has(&[5, MOUNT]), Some(false));
        assert_eq!(has(&[]), Some(false));
        assert_eq!(has(&[7, MOUNT]), Some(false), "left out by the device");
        assert_eq!(has(&[10, MOUNT]), Some(false), "a level left out");
        assert_eq!(has(&[8, 0, MOUNT]), None, "of the mounted device");
        assert_eq!(has(&[9, MOUNT]), None, "nobody knows what is in it");
    }
}

/// After a reconnect a ping can come before what its program tells.
#[test]
fn the_api_names_the_calls_nobody_told_of() {
    let api = api(true);
    let call = |method| Target::At(call_path(&MOTOR, MOUNT, method));
    let seen = |target: &Target| to_claims(None, target, Some(&api));
    assert!(matches!(seen(&call(calls::PING)), Some(ToClaims::Own)));
    assert!(matches!(seen(&call(calls::DISARM)), Some(ToClaims::Own)));
    assert!(seen(&call(3)).is_none(), "its state");
    let Some(ToClaims::Arms(level)) = seen(&call(calls::ARM)) else {
        panic!("an arm");
    };
    assert_eq!(level, Target::Under(MOTOR.to_vec()));
    let beside = Target::At(call_path(&MOTOR, MOUNT + 1, calls::PING));
    assert!(seen(&beside).is_none());
    assert!(to_claims(None, &call(calls::PING), None).is_none());
    let several = Target::Under(vec![4, 1, MOUNT]);
    assert!(seen(&several).is_none());
}

/// What a program sends that has the level in a slot of a module in a mount slot.
fn in_slot(request: &[u8]) -> Vec<u8> {
    tagged(request, &tags(&[1, 2]))
}

/// `tunnel` armed [MOTOR] in a mount slot.
fn armed_in_slot(tunnel: u32) -> Levels {
    let mut levels = Levels::default();
    levels.tell(tunnel, told());
    let asked = levels.sent(tunnel, &in_slot(&arm(1)));
    levels.answered(asked.expect("a call the hub knows"), &granted(1));
    assert!(is_armed(&levels));
    levels
}

/// Claims let the pings pass and stop the arm, and what the hub sends for the program or a person reaches the slot.
#[test]
fn a_level_in_a_mount_slot_is_one_as_any_other() {
    let mut levels = armed_in_slot(1);
    assert!(levels.is_pinging(1, &in_slot(&ping(2))));
    assert!(levels.is_pinging(1, &in_slot(&disarm(2, End::Closed))));
    assert!(!levels.is_pinging(1, &in_slot(&arm(2))));
    assert_eq!(levels.arms(1, &in_slot(&arm(2))), Some(&MOTOR[..]));
    assert_eq!(levels.standing().len(), 1, "in the way of claims");
    let asked = levels.sent(1, &in_slot(&ping(2))).unwrap();
    levels.answered(asked, &kept(2));
    assert_eq!(levels.open().len(), 1, "the same level");

    let id = levels.open()[0].id;
    let stop = levels.end(id).unwrap();
    let lost = left(&mut levels, 1);
    assert_eq!(lost.len(), 1);
    for (end, how) in [(&stop, End::Stopped), (&lost[0], End::Lost)] {
        assert!(disarmed(end) == (MOTOR.to_vec(), ID, how));
        assert_eq!(Tags::of_request(end), tags(&[1, 2]));
    }
}

#[test]
fn a_call_for_later_in_a_mount_slot_is_known() {
    let mut levels = Told::default();
    levels.tell(1, told());
    let trait_at = [MOTOR[0], MOTOR[1], MOUNT];
    let arm_at = call_path(&MOTOR, MOUNT, calls::ARM);
    let slot = tags(&[1]);
    let send = |path: &[u32], kind| request(7, Priority::NORMAL, path, kind);
    let several = slot.wrap(all_calls());
    let one = slot.wrap(call_kind(&arm_args(ID)));
    assert_eq!(levels.late(1, &send(&trait_at, several.clone())), Some(7));
    let later = send(&trait_at, at_time(true, several));
    assert_eq!(levels.late(1, &later), Some(7));
    let later = send(&arm_at, at_time(true, one.clone()));
    assert_eq!(levels.late(1, &later), Some(7));
    assert_eq!(levels.late(1, &send(&arm_at, one)), None, "at once");
}

/// The module with the level is gone: nothing is left to disarm, whatever the program asked for.
#[test]
fn a_level_ends_with_its_module() {
    for asks in [arm(2), ping(2), disarm(2, End::Closed)] {
        let mut levels = armed_in_slot(1);
        let asked = levels.sent(1, &in_slot(&asks)).unwrap();
        levels.answered(asked, &changed(2));
        assert!(!is_armed(&levels));
        assert!(levels.standing().is_empty());
        assert!(left(&mut levels, 1).is_empty());
    }
}

/// The program goes on with the next module of the slot. A late answer about the one before changes nothing there.
#[test]
fn a_level_of_the_next_module_is_another_one() {
    let mut levels = armed_in_slot(1);
    let late = levels.sent(1, &in_slot(&ping(2))).unwrap();
    let next = tags(&[1, 3]);
    let asked = levels.sent(1, &tagged(&arm(3), &next)).unwrap();
    levels.answered(late, &changed(2));
    levels.answered(asked, &granted(3));
    assert_eq!(levels.open().len(), 1);
    let lost = left(&mut levels, 1);
    assert_eq!(lost.len(), 1);
    assert_eq!(Tags::of_request(&lost[0]), next);

    // granted before the hub heard that the first one is gone
    let mut levels = armed_in_slot(1);
    let asked = levels.sent(1, &tagged(&arm(2), &next)).unwrap();
    levels.answered(asked, &granted(2));
    assert_eq!(levels.open().len(), 1);
    assert_eq!(left(&mut levels, 1).len(), 1);
}

/// What a request in a mount slot acts on, plain and for later.
#[test]
fn acts_are_the_ones_inside_the_slot() {
    let slot = tags(&[1, 2]);
    let act = |kind| {
        let sent = request(1, Priority::NORMAL, &[4, 1], kind);
        Acts::of(&sent, Some(vec![4, 1]))
    };
    let write = || {
        let data = TailBytesOwned(vec![1]);
        slot.wrap(RequestKindOwned::Write { data })
    };
    let later = RequestKindOwned::At {
        t: AT_ONCE,
        kind: Box::new(write()),
    };
    for acts in [act(write()), act(later)] {
        assert!(acts.reaches(&[4]), "in the level");
        assert!(!acts.reaches(&[5]), "beside it");
        assert!(!acts.reaches(&[4, 2]), "beside it");
    }
}
