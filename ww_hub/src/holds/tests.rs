//! What the hub knows of the holds that pass it, from the requests and the device's answers alone.

use wire_weaver::shrink_wrap::tail_bytes::{TailBytes, TailBytesOwned};
use wire_weaver::shrink_wrap::{SerializeShrinkWrap, UVlq32};
use ww_client_server::{Error, resource_path};
use ww_si::Millis;

use super::*;
use crate::in_slot::tests::{changed, tagged, tags};

/// The secret of the hold tests.
pub(crate) const TOKEN: HoldToken = HoldToken::from_random(7_340_912_655_113);

fn send(seq: u32, priority: Priority, path: PathKindOwned, kind: RequestKindOwned) -> Vec<u8> {
    RequestOwned {
        seq: UVlq32Backfill(seq),
        priority: priority.to_wire(),
        context: None,
        path_kind: path,
        kind,
    }
    .to_ww_bytes_owned()
    .unwrap()
}

fn at(level: u32) -> PathKindOwned {
    under([level])
}

fn under<const N: usize>(path: [u32; N]) -> PathKindOwned {
    PathKindOwned::Absolute {
        path: resource_path(path).to_vec(),
    }
}

/// A hold request to `level`.
pub(crate) fn hold(seq: u32, level: u32, op: HoldOpOwned) -> Vec<u8> {
    let kind = RequestKindOwned::from_hold(op);
    send(seq, Priority::NORMAL, at(level), kind)
}

pub(crate) fn take(token: HoldToken) -> HoldOpOwned {
    HoldOpOwned::Take {
        token,
        time: None,
        who: "bench".into(),
    }
}

/// A write of the property at `path`, of its own number.
pub(crate) fn write(seq: u32, path: u32) -> Vec<u8> {
    write_at(seq, path, Priority::NORMAL)
}

fn write_at(seq: u32, path: u32, priority: Priority) -> Vec<u8> {
    let data = TailBytesOwned(vec![path as u8]);
    send(seq, priority, at(path), RequestKindOwned::Write { data })
}

