//! What `ww_codegen!` generates for levels with a declaration. Most tests have the server alone and set the gate as
//! `ww_device::lifecycle` does; the last ones put it behind a device's link and holds, on a clock set by hand.

use crate::engine_tests::{BlockingServer, blocking_link_up, blocking_server, hold, receive, take};
use crate::generated_server::{Machine, Rack, Shutter, api_impl, rack_impl, shutter_impl};
use lifecycle_api::Percent;
use wire_weaver::lifecycle::{
    CheckError, Event, GoingDown, HoldRule, Instant, LevelKey, Levels, Place, ResetCause, Start,
    Step,
};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::either_any_vec::EitherAnyVec;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    BufReader, RefBox, SerializeShrinkWrap, UNib32, UVlq32, UVlq32Backfill, UVlq64,
};
use wire_weaver::{CallContext, WireWeaverApiBackend};
use ww_client_server::stream::StreamCursor;
use ww_client_server::timed::AT_ONCE;
use ww_client_server::{
    ErrorOwned, EventKindOwned, EventOwned, MultiArgs, MultiIndex, PathKind, Priority, Request,
    RequestKind, StreamSideband, err_seq, resource_path,
};
use ww_device::ww_link::Message;
use ww_si::Millis;

const MOTOR: u32 = 0;
const ENABLED: u32 = 0;
const AXIS: u32 = 1;
const SPEED: u32 = 0;
const INVERTED: u32 = 1;
const JOG: u32 = 2;
const HOME: u32 = 3;
const PLAN: u32 = 4;
const BRAKE: u32 = 5;
const LAMP: u32 = 6;
const SWEEP: u32 = 7;
const LASER: u32 = 2;
const POWER: u32 = 0;
const HEAD: u32 = 1;
const RESTART: u32 = 3;

/// The places, in the order of the levels.
const MOTOR_PLACE: u8 = 0;
const AXIS_0_PLACE: u8 = 1;
const AXIS_1_PLACE: u8 = 2;
const LASER_PLACE: u8 = 3;

const START: Event = Event::Start(Start {
    cause: ResetCause::PowerOn,
    was_held: false,
});

/// What the server answered: the site of the refusal, if it is one.
pub(crate) type Answer = Result<(), u32>;

fn place(number: u8) -> Place {
    Place::new(number).unwrap()
}

pub(crate) fn bytes(value: &impl SerializeShrinkWrap) -> Vec<u8> {
    value.to_ww_bytes(&mut [0; 256]).unwrap().to_vec()
}

fn percent(value: u8) -> Percent {
    Percent::try_new(value).unwrap()
}

pub(crate) fn request<const N: usize>(path: [u32; N], kind: RequestKind<'_>) -> Vec<u8> {
    bytes(&Request {
        seq: UVlq32Backfill(7),
        priority: Priority::NORMAL.to_wire(),
        context: None,
        path_kind: PathKind::Absolute {
            path: RefVec::Slice {
                slice: &resource_path(path),
            },
        },
        kind,
    })
}

const CALL: RequestKind<'static> = RequestKind::Call {
    args: TailBytes(&[]),
};

/// Serves `request`: its event, `None` when a mount slot sent it on.
pub(crate) fn event(
    server: &mut impl WireWeaverApiBackend<Medium = ()>,
    request: &[u8],
) -> Option<EventOwned> {
    let (mut scratch, mut events) = ([0; 256], [0; 256]);
    let events = BlockingEventBuffer::new_blocking(&mut events);
    let mut out = events.queue();
    let origin = CallContext::local();
    let reply = server
        .process_bytes(&origin, &mut out, (), request, &mut scratch)
        .unwrap();
    if reply.is_empty() {
        return None;
    }
    let event = EventOwned::from_ww_bytes_owned(reply).unwrap();
    assert_eq!(event.seq, UVlq32(7));
    Some(event)
}

pub(crate) fn answer(event: Option<EventOwned>) -> Answer {
    match event.map(|event| event.result) {
        Some(Err(e)) => Err(e.err_seq.0),
        Some(Ok(_)) | None => Ok(()),
    }
}

fn serve<const N: usize>(machine: &mut Machine, path: [u32; N], kind: RequestKind<'_>) -> Answer {
    let event = event(machine, &request(path, kind));
    answer(event)
}

