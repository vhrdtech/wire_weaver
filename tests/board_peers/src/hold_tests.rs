//! One board holds a level of another (SRV-118). The board that is held serves `lifecycle_api` with its levels
//! written out here; the holder is the generated client of firmware.

use std::time::Duration;

use board_sim::line::{End, Line};
use board_sim::tasks::{Mailbox, SimClock, World};
use embassy_futures::select::{Either, Either3, select, select3};
use lifecycle_api::{BENCH_FULL_GID, BENCH_WIRE_VERSION};
use tests_common::blocking_line::{Packets, Sim};
use wire_weaver::lifecycle::{
    CheckError, Event, HoldRule, Level, LevelKey, Levels, Place, SafeValue, Step,
};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{Error as ShrinkWrapError, UNib32};
use wire_weaver::ww_version::FullVersion;
use wire_weaver::{
    BlockingEventQueue, CallContext, EventQueue, WireWeaverApiBackend, WireWeaverAsyncApiBackend,
};
use ww_client_server::hold::{
    HeldWrite, HoldDescription, HoldEnd, HoldEvent, HoldState, ser_answer,
};
use ww_client_server::{ErrorKindDiscriminants, Request, ResourceIndex, resource_path};
use ww_device::client::blocking::{Buffers, Clock as _};
use ww_device::client::hold::{DescribeError, HOLD_SLOT_LEN, HoldLost, Holder};
use ww_device::client::{CallError, Client, LINK_MESSAGE_LEN_MAX, Peer};
use ww_device::lifecycle::Holds;
use ww_device::{Clock, Instant, Server};
use ww_si::{Fixed, Millis};

use crate::board::{api_impl, token};

/// The generated client, async.
pub mod remote {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Bench for Remote,
        client = "embedded", use_async = true,
    );
}

/// The generated client, blocking.
mod remote_blocking {
    wire_weaver::ww_codegen!(
        lifecycle_api :: Bench for Remote,
        client = "embedded", use_async = false,
    );
}

/// The motor, two outputs and the whole board around them.
const PLACES: usize = 4;

const fn place(number: u8) -> Place {
    Place::new(number).expect("fewer places than a gate has bits")
}

const LEVELS: &[Level] = &[
    Level {
        key: LevelKey::new(1),
        path: &[Some(0)],
        first: place(0),
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required: true,
            keep_going: false,
            time: Millis::new(500),
            time_max: Millis::new(1000),
        }),
        limit: None,
    },
    Level {
        key: LevelKey::new(2),
        path: &[Some(1), None],
        first: place(1),
        elements: Fixed::new(2),
        hold: Some(HoldRule {
            required: false,
            keep_going: true,
            time: Millis::new(2000),
            time_max: Millis::new(2000),
        }),
        limit: None,
    },
    // `lifecycle_api` declares none here: the test's own, around the others
    Level {
        key: LevelKey::new(3),
        path: &[],
        first: place(3),
        elements: Fixed::new(1),
        hold: Some(HoldRule {
            required: false,
            keep_going: false,
            time: Millis::new(500),
            time_max: Millis::new(1000),
        }),
        limit: None,
    },
];

/// The board that is held: its server answers the holds, nothing else is asked of it.
pub struct Held;

impl Levels for Held {
    fn levels(&self) -> &'static [Level] {
        LEVELS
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

impl WireWeaverAsyncApiBackend for Held {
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
        BENCH_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

impl WireWeaverApiBackend for Held {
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
        BENCH_FULL_GID
    }

    fn levels(&mut self) -> Option<&mut dyn Levels> {
        Some(self)
    }
}

pub fn new_holds() -> &'static Holds<PLACES> {
    Box::leak(Box::new(Holds::new()))
}

pub fn device_config() -> ww_device::LinkConfig<'static> {
    ww_device::LinkConfig::new(
        BENCH_FULL_GID,
        BENCH_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

async fn serve_held(end: End, clock: SimClock, holds: &'static Holds<PLACES>) {
    let (tx, rx) = end.halves();
    let (mut scratch, mut events) = ([0; 512], [0; 512]);
    let mut server = Server::new(device_config(), tx, rx, clock, &mut scratch, &mut events)
        .with_lifecycle(holds);
    let mut board = Held;
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut board).await;
    }
}

/// The loop of the holding board.
async fn run_link<const BYTES: usize>(end: End, clock: SimClock, peer: &Peer<2, BYTES, SimClock>) {
    let (tx, rx) = end.halves();
    let mut scratch = [0; LINK_MESSAGE_LEN_MAX];
    let link = peer.on_line(remote::link_config(token));
    let mut client = Client::new(tx, rx, clock, &mut scratch, [link]);
    client.run().await
}

