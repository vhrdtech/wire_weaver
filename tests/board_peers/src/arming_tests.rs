//! One board arms a level of another (SRV-122). The board that is armed serves the levels of `arming_api`, written out
//! here; the program is the generated client of firmware.

use std::time::Duration;

use arming_api::{MACHINE_FULL_GID, MACHINE_WIRE_VERSION};
use board_sim::line::{End as LineEnd, Line};
use board_sim::tasks::{Mailbox, SimClock, World};
use embassy_futures::select::{Either, Either3, select, select3};
use tests_common::blocking_line::{Medium, Packets, Sim};
use wire_weaver::lifecycle::{
    ArmTable, CheckError, Event, GoingDown, HoldRule, Level, LevelKey, Levels, Place, SafeValue,
    Step,
};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{Error as ShrinkWrapError, UNib32};
use wire_weaver::ww_version::FullVersion;
use wire_weaver::{
    BlockingEventQueue, CallContext, EventQueue, WireWeaverApiBackend, WireWeaverAsyncApiBackend,
};
use ww_arming::ArmState;
use ww_client_server::terms::WithoutHost;
use ww_client_server::{ErrorKindDiscriminants, ResourceIndex};
use ww_device::arming::Arms;
use ww_device::client::arming::{
    ARMING_SLOT_LEN, ArmingLost, End, EndRecord, Ended, NotArmed, Program,
};
use ww_device::client::blocking::{Buffers, Clock as _};
use ww_device::client::{CallError, Client, LINK_MESSAGE_LEN_MAX, Peer};
use ww_device::{Clock, Instant, Server};
use ww_si::{Fixed, Millis};

use crate::board::{api_impl, token};

/// The generated client, async.
pub mod remote {
    wire_weaver::ww_codegen!(
        arming_api :: Machine for Remote,
        client = "embedded", use_async = true, slot_len = 64,
    );
}

/// The generated client, blocking.
mod remote_blocking {
    wire_weaver::ww_codegen!(
        arming_api :: Machine for Remote,
        client = "embedded", use_async = false, slot_len = 64,
    );
}

/// Why the motor didn't run to the end of its work.
#[derive(Debug, PartialEq)]
enum MotorError {
    /// The level is not armed, or its arming not ended: refused, or no answer.
    Refused,
    /// The other board ended the arming, or doesn't answer.
    Lost(ArmingLost),
}

impl From<ArmingLost> for MotorError {
    fn from(lost: ArmingLost) -> Self {
        Self::Lost(lost)
    }
}

impl<E> From<CallError<'_, E>> for MotorError {
    fn from(_: CallError<'_, E>) -> Self {
        Self::Refused
    }
}

// --8<-- [start:arm_async]
/// Does `work` with the motor armed.
async fn with_motor_armed(
    remote: &remote::Remote<'_, SimClock>,
    me: &Program<'_>,
    work: impl Future<Output = ()>,
) -> Result<(), MotorError> {
    let link = remote.link();
    let motor = remote.motor().arm_path();
    let mut armed = link.arm(me, &motor, None).await?;
    match select(link.ping_while_armed(&mut armed), work).await {
        Either::First(lost) => Err(lost.into()),
        Either::Second(()) => Ok(link.disarm(armed, End::Closed).await?),
    }
}
// --8<-- [end:arm_async]

/// The blocking client on the simulated line.
type Remote<'b> = remote_blocking::Remote<'b, <Packets as Medium>::Host, Machines>;