fn write<const N: usize>(
    machine: &mut Machine,
    path: [u32; N],
    value: &impl SerializeShrinkWrap,
) -> Answer {
    let data = bytes(value);
    serve(
        machine,
        path,
        RequestKind::Write {
            data: TailBytes(&data),
        },
    )
}

/// The safe values of a place: path and bytes of each.
fn safe_values(machine: &mut Machine, number: u8, event: Event) -> Vec<(Vec<u32>, Vec<u8>)> {
    let mut values = vec![];
    loop {
        let (mut path, mut value) = ([UNib32(0); 8], [0; 16]);
        let safe = machine
            .safe_value(place(number), event, values.len(), &mut path, &mut value)
            .unwrap();
        let Some(safe) = safe else { return values };
        values.push((
            safe.path.iter().map(|id| id.0).collect(),
            safe.value.to_vec(),
        ));
    }
}

#[test]
fn the_table_says_what_the_api_declares() {
    let machine = Machine::new();
    assert_eq!(api_impl::PLACES, 4);
    let [motor, axis, laser] = machine.levels() else {
        panic!("{:?}", machine.levels());
    };
    assert_eq!(motor.path, [Some(MOTOR)]);
    assert_eq!(motor.first, place(MOTOR_PLACE));
    assert_eq!(motor.elements.get(), 1);
    assert_eq!(motor.limit, Some(Millis::new(800)));
    let rule = HoldRule {
        required: true,
        keep_going: false,
        time: Millis::new(500),
        time_max: Millis::new(1000),
    };
    assert_eq!(motor.hold, Some(rule));

    // `hold_elements = 2` of its three
    assert_eq!(axis.path, [Some(AXIS), None]);
    assert_eq!(axis.first, place(AXIS_0_PLACE));
    assert_eq!(axis.elements.get(), 2);
    assert_eq!(axis.limit, None);
    // without `time_max` the longest time is the author's
    assert_eq!(axis.hold.unwrap().time_max, Millis::new(1000));

    assert_eq!(laser.path, [Some(LASER)]);
    assert_eq!(laser.first, place(LASER_PLACE));
}

/// Devices store what a person chose under these keys: another one for the same names loses it.
#[test]
fn a_level_is_named_by_the_crc_of_its_path() {
    let machine = Machine::new();
    let keys: Vec<_> = machine.levels().iter().map(|level| level.key).collect();
    // CRC-32C of "motor", "axis" and "laser"
    let named = [0xd864_4a5d, 0xeb91_4ba1, 0x1cd5_c35a].map(LevelKey::new);
    assert_eq!(keys, named);
    let rack = Rack::new(percent(0));
    let keys: Vec<_> = rack.levels().iter().map(|level| level.key).collect();
    // the array of slots under the bay
    assert!(keys.contains(&LevelKey::new(0x0a51_e183)), "{keys:?}");
}

#[test]
fn a_required_level_takes_nothing_without_a_hold() {
    let mut m = Machine::new();
    let needs_hold = Err(err_seq::HOLD_REQUIRED);
    assert_eq!(write(&mut m, [MOTOR, ENABLED], &true), needs_hold);
    assert_eq!(serve(&mut m, [AXIS, 0, JOG], CALL), needs_hold);
    assert_eq!(serve(&mut m, [AXIS, 0, HOME], CALL), needs_hold);
    let item = RequestKind::sink_write(1, 0, &[5]);
    assert_eq!(serve(&mut m, [AXIS, 0, PLAN], item), needs_hold);
    // the level under it declares nothing: the axis' hold is meant
    assert_eq!(write(&mut m, [AXIS, 0, BRAKE, 0], &true), needs_hold);
    assert!(m.ran().is_empty());

    // what doesn't actuate, reads, and the level that needs nothing
    write(&mut m, [AXIS, 0, INVERTED], &true).unwrap();
    serve(&mut m, [AXIS, 0, SPEED], RequestKind::Read).unwrap();
    write(&mut m, [AXIS, 0, LAMP, 0], &true).unwrap();
    assert_eq!(m.ran(), ["axis[0].inverted true", "axis[0].lamp.on true"]);

    m.lifecycle_gate().set_held(place(AXIS_0_PLACE), true);
    serve(&mut m, [AXIS, 0, JOG], CALL).unwrap();
    serve(&mut m, [AXIS, 0, HOME], CALL).unwrap();
    write(&mut m, [AXIS, 0, BRAKE, 0], &true).unwrap();
    let ran = ["axis[0].jog", "axis[0].home", "axis[0].brake.released true"];
    assert_eq!(m.ran(), ran);
    // each element is held by itself
    assert_eq!(serve(&mut m, [AXIS, 1, JOG], CALL), needs_hold);
    assert!(m.ran().is_empty());
}

