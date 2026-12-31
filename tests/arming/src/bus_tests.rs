//! Requests that a node on a bus keeps for later (ww_chorus) are one more thing that waits for a level.

use crate::device::{HandClock, SharedWire, bare_server, finish, leak, poll, shared_time};
use crate::machine::{AsyncMachine, Machine, MachineArms};
use crate::requests::*;
use std::pin::pin;
use std::task::Poll;
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, DeserializeShrinkWrapOwned, RefBox, SerializeShrinkWrap, UNib32,
};
use wire_weaver::ww_version::GlobalTypeId;
use ww_arming::End;
use ww_chorus::{
    ChorusMessage, ChorusMessageOwned, ChorusTarget, Node, Role, SyncPointIndex, SyncSeq, Table,
};
use ww_client_server::timed::SharedTime;
use ww_client_server::{PathKind, Request, ResourceIndex};
use ww_device::ww_link::{Kind, Message};
use ww_si::origins::UnixMicros;

const AXIS: GlobalTypeId = GlobalTypeId::new(77);
const JOG: u32 = 3;

const fn id(id: u32) -> ResourceIndex {
    ResourceIndex::new(UNib32(id))
}

/// The first axis of the machine is a role of the bus, and a sync applies its staged values.
static BUS: Table = Table {
    roles: &[Role {
        gid: AXIS,
        base: &[id(1), id(0)],
        each: &[],
        lasting: &[],
    }],
    groups: &[],
    sync_points: &[&[&[id(1), id(0)]]],
};

/// The machine's fan as the role.
static FAN_BUS: Table = Table {
    roles: &[Role {
        gid: AXIS,
        base: &[id(4)],
        each: &[],
        lasting: &[],
    }],
    groups: &[],
    sync_points: &[],
};

const SYNC: ChorusMessage<'static> = ChorusMessage::Sync {
    seq: UNib32(8),
    point: SyncPointIndex::new(UNib32(0)),
    n: SyncSeq::new(1),
};

/// The program is host 1, the other node of the bus is 9.
const NODE: u8 = 9;

fn push(wire: &SharedWire, from: u8, message: (u8, Vec<u8>)) {
    let mut wire = wire.borrow_mut();
    wire.to_device.push_back((from, message.0, message.1));
}

fn encoded(message: &Message<'_>) -> (u8, Vec<u8>) {
    let mut buf = [0; 512];
    let (kind, payload) = message.encode(&mut buf).unwrap();
    (kind, payload.to_vec())
}

fn on_bus(message: &ChorusMessage<'_>) -> (u8, Vec<u8>) {
    let bytes = message.to_ww_bytes(&mut [0; 128]).unwrap().to_vec();
    (Kind::Data1 as u8, bytes)
}

fn request(bytes: &[u8]) -> (u8, Vec<u8>) {
    encoded(&Message::Data { channel: 0, bytes })
}