// --8<-- [start:arm_blocking]
/// Calls `step` with the motor armed until it returns `false`.
fn step_motor(
    remote: &mut Remote<'_>,
    me: &Program<'_>,
    mut step: impl FnMut(&mut Remote<'_>) -> bool,
) -> Result<(), MotorError> {
    let motor = remote.motor().arm_path();
    let mut armed = remote.link().arm(me, &motor, None)?;
    while step(remote) {
        remote.link().ping(&mut armed)?;
    }
    Ok(remote.link().disarm(armed, End::Closed)?)
}
// --8<-- [end:arm_blocking]

/// The motor, two axes, the laser and the fan.
const PLACES: usize = 5;

const fn place(number: u8) -> Place {
    Place::new(number).expect("fewer places than a gate has bits")
}

const MOTOR: Place = place(0);
const AXIS_0: Place = place(1);
const AXIS_1: Place = place(2);
const FAN: Place = place(4);

const fn required(time: Millis<u32>, time_max: Millis<u32>) -> Option<HoldRule> {
    Some(HoldRule {
        required: true,
        keep_going: false,
        time,
        time_max,
    })
}

static LEVELS: [Level; 4] = [
    Level {
        key: LevelKey::new(1),
        path: &[Some(0)],
        first: MOTOR,
        elements: Fixed::new(1),
        hold: required(Millis::new(500), Millis::new(1000)),
        limit: None,
    },
    Level {
        key: LevelKey::new(2),
        path: &[Some(1), None],
        first: AXIS_0,
        elements: Fixed::new(2),
        hold: required(Millis::new(1000), Millis::new(1000)),
        limit: None,
    },
    Level {
        key: LevelKey::new(3),
        path: &[Some(2)],
        first: place(3),
        elements: Fixed::new(1),
        hold: required(Millis::new(1000), Millis::new(1000)),
        limit: None,
    },
    Level {
        key: LevelKey::new(4),
        path: &[Some(4)],
        first: FAN,
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required: false,
            keep_going: true,
            time: Millis::new(2000),
            time_max: Millis::new(2000),
        }),
        limit: None,
    },
];

static TABLE: ArmTable = ArmTable {
    levels: &LEVELS,
    items: &[Some(0), Some(0), Some(1), Some(0)],
    version: ww_arming::ARMING_FULL_GID.version,
};

/// The board that is armed: its server answers the calls of the trait, nothing else is asked of it.
pub struct Machine;

impl Levels for Machine {
    fn levels(&self) -> &'static [Level] {
        &LEVELS
    }

    fn forget(&mut self, _place: Place) {}

    fn step(&mut self, _place: Place, _event: Event, _now: Instant) -> Step {
        Step::Done
    }

    fn safe_value<'b>(
        &mut self,
        _place: Place,
        _event: Event,
        _index: usize,
        _path: &'b mut [UNib32],
        _value: &'b mut [u8],
    ) -> Result<Option<SafeValue<'b>>, ShrinkWrapError> {
        Ok(None)
    }

    fn check(&self, _path: &[UNib32], _value: &[u8]) -> Result<(), CheckError> {
        Err(CheckError::NotWritable)
    }
}

impl WireWeaverAsyncApiBackend for Machine {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        _origin: &CallContext,
        _out: &mut EventQueue<'_, Self::Lock>,
        _medium: (),
        _data: &[u8],
        _scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        Ok(&[])
    }

    fn version(&self) -> FullVersion<'_> {
        MACHINE_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

impl WireWeaverApiBackend for Machine {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        _origin: &CallContext,
        _out: &mut BlockingEventQueue<'_>,
        _medium: (),
        _data: &[u8],
        _scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        Ok(&[])
    }

    fn version(&self) -> FullVersion<'_> {
        MACHINE_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

pub type MachineArms = Arms<PLACES>;

pub fn new_arms() -> &'static MachineArms {
    Box::leak(Box::new(Arms::new(&TABLE)))
}

/// Who has `place`.
#[track_caller]
fn armed_by(arms: &MachineArms, place: Place) -> String {
    match arms.state(place) {
        ArmState::Armed { by, .. } => by.as_str().to_string(),
        other => panic!("{other:?} instead of an armed level"),
    }
}

/// How the last arming of `place` ended. Its safe values are written.
#[track_caller]
fn end_of(arms: &MachineArms, place: Place) -> EndRecord {
    match arms.state(place) {
        ArmState::Ended { end, .. } => {
            assert!(end.done, "still on the way to the safe values");
            end
        }
        other => panic!("{other:?} instead of an ended arming"),
    }
}

pub fn device_config() -> ww_device::LinkConfig<'static> {
    ww_device::LinkConfig::new(
        MACHINE_FULL_GID,
        MACHINE_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

async fn serve_machine(end: LineEnd, clock: SimClock, arms: &'static MachineArms) {
    let (tx, rx) = end.halves();
    let (mut scratch, mut events) = ([0; 512], [0; 512]);
    let mut server =
        Server::new(device_config(), tx, rx, clock, &mut scratch, &mut events).with_arming(arms);
    let mut machine = Machine;
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut machine).await;
    }
}