/// An axis without a place refuses what one on its way to the safe state refuses, and says how to change that.
#[test]
fn an_element_without_a_place_only_reads() {
    let mut m = Machine::new();
    let no_place = Err(err_seq::HOLD_LEVEL);
    assert_eq!(serve(&mut m, [AXIS, 2, JOG], CALL), no_place);
    assert_eq!(write(&mut m, [AXIS, 2, SPEED], &percent(5)), no_place);
    assert_eq!(write(&mut m, [AXIS, 2, INVERTED], &true), no_place);
    assert_eq!(serve(&mut m, [AXIS, 2, SWEEP], OPEN), no_place);
    assert_eq!(serve(&mut m, [AXIS, 2, PLAN], open_sink()), no_place);
    assert!(m.ran().is_empty());
    serve(&mut m, [AXIS, 2, SPEED], RequestKind::Read).unwrap();

    let refusal = event(&mut m, &request([AXIS, 2, JOG], CALL)).unwrap();
    let e = format!("{:?}", refusal.result.unwrap_err());
    let reason = "element 2 has no place, raise `hold_elements`";
    assert!(e.contains(reason), "{e}");
}

#[test]
fn the_refusal_says_that_a_hold_is_missing() {
    let mut m = Machine::new();
    let refusal = event(&mut m, &request([AXIS, 0, JOG], CALL)).unwrap();
    let e = format!("{:?}", refusal.result.unwrap_err());
    assert!(e.contains("needs a hold"), "{e}");
}

#[test]
fn each_element_of_a_multi_request_passes_the_gate() {
    let mut m = Machine::new();
    m.lifecycle_gate().set_held(place(AXIS_0_PLACE), true);
    let kind = RequestKind::MultiCall {
        multi_idx: MultiIndex::Range(UNib32(0)..UNib32(3)),
        in_each_array_id: Some(resource_path([JOG])[0]),
        multi_args: MultiArgs::Same(RefVec::Slice { slice: &[] }),
    };
    let served = event(&mut m, &request([AXIS], kind)).unwrap();
    let Ok(EventKindOwned::Value { data }) = &served.result else {
        panic!("{served:?}");
    };
    let items = EitherAnyVec::des_shrink_wrap(&mut BufReader::new(&data.0)).unwrap();
    let mut items = items.iter();
    let mut sites = vec![];
    for _ in 0..3 {
        let item: Result<(), ErrorOwned> = items.next_owned::<ErrorOwned, ()>().unwrap().into();
        sites.push(item.map_err(|e| e.err_seq.0));
    }
    let needs_hold = Err(err_seq::HOLD_REQUIRED);
    assert_eq!(sites, [Ok(()), needs_hold, Err(err_seq::HOLD_LEVEL)]);
    assert_eq!(m.ran(), ["axis[0].jog"]);
}

#[test]
fn a_timed_request_passes_the_gate_when_it_runs() {
    let mut m = Machine::new();
    let at = || RequestKind::At {
        t: AT_ONCE,
        kind: RefBox::new(&CALL),
    };
    assert_eq!(
        serve(&mut m, [AXIS, 0, JOG], at()),
        Err(err_seq::HOLD_REQUIRED)
    );
    m.lifecycle_gate().set_held(place(AXIS_0_PLACE), true);
    serve(&mut m, [AXIS, 0, JOG], at()).unwrap();
    assert_eq!(m.ran(), ["axis[0].jog"]);
}

