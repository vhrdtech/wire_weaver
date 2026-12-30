use super::*;
use crate::envelope;
use crate::holds::Holds;
use wire_weaver::shrink_wrap::tail_bytes::{TailBytes, TailBytesOwned};
use wire_weaver::shrink_wrap::{SerializeShrinkWrap, SerializeShrinkWrapOwned, UVlq32};
use ww_arming::calls::ArmArgsOwned;
use ww_arming::{End, Granted, NotArmed, TakeOwned};
use ww_client_server::{Event, EventKind, Priority, RequestKindOwned};

const ID: ArmId = ArmId::from_random(7_340_912_655_113);
const MOTOR: [u32; 2] = [4, 1];
const MOUNT: u32 = 3;

fn told() -> ToldLevel {
    ToldLevel {
        level: MOTOR.to_vec(),
        mount: MOUNT,
        who: "bench".into(),
        time: Some(Duration::from_millis(500)),
    }
}

fn call(method: u32, args: Vec<u8>) -> Vec<u8> {
    let path = call_path(&MOTOR, MOUNT, method);
    let args = TailBytesOwned(args);
    envelope::request(&path, Priority::NORMAL, RequestKindOwned::Call { args }).unwrap()
}

fn arm() -> Vec<u8> {
    let take = TakeOwned {
        time: None,
        who: "bench".into(),
    };
    let args = ArmArgsOwned { id: ID, take };
    call(calls::ARM, args.to_ww_bytes_owned().unwrap())
}

fn ping() -> Vec<u8> {
    let args = PingArgs { id: ID };
    call(calls::PING, args.to_ww_bytes_owned().unwrap())
}

fn answer(value: Vec<u8>) -> Vec<u8> {
    let event = Event {
        seq: UVlq32(1),
        result: Ok(EventKind::Value {
            data: TailBytes(&value),
        }),
    };
    let mut buf = [0; 64];
    event.to_ww_bytes(&mut buf).unwrap().to_vec()
}

fn granted() -> Vec<u8> {
    let granted = Granted {
        time: Millis::new(UNib32(500)),
        keeps_going: false,
    };
    answer(granted.to_ww_bytes_owned().unwrap())
}

/// A level that the program behind tunnel 1 armed.
fn armed() -> Holds {
    let mut holds = Holds::default();
    holds.tell(1, told());
    let asked = holds.sent(1, &arm()).expect("a call the hub knows");
    assert!(
        holds.open(Listed::Armed).is_empty(),
        "the device didn't answer"
    );
    holds.answered(asked, &granted(), true);
    holds
}

fn disarmed(request: &[u8]) -> (ArmId, End) {
    let mut told_levels = Told::default();
    told_levels.tell(1, told());
    let request = Request::from_ww_bytes(request).unwrap();
    let (_, call) = told_levels.call(1, &request).unwrap();
    assert!(matches!(call, ArmingCall::Disarm { .. }));
    let RequestKind::Call { args } = request.kind else {
        panic!("not a call");
    };
    let args = DisarmArgs::from_ww_bytes(args.0).unwrap();
    (args.id, args.how)
}

#[test]
fn a_program_that_left_is_disarmed_as_lost() {
    let mut holds = armed();
    assert!(holds.left(2, |_| None).is_empty());
    let ends = holds.left(1, |_| None);
    assert_eq!(ends.len(), 1);
    assert!(disarmed(&ends[0]) == (ID, End::Lost));
    assert!(holds.open(Listed::Armed).is_empty());
}

/// The next hub never saw the arming.
#[test]
fn a_ping_tells_whose_level_it_is() {
    let mut holds = Holds::default();
    assert!(holds.sent(1, &ping()).is_none(), "an ordinary call");
    holds.tell(1, told());
    assert!(
        holds.sent(2, &ping()).is_none(),
        "the other one told nothing"
    );
    let asked = holds.sent(1, &ping()).unwrap();
    let kept: Result<(), NotArmed> = Ok(());
    holds.answered(asked, &answer(kept.to_ww_bytes_owned().unwrap()), true);
    let list = holds.open(Listed::Armed);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].who, "bench");
    assert_eq!(list[0].time, Some(Duration::from_millis(500)));
    let text = format!("{list:?}");
    assert!(!text.contains("7340912655113"), "{text}");
}

#[test]
fn a_ping_the_device_refused_ends_it() {
    let mut holds = armed();
    let asked = holds.sent(1, &ping()).unwrap();
    let over: Result<(), NotArmed> = Err(NotArmed::UnknownId);
    holds.answered(asked, &answer(over.to_ww_bytes_owned().unwrap()), true);
    assert!(holds.left(1, |_| None).is_empty());
}

/// What a person stops is in the list it came from, and a hold's number stops no program that armed a level.
#[test]
fn a_person_stops_the_program_of_the_list() {
    let holds = armed();
    assert!(holds.list().is_empty(), "it is no hold");
    let id = holds.open(Listed::Armed)[0].id;
    assert!(holds.end(Listed::Held, id).is_none());
    let (request, _) = holds.end(Listed::Armed, id).unwrap();
    assert!(disarmed(&request) == (ID, End::Stopped));
}

#[test]
fn pings_and_ends_are_the_programs_own() {
    let holds = armed();
    assert!(holds.is_pinging(1, &ping()));
    assert!(
        !holds.is_pinging(1, &arm()),
        "a claim refuses it as a write"
    );
    assert!(!holds.is_pinging(2, &ping()));
}

#[test]
fn a_program_can_not_fill_the_hub() {
    let mut levels = Told::default();
    for n in 0..100 {
        let level = vec![n];
        levels.tell(1, ToldLevel { level, ..told() });
    }
    levels.tell(2, told());
    assert_eq!(levels.0.len(), LEVELS_PER_TUNNEL_MAX + 1);
}