/// The loop of the board that arms, with at most `in_flight_max` calls that wait for their answers.
async fn run_link<const SLOTS: usize>(
    end: LineEnd,
    clock: SimClock,
    peer: &Peer<SLOTS, ARMING_SLOT_LEN, SimClock>,
    in_flight_max: usize,
) {
    let (tx, rx) = end.halves();
    let mut scratch = [0; LINK_MESSAGE_LEN_MAX];
    let link = peer
        .on_line(remote::link_config(token))
        .with_in_flight_max(in_flight_max);
    let mut client = Client::new(tx, rx, clock, &mut scratch, [link]);
    client.run().await
}

/// A machine and the link of `peer` to it, up.
fn connected<'a, const SLOTS: usize>(
    clock: &SimClock,
    peer: &'a Peer<SLOTS, ARMING_SLOT_LEN, SimClock>,
    arms: &'static MachineArms,
    in_flight_max: usize,
) -> (World<'a>, Line, remote::Remote<'a, SimClock>) {
    let mut world = World::new(clock);
    let line = Line::default();
    let [program, machine] = line.ends();
    world.spawn(serve_machine(machine, clock.clone(), arms));
    world.spawn(run_link(program, clock.clone(), peer, in_flight_max));
    let remote = remote::Remote::new(peer);
    world.run(remote.connected());
    (world, line, remote)
}

#[test]
fn a_reset_of_the_program_ends_its_arming_after_the_time() {
    let arms = new_arms();
    let clock = SimClock::default();
    let peer: Peer<2, ARMING_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let reset: Mailbox<()> = Mailbox::new();
    let mut world = World::new(&clock);
    let [program, machine] = Line::default().ends();
    world.spawn(serve_machine(machine, clock.clone(), arms));

    let remote = remote::Remote::new(&peer);
    let (of_link, pulled) = (clock.clone(), reset.clone());
    let of_peer = &peer;
    world.spawn(async move {
        let work = async {
            remote.connected().await;
            let link = remote.link();
            let me = Program::new(7, "remote");
            let taken = link.arm(&me, &remote.motor().arm_path(), None).await;
            let mut armed = taken.expect("armed");
            assert_eq!(armed.time(), Millis::new(500), "the author's time");
            link.ping_while_armed(&mut armed).await;
            panic!("the arming ended while its board runs");
        };
        // a reset drops the link and the program at once
        match select3(run_link(program, of_link, of_peer, 2), work, pulled.take()).await {
            Either3::First(()) | Either3::Second(()) => unreachable!("neither returns"),
            Either3::Third(()) => {}
        }
    });

    world.pass(Duration::from_secs(2));
    assert_eq!(armed_by(arms, MOTOR), "remote", "for four times the time");
    let other = world.run(async {
        let other = Program::new(8, "other");
        let link = remote.link();
        link.arm(&other, &remote.motor().arm_path(), None)
            .await
            .err()
    });
    assert!(
        matches!(other, Some(CallError::Common(CommonError::InUse { .. }))),
        "{other:?}"
    );

    reset.push(());
    world.pass(Duration::from_millis(300));
    assert!(arms.gate().is_held(MOTOR), "the time isn't over");
    world.pass(Duration::from_millis(200));
    assert!(!arms.gate().is_held(MOTOR));
    assert_eq!(end_of(arms, MOTOR).why, Ended::TimeOver);
}

#[test]
fn a_program_ends_its_arming() {
    let arms = new_arms();
    let clock = SimClock::default();
    let peer: Peer<2, ARMING_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let (mut world, _line, remote) = connected(&clock, &peer, arms, 2);
    let link = remote.link();
    let me = Program::new(7, "remote");
    let motor = remote.motor().arm_path();

    world.run(async {
        let armed = link.arm(&me, &motor, Some(Millis::new(800))).await;
        let armed = armed.expect("armed");
        assert_eq!(armed.time(), Millis::new(800));
        assert!(!armed.keeps_going());

        let refused = link.disarm(armed, End::Leave).await;
        assert!(
            matches!(refused, Err(CallError::Common(CommonError::Refused { .. }))),
            "{refused:?}"
        );
        assert_eq!(armed_by(arms, MOTOR), "remote", "it changes nothing");

        // the same program gets the level back
        let armed = link.arm(&me, &motor, None).await.expect("armed again");
        assert_eq!(armed.lost(clock.now()), None);
        link.disarm(armed, End::Closed).await.expect("disarmed");
    });
    world.pass(Duration::from_millis(1));
    assert_eq!(end_of(arms, MOTOR).why, Ended::Closed);
    assert!(!arms.gate().is_held(MOTOR));

    // an element of an array is a place of its own, the last one has none
    world.run(async {
        let axis = remote.axis(1).arm_path();
        let _armed = link.arm(&me, &axis, None).await.expect("armed");
        assert!(arms.gate().is_held(AXIS_1));
        assert!(!arms.gate().is_held(AXIS_0));
        let axis = remote.axis(2).arm_path();
        let Err(CallError::Refused(refusal)) = link.arm(&me, &axis, None).await else {
            panic!("an axis without a place");
        };
        assert!(refusal.is(ErrorKindDiscriminants::OperationNotSupported));
    });
}