#[test]
fn a_shared_handler_passes_the_gate() {
    let m = Machine::new();
    let call = request([AXIS, 0, HOME], CALL);
    assert!(Machine::is_shared(&call));
    let home = || {
        let (mut scratch, mut events) = ([0; 256], [0; 64]);
        let events = BlockingEventBuffer::new_blocking(&mut events);
        let mut out = events.queue();
        let reply = m
            .process_shared_bytes(&call, &mut scratch, &mut out, ())
            .unwrap();
        answer(Some(EventOwned::from_ww_bytes_owned(reply).unwrap()))
    };
    assert_eq!(home(), Err(err_seq::HOLD_REQUIRED));
    m.lifecycle_gate().set_held(place(AXIS_0_PLACE), true);
    home().unwrap();
    assert_eq!(m.ran(), ["axis[0].home"]);
}

const OPEN: RequestKind<'static> = RequestKind::StreamOpen {
    resume: None,
    max_age: None,
    raw: false,
    args: TailBytes(&[]),
};

/// The open of a credit sink's session 1.
fn open_sink() -> RequestKind<'static> {
    RequestKind::StreamOpen {
        resume: Some(StreamCursor {
            session: UVlq32(1),
            pos: UVlq64(0),
        }),
        max_age: None,
        raw: false,
        args: TailBytes(&[]),
    }
}

/// A stream that actuates and a sink start nothing without the hold or while the level goes to its safe state. What
/// ends one is taken.
#[test]
fn streams_and_sinks_open_only_under_the_hold() {
    let mut m = Machine::new();
    let user = || RequestKind::StreamSideband {
        sideband: StreamSideband::User(UNib32(3)),
    };
    let close = || RequestKind::StreamSideband {
        sideband: StreamSideband::Close,
    };
    let refuses_all = |m: &mut Machine, site: u32| {
        assert_eq!(serve(m, [AXIS, 0, SWEEP], OPEN), Err(site));
        assert_eq!(serve(m, [AXIS, 0, SWEEP], user()), Err(site));
        assert_eq!(serve(m, [AXIS, 0, PLAN], open_sink()), Err(site));
        assert_eq!(serve(m, [AXIS, 0, PLAN], user()), Err(site));
        assert!(m.ran().is_empty());
        assert!(!m.plan[0].is_open());
    };
    refuses_all(&mut m, err_seq::HOLD_REQUIRED);

    m.lifecycle_gate().set_held(place(AXIS_0_PLACE), true);
    serve(&mut m, [AXIS, 0, SWEEP], OPEN).unwrap();
    serve(&mut m, [AXIS, 0, PLAN], open_sink()).unwrap();
    assert_eq!(m.ran(), ["axis[0].sweep", "axis[0].plan Open"]);
    m.forget(place(AXIS_0_PLACE));

    m.lifecycle_gate().set_held(place(AXIS_0_PLACE), false);
    m.lifecycle_gate().set_acting(place(AXIS_0_PLACE), true);
    refuses_all(&mut m, err_seq::HOLD_IN_USE);
    let _ = serve(&mut m, [AXIS, 0, SWEEP], close());
    let _ = serve(&mut m, [AXIS, 0, PLAN], close());
    assert_eq!(m.ran(), ["axis[0].sweep closed", "axis[0].plan Close"]);
}

#[test]
fn a_mount_slot_passes_only_reads_without_a_hold() {
    let mut m = Machine::new();
    // `api` of the slot is its item 1, see `ww_self::mount`
    let head = [LASER, HEAD, 1, 4];
    assert_eq!(serve(&mut m, head, CALL), Err(err_seq::HOLD_REQUIRED));
    assert!(m.ran().is_empty());
    serve(&mut m, head, RequestKind::Read).unwrap();
    assert_eq!(m.ran(), ["laser.head"]);
    m.lifecycle_gate().set_held(place(LASER_PLACE), true);
    serve(&mut m, head, CALL).unwrap();
    assert_eq!(m.ran(), ["laser.head"]);
}

#[test]
fn a_reset_is_refused_while_anything_is_held() {
    let mut m = Machine::new();
    serve(&mut m, [RESTART], CALL).unwrap();
    assert_eq!(m.ran(), ["restart"]);
    m.lifecycle_gate().set_held(place(LASER_PLACE), true);
    // the holder too: the gate doesn't know who asks
    let in_use = Err(err_seq::HOLD_IN_USE);
    assert_eq!(serve(&mut m, [RESTART], CALL), in_use);
    assert!(m.ran().is_empty());
    m.lifecycle_gate().set_held(place(LASER_PLACE), false);
    serve(&mut m, [RESTART], CALL).unwrap();
}