/// The device's answer with this value.
pub(crate) fn answer(seq: u32, value: &impl SerializeShrinkWrap) -> Vec<u8> {
    let mut value_buf = [0; 64];
    let data = TailBytes(value.to_ww_bytes(&mut value_buf).unwrap());
    let event = Event {
        seq: UVlq32(seq),
        result: Ok(EventKind::Value { data }),
    };
    let mut buf = [0; 80];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

pub(crate) fn granted(seq: u32) -> Vec<u8> {
    let time = Millis::new(UNib32(500));
    answer(seq, &HoldGranted { time })
}

fn refused() -> Vec<u8> {
    let event = Event {
        seq: UVlq32(1),
        result: Err(Error::not_supported(1)),
    };
    let mut buf = [0; 80];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

/// The token and the priority of a request that tells the device a holder is lost.
#[track_caller]
pub(crate) fn lost(request: &[u8]) -> (HoldToken, Priority) {
    let priority = Request::peek_priority(request).unwrap();
    let request = Request::from_ww_bytes(request).unwrap();
    let kind = request.kind.innermost().unwrap();
    match kind.hold().expect("about a hold") {
        HoldOp::End {
            token,
            how: HoldEnd::Lost,
        } => (token, priority),
        other => panic!("{other:?} instead of the end of a lost hold"),
    }
}

/// The ends of `tunnel`'s holds, without the API of the device.
fn left(holds: &mut Holds, tunnel: u32) -> Vec<Vec<u8>> {
    holds.left(tunnel, |place| match place {
        Place::Absolute(path) => Some(path.clone()),
        Place::Trait(..) => None,
    })
}

/// A level named by its trait, as a request has it.
fn by_trait() -> PathKindOwned {
    PathKindOwned::GlobalFull {
        gid: ww_hub_api::HUB_FULL_GID.make_owned(),
        trait_name: "Motor".into(),
        path_from_trait: vec![],
    }
}

/// How many holds stand in the way of a claim once the PC slept for `slept`.
fn standing_after(holds: &mut Holds, slept: Duration) -> usize {
    holds.sleep_for_test(Arc::new(std::sync::Mutex::new(slept)));
    holds.standing(|_| None).len()
}

/// `tunnel` takes the hold on level 4 and the device grants it.
fn holding(tunnel: u32) -> Holds {
    let mut holds = Holds::default();
    let asked = holds.sent(tunnel, &hold(1, 4, take(TOKEN))).unwrap();
    holds.answered(asked, &granted(1), true);
    holds
}

#[test]
fn a_program_that_left_loses_its_own_holds() {
    let other = HoldToken::from_random(50);
    let mut holds = holding(1);
    holds.sent(1, &hold(2, 4, take(TOKEN)));
    holds.sent(2, &hold(1, 5, take(other)));
    let ends = left(&mut holds, 1);
    assert_eq!(ends.len(), 1, "a take sent again is one hold");
    assert!(lost(&ends[0]) == (TOKEN, Priority::NORMAL));
    let ends = left(&mut holds, 2);
    assert!(lost(&ends[0]).0 == other);
    assert!(left(&mut holds, 2).is_empty());
}

#[test]
fn a_hold_goes_on_through_a_new_connection() {
    let mut holds = holding(1);
    let asked = holds.sent(2, &hold(1, 4, HoldOpOwned::Feed { token: TOKEN }));
    holds.answered(asked.unwrap(), &answer(1, &HoldState::Held), true);
    assert!(left(&mut holds, 1).is_empty(), "the program is still there");
    let listed = holds.list();
    assert_eq!((listed[0].tunnel, listed[0].who.as_str()), (2, "bench"));
    assert_eq!(left(&mut holds, 2).len(), 1);
}

/// One token for all holds of a program: a level it feeds through a new connection takes the others along, and each
/// ends by itself.
#[test]
fn a_program_loses_all_its_levels_children_first() {
    let kind = |op| RequestKindOwned::from_hold(op);
    let mut holds = holding(1);
    let child = send(2, Priority::LOWEST, under([4, 0, 2]), kind(take(TOKEN)));
    holds.sent(1, &child);
    holds.sent(1, &hold(3, 6, take(TOKEN)));
    let how = HoldEnd::Closed;
    holds.sent(1, &hold(4, 6, HoldOpOwned::End { token: TOKEN, how }));
    holds.sent(2, &hold(1, 4, HoldOpOwned::Feed { token: TOKEN }));
    assert!(left(&mut holds, 1).is_empty(), "all of them moved");
    let ends = left(&mut holds, 2);
    let levels: Vec<Vec<u32>> = ends
        .iter()
        .map(|end| {
            let lowest = (TOKEN, Priority::LOWEST);
            assert!(lost(end) == lowest, "one priority keeps the order");
            let end = Request::from_ww_bytes(end).unwrap();
            let PathKindOwned::Absolute { path } = end.path_kind.make_owned().unwrap() else {
                panic!("another path");
            };
            path.iter().map(|n| n.get().0).collect()
        })
        .collect();
    assert_eq!(levels, [vec![4, 0, 2], vec![4]], "6 ended before");
}

/// After a handover the new hub never saw the take.
#[test]
fn a_sign_of_life_makes_a_hold_known() {
    let mut holds = Holds::default();
    let feed = hold(1, 4, HoldOpOwned::Feed { token: TOKEN });
    let asked = holds.sent(1, &feed).unwrap();
    assert!(holds.list().is_empty(), "the device didn't say so yet");
    holds.answered(asked, &answer(1, &HoldState::Held), true);
    assert_eq!(holds.list()[0].path, Some(vec![4]));
    let asked = holds.sent(1, &feed).unwrap();
    holds.answered(asked, &answer(2, &HoldState::NotHeld), true);
    assert!(holds.list().is_empty());
    assert!(left(&mut holds, 1).is_empty());
}

#[test]
fn a_hold_the_program_ended_is_not_lost() {
    let end = |how| hold(2, 4, HoldOpOwned::End { token: TOKEN, how });
    let mut holds = holding(1);
    let asked = holds.sent(1, &end(HoldEnd::Closed)).unwrap();
    // it leaves before the answer
    assert!(left(&mut holds, 1).is_empty());
    holds.answered(asked, &refused(), false);
    assert!(left(&mut holds, 1).is_empty());

    let mut holds = holding(1);
    let asked = holds.sent(1, &end(HoldEnd::Leave)).unwrap();
    holds.answered(asked, &refused(), true);
    assert_eq!(
        left(&mut holds, 1).len(),
        1,
        "the device keeps a hold it refused"
    );
}

/// A claim of another program goes over no hold: not over one just asked for, nor over one only fed through this hub.
#[test]
fn claims_see_the_holds() {
    let level = |place: &Place| match place {
        Place::Absolute(path) => Some(path.clone()),
        Place::Trait(..) => None,
    };
    let mut holds = Holds::default();
    let feed = hold(1, 5, HoldOpOwned::Feed { token: TOKEN });
    let fed = holds.sent(1, &feed).unwrap();
    assert!(holds.standing(level).is_empty(), "anybody can say so");
    holds.sent(2, &hold(1, 4, take(HoldToken::from_random(1))));
    holds.answered(fed, &answer(1, &HoldState::Held), true);
    let standing = holds.standing(level);
    let seen: Vec<_> = standing.iter().map(|h| (h.tunnel, &h.path)).collect();
    assert_eq!(seen, [(1, &Some(vec![5])), (2, &Some(vec![4]))]);
}

/// A program that stopped its signs of life but stays connected doesn't keep the level from the others for good.
#[test]
fn a_hold_that_ran_out_is_in_no_ones_way() {
    let mut holds = holding(1);
    let mut after = |s| standing_after(&mut holds, Duration::from_secs(s));
    assert_eq!((after(0), after(10)), (1, 0));
}

#[test]
fn only_the_holder_passes_claims() {
    let how = HoldEnd::Closed;
    assert!(is_holders_own(&hold(
        1,
        4,
        HoldOpOwned::Feed { token: TOKEN }
    )));
    assert!(is_holders_own(&hold(
        1,
        4,
        HoldOpOwned::End { token: TOKEN, how }
    )));
    let writes = vec![];
    assert!(is_holders_own(&hold(
        1,
        4,
        HoldOpOwned::Values {
            token: TOKEN,
            writes
        }
    )));
    assert!(!is_holders_own(&hold(1, 4, take(TOKEN))));
    assert!(!is_holders_own(&hold(1, 4, HoldOpOwned::Describe)));
    assert!(!is_holders_own(&write(1, 4)));
}

#[test]
fn a_refused_take_is_no_hold() {
    let mut holds = Holds::default();
    let asked = holds.sent(1, &hold(1, 4, take(TOKEN))).unwrap();
    holds.answered(asked, &refused(), true);
    assert!(left(&mut holds, 1).is_empty());
}

/// The device may serve its queue by priority: the end must not pass a request of the program.
#[test]
fn the_end_passes_no_request_of_the_program() {
    let mut holds = holding(1);
    holds.sent(1, &write_at(2, 4, Priority::LOWEST));
    holds.sent(1, &write_at(3, 4, Priority::HIGHEST));
    let ends = left(&mut holds, 1);
    assert!(lost(&ends[0]) == (TOKEN, Priority::LOWEST));
}

#[test]
fn a_level_named_by_its_trait_ends_by_it() {
    let mut holds = Holds::default();
    let kind = RequestKindOwned::from_hold(take(TOKEN));
    let request = send(1, Priority::NORMAL, by_trait(), kind);
    let asked = holds.sent(1, &request).unwrap();
    holds.answered(asked, &granted(1), true);
    assert_eq!(holds.list()[0].path, None);
    let ends = left(&mut holds, 1);
    let end = Request::from_ww_bytes(&ends[0]).unwrap();
    let PathKindOwned::GlobalFull { trait_name, .. } = end.path_kind.make_owned().unwrap() else {
        panic!("another path");
    };
    assert_eq!(trait_name, "Motor");
}

#[test]
fn a_program_can_not_fill_the_hub() {
    let mut holds = Holds::default();
    for level in 0..100 {
        holds.sent(1, &hold(1, level, take(TOKEN)));
    }
    assert_eq!(left(&mut holds, 1).len(), HOLDS_PER_TUNNEL_MAX);
}

#[test]
fn a_list_shows_no_token() {
    let list = format!("{:?}", holding(1).list());
    assert!(list.contains("bench"), "{list}");
    assert!(!list.contains("7340912655113"), "{list}");
    assert!(!list.contains("token"), "{list}");
}

/// A device acts on a level at its end: the supply above a motor must not go off before the motor's ramp.
#[test]
fn a_level_named_by_its_trait_ends_before_the_ones_above_it() {
    let both = || {
        let mut holds = holding(1);
        let kind = RequestKindOwned::from_hold(take(TOKEN));
        holds.sent(1, &send(2, Priority::NORMAL, by_trait(), kind));
        assert!(holds.needs_api());
        holds
    };
    let absolute = |end: &Vec<u8>| {
        let request = Request::from_ww_bytes(end).unwrap();
        matches!(
            request.path_kind.make_owned(),
            Ok(PathKindOwned::Absolute { .. })
        )
    };
    let order = |ends: Vec<Vec<u8>>| ends.iter().map(absolute).collect::<Vec<_>>();
    assert_eq!(
        order(left(&mut both(), 1)),
        [false, true],
        "not known where"
    );
    let above = |place: &Place| match place {
        Place::Absolute(path) => Some(path.clone()),
        Place::Trait(..) => Some(vec![]),
    };
    assert_eq!(order(both().left(1, above)), [true, false], "over level 4");
}

/// After a handover the hub knows a hold by its signs of life, which can be further apart than [SILENCE_MAX].
#[test]
fn a_hold_with_a_long_time_stands_between_its_signs() {
    let terms = |time_max| ww_client_server::hold::HoldDescription {
        terms: Some(ww_client_server::hold::HoldTerms {
            required: false,
            keep_going: false,
            time: Millis::new(UNib32(500)),
            time_max: Millis::new(UNib32(time_max)),
            without_host: ww_client_server::hold::WithoutHost::Stop,
        }),
        holder: None,
        last: None,
        values: wire_weaver::shrink_wrap::RefVec::Slice { slice: &[] },
    };
    let mut holds = Holds::default();
    let feed = hold(1, 4, HoldOpOwned::Feed { token: TOKEN });
    let asked = holds.sent(1, &feed).unwrap();
    let (_, terms_asked) = holds
        .answered(asked, &answer(1, &HoldState::Held), true)
        .expect("asks for the time");
    let after = |holds: &mut Holds, s| standing_after(holds, Duration::from_secs(s));
    assert_eq!(after(&mut holds, 3600), 1, "no answer yet");
    holds.answered(terms_asked, &answer(1, &terms(60_000)), true);
    assert_eq!((after(&mut holds, 100), after(&mut holds, 121)), (1, 0));
}

/// The old connection is read to its end after the new one has begun.
#[test]
fn a_late_request_takes_no_hold_back() {
    let feed = hold(1, 4, HoldOpOwned::Feed { token: TOKEN });
    let mut holds = holding(1);
    holds.sent(2, &feed);
    holds.sent(1, &feed);
    holds.sent(1, &hold(2, 5, take(TOKEN)));
    assert!(left(&mut holds, 1).is_empty(), "the program lives");
    assert_eq!(left(&mut holds, 2).len(), 2);
}

/// A level under it still acts: the device refuses the repeated take, and the hold goes on.
#[test]
fn a_repeated_take_that_is_refused_loses_no_hold() {
    let mut holds = holding(1);
    let asked = holds.sent(1, &hold(2, 4, take(TOKEN))).unwrap();
    holds.answered(asked, &refused(), true);
    assert_eq!(holds.list().len(), 1);
    assert_eq!(holds.standing(|_| None).len(), 1);
    assert_eq!(left(&mut holds, 1).len(), 1);
}

/// What the program sent before the take can still wait on the device.
#[test]
fn the_end_passes_no_request_from_before_the_take() {
    let mut holds = Holds::default();
    holds.sent(1, &write_at(1, 4, Priority::LOWEST));
    holds.sent(1, &hold(2, 4, take(TOKEN)));
    let ends = left(&mut holds, 1);
    assert!(lost(&ends[0]) == (TOKEN, Priority::LOWEST));
}

/// What a program sends that has level 4 in a mount slot.
fn in_slot(request: &[u8]) -> Vec<u8> {
    tagged(request, &tags(&[1]))
}

/// `tunnel` holds level 4 in a mount slot.
fn holding_in_slot(tunnel: u32) -> Holds {
    let mut holds = Holds::default();
    let asked = holds.sent(tunnel, &in_slot(&hold(1, 4, take(TOKEN))));
    holds.answered(asked.unwrap(), &granted(1), true);
    holds
}

#[test]
fn a_hold_in_a_mount_slot_is_one_as_any_other() {
    let mut holds = holding_in_slot(1);
    assert_eq!(holds.list()[0].path, Some(vec![4]));
    assert_eq!(holds.standing(|_| None).len(), 1, "in the way of claims");
    let feed = in_slot(&hold(2, 4, HoldOpOwned::Feed { token: TOKEN }));
    assert!(is_holders_own(&feed));
    assert!(!is_holders_own(&in_slot(&hold(2, 4, take(TOKEN)))));
    let asked = holds.sent(1, &feed).unwrap();
    holds.answered(asked, &answer(2, &HoldState::Held), true);
    assert_eq!(holds.list().len(), 1, "the same hold");
    let ends = left(&mut holds, 1);
    assert_eq!(ends.len(), 1);
    assert!(lost(&ends[0]).0 == TOKEN);
    assert_eq!(Tags::of_request(&ends[0]), tags(&[1]));
}

/// The hub asks for the time of a hold it only saw a sign of life of: in the slot too.
#[test]
fn the_time_of_a_hold_in_a_mount_slot_is_asked_there() {
    let mut holds = Holds::default();
    let feed = in_slot(&hold(1, 4, HoldOpOwned::Feed { token: TOKEN }));
    let asked = holds.sent(1, &feed).unwrap();
    let held = answer(1, &HoldState::Held);
    let (describe, _) = holds.answered(asked, &held, true).unwrap();
    assert_eq!(Tags::of_request(&describe), tags(&[1]));
}

#[test]
fn a_hold_ends_with_its_module() {
    let how = HoldEnd::Closed;
    let end = HoldOpOwned::End { token: TOKEN, how };
    for op in [take(TOKEN), HoldOpOwned::Feed { token: TOKEN }, end] {
        let mut holds = holding_in_slot(1);
        let asked = holds.sent(1, &in_slot(&hold(2, 4, op))).unwrap();
        holds.answered(asked, &changed(2), true);
        assert!(holds.list().is_empty());
        assert!(left(&mut holds, 1).is_empty());
    }
}

/// What a request in a mount slot acts on, plain and for later.
#[test]
fn acts_are_the_ones_inside_the_slot() {
    let slot = tags(&[1, 2]);
    let act = |kind| {
        let request = send(1, Priority::NORMAL, under([4, 1]), kind);
        Acts::of(&request, Some(vec![4, 1]))
    };
    let write = || {
        let data = TailBytesOwned(vec![1]);
        slot.wrap(RequestKindOwned::Write { data })
    };
    let later = RequestKindOwned::At {
        t: ww_client_server::timed::AT_ONCE,
        kind: Box::new(write()),
    };
    for acts in [act(write()), act(later)] {
        assert!(acts.reaches(&[4]), "in the level");
        assert!(!acts.reaches(&[5]), "beside it");
        assert!(!acts.reaches(&[4, 2]), "beside it");
    }
}