/// The machine on the blocking server.
type Machines =
    Sim<Packets, Machine, ww_device::arming::WithArms<ww_device::timed::NoTimed, PLACES>>;

#[test]
fn a_blocking_client_arms_a_level() {
    let arms = new_arms();
    let world = Machines::with_arming(device_config(), Machine, arms);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let path = remote.motor().arm_path();
    let me = Program::new(7, "remote");
    let mut armed = remote.link().arm(&me, &path, None).expect("armed");
    assert_eq!(remote.link().ping(&mut armed), Ok(()), "not due");

    world.pass(Duration::from_millis(170));
    assert_eq!(remote.link().ping(&mut armed), Ok(()));

    let other = Program::new(8, "other");
    let refused = remote.link().arm(&other, &path, None).err();
    let Some(CallError::Common(CommonError::InUse { by })) = refused else {
        panic!("not refused");
    };
    assert!(format!("{by:?}").contains("remote"), "{by:?}");

    // a ping without an answer leaves the level armed, the next one may arrive
    world.pass(Duration::from_millis(170));
    world.device().to_host.set_noise(|_| false);
    let pinged = remote.link().ping(&mut armed);
    world.device().to_host.set_noise(|_| true);
    assert_eq!(pinged, Ok(()), "no answer is no loss yet");
    assert_eq!(armed.lost(world.now()), None);

    assert_eq!(remote.link().ping(&mut armed), Ok(()), "the next one");

    // a new link within the time
    remote.link().disconnect();
    remote.link().reconnect().expect("connected again");
    world.pass(Duration::from_millis(170));
    assert_eq!(remote.link().ping(&mut armed), Ok(()));
    assert_eq!(armed_by(arms, MOTOR), "remote");

    let disarmed = remote.link().disarm(armed, End::Closed);
    assert_eq!(disarmed, Ok(()));
    world.pass(Duration::from_millis(1));
    assert_eq!(end_of(arms, MOTOR).why, Ended::Closed);
}

/// The code of the book's page: the motor stays armed while the work goes on, and is closed after it.
#[test]
fn the_motor_is_armed_for_its_work() {
    let arms = new_arms();
    let clock = SimClock::default();
    let peer: Peer<2, ARMING_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let (mut world, line, remote) = connected(&clock, &peer, arms, 2);
    let me = Program::new(7, "remote");
    let work = async {
        clock.wait_until(clock.now() + Duration::from_secs(2)).await;
        assert_eq!(armed_by(arms, MOTOR), "remote", "for four times the time");
    };
    assert_eq!(world.run(with_motor_armed(&remote, &me, work)), Ok(()));
    world.pass(Duration::from_millis(1));
    assert_eq!(end_of(arms, MOTOR).why, Ended::Closed);

    let work = async {
        line.set_lost(true);
        std::future::pending().await
    };
    let lost = Err(MotorError::Lost(ArmingLost::Silent));
    assert_eq!(world.run(with_motor_armed(&remote, &me, work)), lost);
}