#[test]
fn a_level_on_its_way_to_the_safe_state_takes_only_the_holds_own_writes() {
    let mut m = Machine::new();
    let gate = |m: &Machine, own| m.lifecycle_gate().set_own(own);
    m.lifecycle_gate().set_acting(place(AXIS_0_PLACE), true);
    let acting = Err(err_seq::HOLD_IN_USE);
    assert_eq!(serve(&mut m, [AXIS, 0, JOG], CALL), acting);
    // what needs no hold neither, reads do
    assert_eq!(write(&mut m, [AXIS, 0, INVERTED], &true), acting);
    serve(&mut m, [AXIS, 0, INVERTED], RequestKind::Read).unwrap();
    assert!(m.ran().is_empty());

    // a staged property gets the holds' value at once, without a commit
    gate(&m, true);
    write(&mut m, [AXIS, 0, SPEED], &percent(0)).unwrap();
    gate(&m, false);
    assert_eq!(m.ran(), ["axis[0].speed 0"]);
}

#[test]
fn a_staged_value_needs_the_hold_at_its_write_and_at_the_commit() {
    let mut m = Machine::new();
    let needs_hold = Err(err_seq::HOLD_REQUIRED);
    assert_eq!(write(&mut m, [AXIS, 0, SPEED], &percent(40)), needs_hold);
    let held = |m: &Machine, on| m.lifecycle_gate().set_held(place(AXIS_0_PLACE), on);
    held(&m, true);
    write(&mut m, [AXIS, 0, SPEED], &percent(40)).unwrap();
    held(&m, false);
    assert_eq!(serve(&mut m, [], RequestKind::Commit), needs_hold);
    assert!(m.ran().is_empty());

    held(&m, true);
    write(&mut m, [AXIS, 0, SPEED], &percent(50)).unwrap();
    serve(&mut m, [], RequestKind::Commit).unwrap();
    assert_eq!(m.ran(), ["axis[0].speed 50"]);
}

#[test]
fn nothing_staged_is_applied_after_the_safe_state() {
    let mut m = Machine::new();
    for number in [AXIS_0_PLACE, AXIS_1_PLACE] {
        m.lifecycle_gate().set_held(place(number), true);
    }
    write(&mut m, [AXIS, 0, SPEED], &percent(40)).unwrap();
    write(&mut m, [AXIS, 1, SPEED], &percent(60)).unwrap();
    // the hold of axis 0 is lost, then another program takes it
    m.forget(place(AXIS_0_PLACE));
    serve(&mut m, [], RequestKind::Commit).unwrap();
    assert_eq!(m.ran(), ["axis[1].speed 60"]);
}

#[test]
fn an_open_sink_is_closed_with_the_level() {
    let mut m = Machine::new();
    for (number, axis) in [(AXIS_0_PLACE, 0), (AXIS_1_PLACE, 1)] {
        m.lifecycle_gate().set_held(place(number), true);
        m.plan[axis].open_at(1, 0);
    }
    serve(&mut m, [AXIS, 0, PLAN], RequestKind::sink_write(1, 0, &[5])).unwrap();
    assert_eq!(m.ran(), ["axis[0].plan [5]"]);
    m.forget(place(AXIS_0_PLACE));
    assert!(!m.plan[0].is_open());
    assert!(m.plan[1].is_open());
    // held again by the next program: what the last one still sends is not taken
    let _ = serve(&mut m, [AXIS, 0, PLAN], RequestKind::sink_write(1, 1, &[6]));
    assert!(m.ran().is_empty());
}

#[test]
fn each_event_has_its_safe_values() {
    let mut m = Machine::new();
    let down = Event::GoingDown(GoingDown::Reboot);
    let off = [(vec![MOTOR, ENABLED], bytes(&false))];
    for event in [Event::Lost, Event::Closed, down, START] {
        assert_eq!(safe_values(&mut m, MOTOR_PLACE, event), off, "{event:?}");
    }
    // the element's own index is in the path
    let speed = [(vec![AXIS, 1, SPEED], bytes(&percent(0)))];
    assert_eq!(safe_values(&mut m, AXIS_1_PLACE, Event::Lost), speed);

    let power = |value| vec![(vec![LASER, POWER], bytes(&percent(value)))];
    assert_eq!(safe_values(&mut m, LASER_PLACE, Event::Lost), power(0));
    assert_eq!(safe_values(&mut m, LASER_PLACE, Event::Closed), power(10));
    assert_eq!(safe_values(&mut m, LASER_PLACE, down), power(0));
    // no `start`: nothing is written then
    assert!(safe_values(&mut m, LASER_PLACE, START).is_empty());
}