#[test]
fn a_timed_request_of_the_bus_is_dropped_and_answered() {
    let arms: &'static MachineArms = leak(MachineArms::new(AsyncMachine::TABLE));
    let mut machine = AsyncMachine::new(arms);
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let bus = leak(Node::<1, 1, 64, 4>::new(&BUS));
    let mut server = bare_server(&wire, &clock)
        .with_chorus(bus, shared_time(&clock))
        .with_arming(arms);
    let mut advance = |ms: u64| {
        for ms in std::iter::once(0).chain(std::iter::repeat_n(1, ms as usize)) {
            clock.advance(ms);
            loop {
                let ready = poll(pin!(server.wait()));
                let Poll::Ready(ready) = ready else { break };
                finish(server.handle(ready, &mut machine), &clock);
            }
        }
        machine.ran()
    };
    wire.borrow_mut().up = true;
    for message in setup(1) {
        push(&wire, 1, encoded(&message));
    }
    push(&wire, 1, request(&arm_for(1, AXIS_0, A, "bench", None)));
    push(&wire, 1, request(&write(2, AXIS_0_SPEED, 40)));
    let jog = |seq| ChorusMessage::Call {
        seq: UNib32(seq),
        target: ChorusTarget::Item {
            trait_gid: AXIS,
            item: id(JOG),
        },
        args: TailBytes(&[]),
    };
    let due = UnixMicros::from_raw((EPOCH_MS + clock.ms() + 1100) * 1000);
    for inner in [&jog(7), &SYNC] {
        let (seq, inner) = (UNib32(0), RefBox::new(inner));
        let later = ChorusMessage::At { seq, t: due, inner };
        push(&wire, NODE, on_bus(&later));
    }
    assert!(advance(999).is_empty(), "they wait");
    assert_eq!(advance(1), ["axis[0].speed 0"]);
    push(&wire, 1, request(&arm_for(3, AXIS_0, A, "bench", None)));
    assert!(advance(200).is_empty(), "also with the level armed again");

    let refused = |(to, _, bytes): &(u8, u8, Vec<u8>)| {
        (*to == NODE).then(
            || match ChorusMessageOwned::from_ww_bytes_owned(bytes).unwrap() {
                ChorusMessageOwned::Refused { seq, error } => (seq.0, format!("{error:?}")),
                other => panic!("{other:?}"),
            },
        )
    };
    let mut refused: Vec<_> = wire.borrow().to_hosts.iter().filter_map(refused).collect();
    refused.sort();
    assert_eq!(refused.len(), 2, "{refused:?}");
    for ((seq, error), sent) in refused.iter().zip([7, 8]) {
        assert_eq!(*seq, sent);
        assert!(error.contains("InUse"), "{error}");
    }
    // what comes after the safe values is a new command
    push(&wire, NODE, on_bus(&jog(0)));
    assert_eq!(advance(0), ["axis[0].jog"]);
    push(&wire, 1, request(&disarm(4, AXIS_0, A, End::Closed)));
    assert_eq!(advance(0), ["axis[0].speed 0"]);
}

/// A stop to all boards asks for no reply and needs no program; the lock of the machine (CBUS-26) lets it through.
#[test]
fn a_locked_machine_takes_a_stop_from_the_bus() {
    let arms: &'static MachineArms = leak(MachineArms::new(AsyncMachine::TABLE));
    let mut machine = AsyncMachine::new(arms);
    machine.lock();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let bus = leak(Node::<1, 1, 64, 4>::new(&FAN_BUS));
    let mut server = bare_server(&wire, &clock)
        .with_chorus(bus, shared_time(&clock))
        .with_arming(arms);
    wire.borrow_mut().up = true;
    let off = ChorusMessage::Write {
        seq: UNib32(0),
        target: ChorusTarget::Item {
            trait_gid: AXIS,
            item: id(1),
        },
        data: TailBytes(&[0]),
    };
    push(&wire, NODE, on_bus(&off));
    loop {
        let ready = poll(pin!(server.wait()));
        let Poll::Ready(ready) = ready else { break };
        finish(server.handle(ready, &mut machine), &clock);
    }
    assert_eq!(machine.ran(), ["fan.on false"]);
}

/// A sync runs its commits one after the other: the end of an arming between two of them takes the rest.
#[test]
fn the_rest_of_a_sync_is_dropped() {
    static TWO: Table = Table {
        roles: &[],
        groups: &[],
        sync_points: &[&[&[id(0)], &[id(1), id(0)]]],
    };
    let mut bus = Node::<1, 1, 64, 1>::new(&TWO);
    let (mut buf, mut out) = ([0; 32], [0; 32]);
    let received = ww_chorus::Received {
        from: wire_weaver::NodeId(NODE.into()),
        to: ww_chorus::Destination::All,
        priority: Priority::URGENT,
        message: SYNC.to_ww_bytes(&mut buf).unwrap(),
    };
    let shared = || SharedTime::Locked(UnixMicros::from_raw(0));
    assert!(bus.receive(&received, shared, &mut out).is_none());
    let axis = |request: &[u8]| {
        let PathKind::Absolute { path } = Request::from_ww_bytes(request).unwrap().path_kind else {
            return false;
        };
        path.iter().map(|id| id.unwrap().get().0).eq([1, 0])
    };
    assert!(
        bus.forget_if(axis).is_none(),
        "what just came is a new command"
    );
    assert!(bus.next_request().is_some());
    assert!(bus.forget_if(|_| false).is_none());
    let (connection, waiting) = bus.forget_if(axis).expect("the second commit");
    assert_eq!((waiting.seq, waiting.priority), (8, Priority::URGENT));
    assert_eq!(connection, ww_chorus::connection(received.from));
    assert!(bus.next_request().is_none());
}