/// The same with a loop that blocks.
#[test]
fn the_motor_is_armed_for_its_steps() {
    let arms = new_arms();
    let world = Machines::with_arming(device_config(), Machine, arms);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let me = Program::new(7, "remote");
    let mut left = 20;
    let ran = step_motor(&mut remote, &me, |_| {
        world.pass(Duration::from_millis(100));
        assert_eq!(armed_by(arms, MOTOR), "remote");
        left -= 1;
        left > 0
    });
    assert_eq!(ran, Ok(()));
    world.pass(Duration::from_millis(1));
    assert_eq!(end_of(arms, MOTOR).why, Ended::Closed);

    // a step that hangs loses the level
    let hung = step_motor(&mut remote, &me, |_| {
        world.pass(Duration::from_millis(600));
        true
    });
    assert_eq!(hung, Err(MotorError::Lost(ArmingLost::Silent)));
    assert_eq!(end_of(arms, MOTOR).why, Ended::TimeOver);
}

/// A program that stops pinging, as one whose board resets, loses its level and is told so.
#[test]
fn a_blocking_client_that_stops_pinging_loses_its_level() {
    let arms = new_arms();
    let world = Machines::with_arming(device_config(), Machine, arms);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let path = remote.motor().arm_path();
    let me = Program::new(7, "remote");
    let mut armed = remote.link().arm(&me, &path, None).expect("armed");

    world.pass(Duration::from_millis(600));
    assert_eq!(end_of(arms, MOTOR).why, Ended::TimeOver);
    let silent = Err(ArmingLost::Silent);
    assert_eq!(remote.link().ping(&mut armed), silent);

    // a new arming doesn't bring the lost one back
    let mut again = remote.link().arm(&me, &path, None).expect("armed again");
    assert_eq!(remote.link().ping(&mut armed), silent);
    assert_eq!(remote.link().ping(&mut again), Ok(()));
}

#[test]
fn a_board_that_goes_down_ends_the_arming() {
    let arms = new_arms();
    let world = Machines::with_arming(device_config(), Machine, arms);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let path = remote.motor().arm_path();
    let me = Program::new(7, "remote");
    let mut armed = remote.link().arm(&me, &path, None).expect("armed");

    world.device().go_down(GoingDown::Reboot);
    assert_eq!(end_of(arms, MOTOR).why, Ended::GoingDown);
    world.pass(Duration::from_millis(130));
    let lost = remote.link().ping(&mut armed).expect_err("it is over");
    assert!(
        matches!(lost, ArmingLost::NotArmed(NotArmed::Ended(end)) if end.why == Ended::GoingDown),
        "{lost:?}"
    );
}

#[test]
fn a_call_without_an_answer_does_not_hold_back_the_pings() {
    let arms = new_arms();
    let clock = SimClock::default();
    let peer: Peer<3, ARMING_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    // room for one request at a time, as a node of a bus often has
    let (mut world, _line, remote) = connected(&clock, &peer, arms, 1);

    world.run(async {
        let link = remote.link();
        let me = Program::new(7, "remote");
        let taken = link.arm(&me, &remote.motor().arm_path(), None).await;
        let mut armed = taken.expect("armed");
        // `Machine` answers no request but those of the trait
        let slow = async {
            _ = remote
                .motor()
                .read_enabled()
                .with_timeout(Millis::new(1500))
                .call()
                .await;
        };
        let over = select(link.ping_while_armed(&mut armed), slow).await;
        assert!(matches!(over, Either::Second(())), "the level was lost");
        assert_eq!(armed.lost(clock.now()), None);
        assert_eq!(armed_by(arms, MOTOR), "remote");
    });
}

#[test]
fn two_pings_in_a_row_may_be_lost() {
    let arms = new_arms();
    let world = Machines::with_arming(device_config(), Machine, arms);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let path = remote.motor().arm_path();
    let me = Program::new(7, "remote");
    let mut armed = remote.link().arm(&me, &path, None).expect("armed");

    world.pass(Duration::from_millis(170));
    world.device().to_device.set_noise(|_| false);
    assert_eq!(remote.link().ping(&mut armed), Ok(()));
    assert_eq!(remote.link().ping(&mut armed), Ok(()));
    world.device().to_device.set_noise(|_| true);
    assert_eq!(remote.link().ping(&mut armed), Ok(()));
    world.pass(Duration::from_millis(300));
    assert_eq!(armed.lost(world.now()), None, "the third was answered");
    assert_eq!(armed_by(arms, MOTOR), "remote");
}