/// A place whose element the device doesn't have is passed over: a write there would only be noted as failed.
#[test]
fn an_absent_element_has_no_safe_value() {
    let mut m = Machine::new();
    assert_eq!(safe_values(&mut m, AXIS_1_PLACE, Event::Lost).len(), 1);
    m.axes = 1;
    assert!(safe_values(&mut m, AXIS_1_PLACE, Event::Lost).is_empty());
    assert_eq!(safe_values(&mut m, AXIS_0_PLACE, Event::Lost).len(), 1);
}

#[test]
fn a_buffer_too_small_for_a_safe_value_is_an_error() {
    let mut m = Machine::new();
    let (mut path, mut value) = ([UNib32(0); 1], [0; 16]);
    let safe = m.safe_value(place(MOTOR_PLACE), Event::Lost, 0, &mut path, &mut value);
    assert!(safe.is_err());
    let mut path = [UNib32(0); 8];
    let safe = m.safe_value(place(MOTOR_PLACE), Event::Lost, 0, &mut path, &mut []);
    assert!(safe.is_err());
}

#[test]
fn a_holders_own_value_is_checked_before_it_is_kept() {
    let m = Machine::new();
    let check = |path: &[u32], value: &[u8]| {
        let path: Vec<UNib32> = path.iter().map(|id| UNib32(*id)).collect();
        m.check(&path, value)
    };
    check(&[MOTOR, ENABLED], &bytes(&true)).unwrap();
    // a staged property too: the holds' write goes past the commit
    check(&[AXIS, 1, SPEED], &bytes(&percent(20))).unwrap();
    check(&[AXIS, 1, BRAKE, 0], &bytes(&true)).unwrap();
    // out of its bounds, cut off
    for value in [&[101][..], &[]] {
        let refused = check(&[LASER, POWER], value);
        assert!(matches!(refused, Err(CheckError::Malformed(_))));
    }
    // a method, a level, and a level the holds have nothing to do with
    for path in [&[AXIS, 0, JOG][..], &[AXIS, 0], &[AXIS, 0, LAMP, 0]] {
        let refused = check(path, &bytes(&true));
        assert!(matches!(refused, Err(CheckError::NotWritable)), "{path:?}");
    }
}

#[test]
fn a_step_runs_the_driver_of_its_level() {
    let mut m = Machine::new();
    m.ramp.speed = 10;
    let now = Instant::from_millis(0);
    let step = m.step(place(MOTOR_PLACE), Event::Lost, now);
    assert_eq!(step, Step::Again(Millis::new(100)));
    // the other events end in the same ramp unless the driver says otherwise
    assert_eq!(m.step(place(MOTOR_PLACE), Event::Closed, now), Step::Done);
    assert_eq!(m.ramp.speed, 0);
    // a start takes no steps, a level without `steps` neither
    m.ramp.speed = 10;
    assert_eq!(m.step(place(MOTOR_PLACE), START, now), Step::Done);
    assert_eq!(m.step(place(AXIS_0_PLACE), Event::Lost, now), Step::Done);
    assert_eq!(m.ramp.speed, 10);
}

/// The machine behind a device's link and holds. The clock moves only when a test says so.
struct Device {
    server: BlockingServer,
    machine: Machine,
    now: u64,
}