#[test]
fn a_reset_of_the_holder_ends_its_hold_after_the_hold_time() {
    let holds = new_holds();
    let clock = SimClock::default();
    let peer: Peer<2, HOLD_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let reset: Mailbox<()> = Mailbox::new();
    let mut world = World::new(&clock);
    let [holder, held] = Line::default().ends();
    world.spawn(serve_held(held, clock.clone(), holds));

    let remote = remote::Remote::new(&peer);
    let (of_link, pulled) = (clock.clone(), reset.clone());
    let of_peer = &peer;
    world.spawn(async move {
        let program = async {
            remote.connected().await;
            let path = remote.motor().hold_path();
            let me = Holder::new(7, "remote");
            let taken = remote.link().take_hold(me, path, None).await;
            let mut hold = taken.expect("taken");
            assert_eq!(hold.time(), Millis::new(500), "the author's time");
            remote.link().feed_while_held(&mut hold).await;
            panic!("the hold ended while its board runs");
        };
        // a reset drops the link and the program at once
        match select3(run_link(holder, of_link, of_peer), program, pulled.take()).await {
            Either3::First(()) | Either3::Second(()) => unreachable!("neither returns"),
            Either3::Third(()) => {}
        }
    });

    world.pass(Duration::from_secs(2));
    assert!(holds.gate().is_held(place(0)), "fed for four hold times");
    let other = world.run(async {
        let path = remote.motor().hold_path();
        let link = remote.link();
        link.take_hold(Holder::new(8, "other"), path, None)
            .await
            .err()
    });
    assert!(
        matches!(other, Some(CallError::Common(CommonError::InUse { .. }))),
        "{other:?}"
    );

    reset.push(());
    world.pass(Duration::from_millis(300));
    assert!(holds.gate().is_held(place(0)), "the hold time isn't over");
    world.pass(Duration::from_millis(200));
    assert!(!holds.gate().is_held(place(0)));
}

#[test]
fn a_hold_is_described_and_ended() {
    let holds = new_holds();
    let clock = SimClock::default();
    let peer: Peer<2, 256, SimClock> = Peer::with_clock(clock.clone());
    let mut world = World::new(&clock);
    let [holder, held] = Line::default().ends();
    world.spawn(serve_held(held, clock.clone(), holds));
    world.spawn(run_link(holder, clock.clone(), &peer));
    let remote = remote::Remote::new(&peer);
    let now = clock.clone();

    world.run(async {
        remote.connected().await;
        let link = remote.link();
        let path = remote.motor().hold_path();
        let me = Holder::new(7, "remote");
        let mut hold = link
            .take_hold(me, path, Some(Millis::new(800)))
            .await
            .expect("taken");
        assert_eq!(hold.time(), Millis::new(800));

        let reply = link.describe_hold(&path).await.expect("answered");
        let description = reply.get().expect("described");
        assert!(description.terms.expect("can be held").required);
        assert_eq!(description.holder, Some("remote"));
        drop(reply);

        let reply = link.end_hold(&mut hold, HoldEnd::Leave).await;
        let reply = reply.expect("answered");
        assert!(matches!(
            reply.get(),
            Err(CallError::Common(CommonError::Refused { .. }))
        ));
        drop(reply);
        assert!(hold.is_open(now.now()), "a refused end changes nothing");

        let value = [0];
        let writes = [HeldWrite {
            path: RefVec::Slice {
                slice: &resource_path([0]),
            },
            value: RefVec::new_bytes(&value),
        }];
        let reply = link.keep_hold_values(&hold, &writes).await;
        let reply = reply.expect("answered");
        let kept = reply.get().expect("the list is taken");
        assert_eq!(kept.kept.get().0, 0, "this board has nothing to write");
        assert_eq!(kept.refused.iter().count(), 1);
        drop(reply);

        let reply = link.end_hold(&mut hold, HoldEnd::Closed).await;
        let reply = reply.expect("answered");
        let Ok(HoldState::Ended { record }) = reply.get() else {
            panic!("not ended");
        };
        assert_eq!((record.event, record.who), (HoldEvent::Closed, "remote"));
        drop(reply);
        assert!(!hold.is_open(now.now()));
        assert!(!holds.gate().is_held(place(0)));

        // an element of an array is a place of its own, a level without a hold has none
        let path = remote.supply(1).hold_path();
        let _held = link.take_hold(me, path, None).await.expect("taken");
        assert!(holds.gate().is_held(place(2)));
        assert!(!holds.gate().is_held(place(1)));
        let led = link.take_hold(me, resource_path([2]), None).await;
        let Err(CallError::Refused(refusal)) = led else {
            panic!("a level without a hold");
        };
        assert!(refusal.is(ErrorKindDiscriminants::OperationNotSupported));
    });
}