/// The word of the other board is final, also when the program has the level again.
#[test]
fn an_arming_that_the_other_board_ended_stays_over() {
    let arms = new_arms();
    let clock = SimClock::default();
    let peer: Peer<2, ARMING_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let (mut world, _line, remote) = connected(&clock, &peer, arms, 2);
    let link = remote.link();
    let (me, other) = (Program::new(7, "remote"), Program::new(8, "other"));
    let motor = remote.motor().arm_path();

    // two handles of one arming: the end of one is news to the other
    let [mut first, mut second] = world.run(async {
        let first = link.arm(&me, &motor, None).await.expect("armed");
        let second = link.arm(&me, &motor, None).await.expect("the same");
        let third = link.arm(&me, &motor, None).await.expect("the same");
        link.disarm(third, End::Closed).await.expect("disarmed");
        [first, second]
    });
    world.pass(Duration::from_millis(130));
    let lost = world.run(link.ping(&mut first)).expect_err("it is over");
    let ArmingLost::NotArmed(NotArmed::Ended(end)) = lost else {
        panic!("{lost:?} instead of the end");
    };
    assert_eq!((end.why, end.done), (Ended::Closed, true));

    world.run(async {
        let _other = link.arm(&other, &motor, None).await.expect("free again");
        // the last arming the board remembers here is another program's
        let lost = link.ping(&mut second).await;
        assert_eq!(lost, Err(ArmingLost::NotArmed(NotArmed::UnknownId)));
    });
    world.pass(Duration::from_millis(600));
    let again = world.run(async {
        let _again = link.arm(&me, &motor, None).await.expect("armed again");
        link.ping(&mut first).await
    });
    assert_eq!(again, Err(lost), "the first reason stays");
}

#[test]
fn pings_end_with_the_loss_of_the_level() {
    let arms = new_arms();
    let clock = SimClock::default();
    let peer: Peer<2, ARMING_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let (mut world, line, remote) = connected(&clock, &peer, arms, 2);
    let link = remote.link();
    let me = Program::new(7, "remote");
    let motor = remote.motor().arm_path();
    let armed = world.run(link.arm(&me, &motor, None));
    let mut armed = armed.expect("armed");

    line.set_lost(true);
    let lost = world.run(link.ping_while_armed(&mut armed));
    assert_eq!(lost, ArmingLost::Silent);
    world.pass(Duration::from_millis(1));
    assert_eq!(end_of(arms, MOTOR).why, Ended::TimeOver);
}

/// A dropped `Armed` says nothing: the time runs out. Here a person chose that the outputs stay on then.
#[test]
fn a_program_sees_that_a_level_goes_on_without_it() {
    let arms = new_arms();
    arms.set_without_host(FAN, WithoutHost::KeepGoing);
    let clock = SimClock::default();
    let peer: Peer<2, ARMING_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let (mut world, _line, remote) = connected(&clock, &peer, arms, 2);
    let link = remote.link();
    let me = Program::new(7, "remote");
    let fan = remote.fan().arm_path();
    let armed = world.run(link.arm(&me, &fan, None)).expect("armed");
    assert!(armed.keeps_going());

    drop(armed);
    world.pass(Duration::from_millis(1900));
    assert_eq!(armed_by(arms, FAN), "remote");
    world.pass(Duration::from_millis(100));
    let end = end_of(arms, FAN);
    assert_eq!((end.why, end.kept), (Ended::TimeOver, true));
}

/// The trait is not the first item of every level, and an array index is part of the path.
#[test]
fn an_arm_path_leads_to_the_trait_in_its_level() {
    let peer: Peer<2, 64, SimClock> = Peer::with_clock(SimClock::default());
    let machine = remote::Remote::new(&peer);
    let numbers = |path: &[ResourceIndex]| path.iter().map(|n| n.get()).collect::<Vec<_>>();
    assert_eq!(numbers(&machine.motor().arm_path()), [0, 0].map(UNib32));
    assert_eq!(numbers(&machine.axis(3).arm_path()), [1, 3, 0].map(UNib32));
    assert_eq!(numbers(&machine.laser().arm_path()), [2, 1].map(UNib32));
}

/// A commit goes to the level itself, one path element less than its items have (CLT-14).
#[test]
fn a_level_commits_its_staged_properties() {
    let peer: Peer<2, 64, SimClock> = Peer::with_clock(SimClock::default());
    let machine = remote::Remote::new(&peer);
    drop(machine.commit_staged());
    drop(machine.axis(3).commit_staged());
}