impl Device {
    fn new() -> Self {
        let mut machine = Machine::new();
        let mut server = blocking_server(machine.holds());
        blocking_link_up(&mut server, &mut machine, 100);
        Device {
            server,
            machine,
            now: 100,
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        let message = Message::Data { channel: 0, bytes };
        receive(&mut self.server, &mut self.machine, self.now, &message);
    }

    fn take_axis(&mut self, index: u32, token: u64, who: &str) {
        self.send(&hold(1, &[AXIS, index], &take(token, who)));
        let place = place(AXIS_0_PLACE + index as u8);
        assert!(self.machine.lifecycle_gate().is_held(place), "{who}");
    }

    /// Lets the hold time of the axes run out, without a sign of life.
    fn lose_the_holder(&mut self) {
        self.now += 1000;
        let now = Instant::from_millis(self.now);
        self.server.poll_timed(now, &mut self.machine);
        assert!(!self.machine.lifecycle_gate().any_held());
    }
}

/// The declared safe value goes to the handler of the staged property at once, what the lost program staged never.
#[test]
fn a_lost_holds_staged_value_is_never_applied() {
    let mut d = Device::new();
    d.take_axis(0, 1, "first");
    let write = |value| {
        let data = bytes(&percent(value));
        let data = TailBytes(&data);
        request([AXIS, 0, SPEED], RequestKind::Write { data })
    };
    let commit = request([], RequestKind::Commit);
    // a commit under the hold does apply
    d.send(&write(30));
    d.send(&commit);
    assert_eq!(d.machine.ran(), ["axis[0].speed 30"]);

    d.send(&write(40));
    d.lose_the_holder();
    assert_eq!(d.machine.ran(), ["axis[0].speed 0"]);
    d.send(&commit);
    // the gate is open again for the next program: only the value's absence keeps the axis still
    d.take_axis(0, 2, "second");
    d.send(&commit);
    assert!(d.machine.ran().is_empty());
}

#[test]
fn a_lost_holds_late_sink_item_is_not_taken() {
    let mut d = Device::new();
    d.take_axis(0, 1, "first");
    d.send(&request([AXIS, 0, PLAN], open_sink()));
    let item = |pos, data| request([AXIS, 0, PLAN], RequestKind::sink_write(1, pos, data));
    d.send(&item(0, &[5]));
    assert_eq!(d.machine.ran(), ["axis[0].plan Open", "axis[0].plan [5]"]);

    d.lose_the_holder();
    assert_eq!(d.machine.ran(), ["axis[0].speed 0"]);
    assert!(!d.machine.plan[0].is_open());
    d.send(&item(1, &[6]));
    d.take_axis(0, 2, "second");
    d.send(&item(1, &[6]));
    assert!(d.machine.ran().is_empty());
}

const BAY: u32 = 0;
const SLOT: u32 = 0;
const DOOR: u32 = 1;
/// Of a slot.
const HEATER: u32 = 0;
/// Of the door.
const OPENED: u32 = 0;
const BYPASS: u32 = 1;
const SEALED: u32 = 2;

/// Steps on a level say nothing of a hold, so the one its parent requires is required there too.
#[test]
fn a_level_with_steps_keeps_its_parents_terms() {
    let mut rack = Rack::new(percent(0));
    let open = |rack: &mut Rack| {
        let data = bytes(&true);
        let kind = RequestKind::Write {
            data: TailBytes(&data),
        };
        answer(event(rack, &request([BAY, DOOR, OPENED], kind)))
    };
    assert_eq!(open(&mut rack), Err(err_seq::HOLD_REQUIRED));
    assert!(!rack.door_open);
    // slots 0 and 1, then the door
    rack.lifecycle_gate().set_held(place(2), true);
    open(&mut rack).unwrap();
    assert!(rack.door_open);
}

/// The device writes a holder's value by itself, so it can't be one a person has to agree to.
#[test]
fn a_holders_own_value_lifts_no_protection() {
    let rack = Rack::new(percent(0));
    let check = |id| rack.check(&[BAY, DOOR, id].map(UNib32), &bytes(&true));
    check(OPENED).unwrap();
    for id in [BYPASS, SEALED] {
        assert!(matches!(check(id), Err(CheckError::NotByItself)), "{id}");
    }
}

/// A start brings every element with a place to its safe value. The one without can't be switched on afterwards.
#[test]
fn an_element_a_start_leaves_out_cannot_be_switched_on() {
    let mut machine = Machine::new();
    let mut server = blocking_server(machine.holds());
    let Event::Start(start) = START else {
        panic!("{START:?}");
    };
    server.on_device_start(Instant::from_millis(1), start, &mut machine);
    let ran = machine.ran();
    let is_set = |axis| ran.contains(&format!("axis[{axis}].speed 0"));
    assert_eq!([0, 1, 2].map(is_set), [true, true, false], "{ran:?}");

    let data = bytes(&percent(5));
    let speed = RequestKind::Write {
        data: TailBytes(&data),
    };
    for on in [
        request([AXIS, 2, SPEED], speed),
        request([AXIS, 2, JOG], CALL),
    ] {
        let refusal = event(&mut machine, &on).unwrap().result.unwrap_err();
        assert_eq!(refusal.err_seq.0, err_seq::HOLD_LEVEL);
        let e = format!("{refusal:?}");
        let reason = "element 2 has no place, raise `hold_elements`";
        assert!(e.contains(reason), "{e}");
    }
    assert!(machine.ran().is_empty());
}

/// The hold on the bay covers its slots with a place. The one without takes no write, so it needs no safe value.
#[test]
fn a_hold_over_an_array_leaves_out_elements_without_a_place() {
    // two slots, the door, then the bay over them
    assert_eq!(rack_impl::PLACES, 4);
    let mut rack = Rack::new(percent(1));
    let mut server = blocking_server(rack.holds);
    blocking_link_up(&mut server, &mut rack, 100);
    let set_all = |server: &mut BlockingServer, rack: &mut Rack| {
        let data = bytes(&percent(50));
        for slot in 0..3 {
            let kind = RequestKind::Write {
                data: TailBytes(&data),
            };
            let bytes = &request([BAY, SLOT, slot, HEATER], kind);
            receive(server, rack, 100, &Message::Data { channel: 0, bytes });
        }
    };
    set_all(&mut server, &mut rack);
    assert_eq!(rack.power, [percent(1); 3], "nobody holds the bay");

    let bytes = &hold(1, &[BAY], &take(1, "first"));
    let message = Message::Data { channel: 0, bytes };
    receive(&mut server, &mut rack, 100, &message);
    set_all(&mut server, &mut rack);
    assert_eq!(rack.power, [percent(50), percent(50), percent(1)]);

    server.poll_timed(Instant::from_millis(1100), &mut rack);
    assert_eq!(rack.power, [percent(0), percent(0), percent(1)]);
    assert!(!rack.lifecycle_gate().any_held());
}

/// A restart in the middle of the ramp would leave the motor as it is: refused until the last step is done.
#[test]
fn a_reset_waits_for_the_last_step_of_the_safe_state() {
    let mut d = Device::new();
    let restart = request([RESTART], CALL);
    d.machine.ramp.speed = 10;
    d.send(&hold(1, &[MOTOR], &take(1, "first")));
    assert!(d.machine.lifecycle_gate().is_held(place(MOTOR_PLACE)));

    let poll = |d: &mut Device, ms| {
        d.now += ms;
        let now = Instant::from_millis(d.now);
        d.server.poll_timed(now, &mut d.machine);
    };
    poll(&mut d, 500);
    assert_eq!(d.machine.ramp.speed, 5, "one step done, one to go");
    d.send(&restart);
    assert!(d.machine.ran().is_empty());

    poll(&mut d, 100);
    assert_eq!(d.machine.ran(), ["motor.enabled false"]);
    d.send(&restart);
    assert_eq!(d.machine.ran(), ["restart"]);
}

/// The levels stay closed after the device said that it goes down, and the host of an update can still restart it.
#[test]
fn a_device_that_went_down_can_be_restarted() {
    let mut d = Device::new();
    let clock = std::cell::Cell::new(d.now);
    let now = || Instant::from_millis(clock.replace(clock.get() + 1));
    d.server
        .on_going_down(GoingDown::Update, now, &mut d.machine);
    d.now = clock.get();
    d.machine.ran();
    d.send(&request(
        [MOTOR, ENABLED],
        RequestKind::Write {
            data: TailBytes(&[0x80]),
        },
    ));
    assert!(d.machine.ran().is_empty(), "closed");
    d.send(&request([RESTART], CALL));
    assert_eq!(d.machine.ran(), ["restart"]);
}

/// Also that the server of such a level compiles without a warning.
#[test]
fn a_level_without_properties_takes_no_value() {
    assert_eq!(shutter_impl::PLACES, 1);
    let shutter = Shutter::default();
    for path in [&[UNib32(0)][..], &[UNib32(0), UNib32(0)]] {
        let checked = shutter.check(path, &[1]);
        assert!(matches!(checked, Err(CheckError::NotWritable)), "{path:?}");
    }
}