#[test]
fn a_blocking_client_holds_a_level() {
    let holds = new_holds();
    let world = Sim::<Packets, Held, _>::with_lifecycle(device_config(), Held, holds);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let path = remote.motor().hold_path();
    let mut hold = remote
        .link()
        .take_hold(Holder::new(7, "remote"), path, None)
        .expect("taken");
    assert_eq!(remote.link().feed_hold(&mut hold), Ok(()), "not due");

    world.pass(Duration::from_millis(170));
    let fed = remote.link().feed_hold(&mut hold);
    assert_eq!(fed, Ok(()));

    let other = remote
        .link()
        .take_hold(Holder::new(8, "other"), path, None)
        .err();
    let Some(CallError::Common(CommonError::InUse { by })) = other else {
        panic!("not refused");
    };
    assert!(format!("{by:?}").contains("remote"), "{by:?}");

    // a sign without an answer leaves the hold open, the next one may arrive
    world.pass(Duration::from_millis(170));
    world.device().to_host.set_noise(|_| false);
    let fed = remote.link().feed_hold(&mut hold);
    world.device().to_host.set_noise(|_| true);
    assert_eq!(fed, Ok(()), "no answer is no loss yet");
    assert!(hold.is_open(world.now()));

    assert_eq!(remote.link().feed_hold(&mut hold), Ok(()), "the next one");

    // a new link within the hold time
    remote.link().disconnect();
    remote.link().reconnect().expect("connected again");
    world.pass(Duration::from_millis(170));
    assert_eq!(remote.link().feed_hold(&mut hold), Ok(()));
    assert!(holds.gate().is_held(place(0)));

    let state = remote.link().end_hold(&mut hold, HoldEnd::Closed);
    let Ok(HoldState::Ended { record }) = state else {
        panic!("not ended");
    };
    assert_eq!(record.who, "remote");
    assert!(!holds.gate().is_held(place(0)));
}

#[test]
fn one_holder_holds_a_level_and_one_inside_it_another_gets_neither() {
    let holds = new_holds();
    let clock = SimClock::default();
    let peer: Peer<2, HOLD_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let mut world = World::new(&clock);
    let [holder, held] = Line::default().ends();
    world.spawn(serve_held(held, clock.clone(), holds));
    world.spawn(run_link(holder, clock.clone(), &peer));
    let remote = remote::Remote::new(&peer);
    let now = clock.clone();

    world.run(async {
        remote.connected().await;
        let link = remote.link();
        let (me, other) = (Holder::new(7, "remote"), Holder::new(8, "other"));
        let motor = remote.motor().hold_path();
        let board: [ResourceIndex; 0] = [];
        let inner = link.take_hold(me, motor, None).await.expect("the motor");
        let mut outer = link.take_hold(me, board, None).await.expect("around it");

        let refused = link.take_hold(other, board, None).await.err();
        assert!(
            matches!(refused, Some(CallError::Common(CommonError::InUse { .. }))),
            "{refused:?}"
        );
        let output = remote.supply(0).hold_path();
        let refused = link.take_hold(other, output, None).await.err();
        assert!(
            matches!(refused, Some(CallError::Common(CommonError::InUse { .. }))),
            "{refused:?}"
        );

        let reply = link.end_hold(&mut outer, HoldEnd::Closed).await;
        assert!(matches!(
            reply.expect("answered").get(),
            Ok(HoldState::Ended { .. })
        ));
        assert!(inner.is_open(now.now()));
        assert!(holds.gate().is_held(place(0)), "its own hold stays");
        let _other = link
            .take_hold(other, output, None)
            .await
            .expect("free again");
    });
}

/// A board whose description of a level is longer than a small slot.
struct LongDescription;

impl WireWeaverAsyncApiBackend for LongDescription {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        _origin: &CallContext,
        _out: &mut EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let seq = Request::from_ww_bytes(data)?.seq.0;
        let name = "a".repeat(2 * HOLD_SLOT_LEN);
        let description = HoldDescription {
            terms: None,
            holder: Some(&name),
            last: None,
            values: RefVec::Slice { slice: &[] },
        };
        ser_answer(scratch, seq, &description)
    }

    fn version(&self) -> FullVersion<'_> {
        BENCH_FULL_GID
    }
}

#[test]
fn a_description_longer_than_a_slot_says_so() {
    let clock = SimClock::default();
    let peer: Peer<2, HOLD_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let mut world = World::new(&clock);
    let [holder, held] = Line::default().ends();
    let of_board = clock.clone();
    world.spawn(async move {
        let (tx, rx) = held.halves();
        let (mut scratch, mut events) = ([0; 512], [0; 512]);
        let mut server = Server::new(device_config(), tx, rx, of_board, &mut scratch, &mut events);
        loop {
            let ready = server.wait().await;
            server.handle(ready, &mut LongDescription).await;
        }
    });
    world.spawn(run_link(holder, clock.clone(), &peer));
    let remote = remote::Remote::new(&peer);

    world.run(async {
        remote.connected().await;
        let path = remote.motor().hold_path();
        let described = remote.link().describe_hold(&path).await;
        assert!(matches!(described, Err(DescribeError::AnswerTooLong)));
    });
}

/// A program that stops feeding, as one whose board resets, loses its hold and is told so.
#[test]
fn a_blocking_client_that_stops_feeding_loses_its_hold() {
    let holds = new_holds();
    let world = Sim::<Packets, Held, _>::with_lifecycle(device_config(), Held, holds);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let path = remote.motor().hold_path();
    let me = Holder::new(7, "remote");
    let mut hold = remote.link().take_hold(me, path, None).expect("taken");

    world.pass(Duration::from_millis(600));
    assert!(!holds.gate().is_held(place(0)));
    assert_eq!(remote.link().feed_hold(&mut hold), Err(HoldLost::Silent));
    assert_eq!(remote.link().feed_hold(&mut hold), Err(HoldLost::Silent));
}

#[test]
fn a_call_without_an_answer_does_not_hold_back_the_signs() {
    let holds = new_holds();
    let clock = SimClock::default();
    let peer: Peer<3, HOLD_SLOT_LEN, SimClock> = Peer::with_clock(clock.clone());
    let mut world = World::new(&clock);
    let [holder, held] = Line::default().ends();
    world.spawn(serve_held(held, clock.clone(), holds));
    let of_link = clock.clone();
    let of_peer = &peer;
    world.spawn(async move {
        let (tx, rx) = holder.halves();
        let mut scratch = [0; LINK_MESSAGE_LEN_MAX];
        // room for one request at a time, as a node of a bus often has
        let link = of_peer
            .on_line(remote::link_config(token))
            .with_in_flight_max(1);
        let mut client = Client::new(tx, rx, of_link, &mut scratch, [link]);
        client.run().await
    });
    let remote = remote::Remote::new(&peer);
    let now = clock.clone();

    world.run(async {
        remote.connected().await;
        let path = remote.motor().hold_path();
        let me = Holder::new(7, "remote");
        let mut hold = remote
            .link()
            .take_hold(me, path, None)
            .await
            .expect("taken");
        // `Held` answers no request but those of holds
        let slow = async {
            _ = remote
                .motor()
                .read_enabled()
                .with_timeout(Millis::new(1500))
                .call()
                .await;
        };
        let fed = remote.link().feed_while_held(&mut hold);
        let over = select(fed, slow).await;
        assert!(matches!(over, Either::Second(())), "the hold was lost");
        assert!(hold.is_open(now.now()));
        assert!(holds.gate().is_held(place(0)));
    });
}

#[test]
fn two_signs_in_a_row_may_be_lost() {
    let holds = new_holds();
    let world = Sim::<Packets, Held, _>::with_lifecycle(device_config(), Held, holds);
    let mut buffers = Buffers::<{ remote_blocking::MESSAGE_LEN }>::new();
    let mut remote = remote_blocking::Remote::connect(
        world.line(),
        world.clone(),
        remote_blocking::link_config(token),
        &mut buffers,
    )
    .expect("connect");
    let path = remote.motor().hold_path();
    let me = Holder::new(7, "remote");
    let mut hold = remote.link().take_hold(me, path, None).expect("taken");

    world.pass(Duration::from_millis(170));
    world.device().to_device.set_noise(|_| false);
    assert_eq!(remote.link().feed_hold(&mut hold), Ok(()));
    assert_eq!(remote.link().feed_hold(&mut hold), Ok(()));
    world.device().to_device.set_noise(|_| true);
    assert_eq!(remote.link().feed_hold(&mut hold), Ok(()));
    world.pass(Duration::from_millis(300));
    assert!(hold.is_open(world.now()), "the third sign was answered");
    assert!(holds.gate().is_held(place(0)));
}
