use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::ww_version::GlobalTypeId;
use ww_chorus::{
    ChorusMessage, ChorusMessageOwned, ChorusTarget, Node, Role as BusRole, SyncPointIndex,
    SyncSeq, Table,
};

use super::*;

/// The time runs by `ms`, and the device does what is due at each of them.
fn run_for<Q: TimedRequests, H>(device: &mut Device<Q, H>, ms: u64)
where
    H: BusRequests<CanNodeId> + BusMedium<CanNodeId, Tx, Rx>,
{
    for _ in 0..ms {
        device.advance(1);
    }
}

/// A request that arrives during the steps and is due after them waited for the level like any other.
#[test]
fn a_timed_request_that_arrives_during_the_steps_is_dropped() {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let server = timed_server(&wire, &clock, holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    let mut device = device.on_the_medium();
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.board.steps.push_back(Step::Again(Millis::new(100)));
    let (token, how) = (HoldToken::from_random(A), HoldEnd::Lost);
    device.push_request(1, &hold(100, MOTOR_AT, &HoldOp::End { token, how }));
    device.run();
    let on = write(0, BRIDGE_ON, 9);
    let on = Request::from_ww_bytes(&on).unwrap().kind;
    let now = device.clock.0.get();
    for (seq, due) in [(101, now + 100), (102, now + 150)] {
        device.push_request(1, &at(seq, due, BRIDGE_ON, &on));
    }
    run_for(&mut device, 300);
    assert_eq!(device.board.writes(), MOTOR_LOST);
    for seq in [101, 102] {
        device.answer(1, seq).refused_at(err_seq::HOLD_IN_USE);
    }
    // what comes after the safe state is a new command
    let due = device.clock.0.get() + 50;
    device.push_request(1, &at(103, due, BRIDGE_ON, &on));
    run_for(&mut device, 50);
    assert_eq!(device.board.writes(), ["set [0, 1, 0]=9"]);
}

const SUPPLY: GlobalTypeId = GlobalTypeId::new(77);
const fn id(id: u32) -> ResourceIndex {
    ResourceIndex::new(UNib32(id))
}

/// The first output of the board is a role of a bus, and its staged values are applied by a sync.
static BUS: Table = Table {
    roles: &[BusRole {
        gid: SUPPLY,
        base: &[id(1), id(0)],
        each: &[],
    }],
    groups: &[],
    sync_points: &[&[&[id(1), id(0)]]],
};

fn push_bus<Q: TimedRequests, H>(device: &Device<Q, H>, from: u8, message: &ChorusMessage<'_>)
where
    H: BusRequests<CanNodeId>,
{
    let mut buf = [0; 128];
    let bytes = message.to_ww_bytes(&mut buf).unwrap().to_vec();
    let mut wire = device.wire.borrow_mut();
    wire.to_device.push_back((from, Kind::Data1 as u8, bytes));
}

/// The queue of a node on a bus is one more place where a request waits.
#[test]
fn a_timed_request_of_the_bus_is_dropped_and_answered() {
    let holds = new_holds();
    let (wire, clock) = (SharedWire::default(), HandClock::new());
    let bus = leak(Node::<1, 1, 64, 4>::new(&BUS));
    let server = bare_server(&wire, &clock)
        .with_chorus(bus, shared_time(&clock))
        .with_lifecycle(holds);
    let device = Device::new(server, Board::new(holds.gate()), wire, clock);
    let mut device = device.on_the_medium();
    device.connect(1);
    device.take(1, OUTPUT_AT, A, "bench").granted();

    let set = |seq, value: &'static [u8; 1]| ChorusMessage::Write {
        seq: UNib32(seq),
        target: ChorusTarget::Item {
            trait_gid: SUPPLY,
            item: id(0),
        },
        data: TailBytes(value),
    };
    let sync = ChorusMessage::Sync {
        seq: UNib32(8),
        point: SyncPointIndex::new(UNib32(0)),
        n: SyncSeq::new(1),
    };
    let on = set(7, &[9]);
    let now = device.clock.0.get();
    for inner in [&on, &sync] {
        let t = UnixMicros::from_raw((EPOCH_MS + now + 2100) * 1000);
        let inner = RefBox::new(inner);
        let seq = UNib32(0);
        push_bus(&device, 9, &ChorusMessage::At { seq, t, inner });
    }
    device.run();
    device.board.staged.push(5);
    assert!(device.board.take_log().is_empty(), "they wait");

    device.advance(2000);
    device.board.staged.push(6);
    run_for(&mut device, 200);
    assert_eq!(device.board.take_log(), ["forget 2", "set [1, 0, 0]=0"]);
    let wire = device.wire.borrow();
    let to_node = wire.to_hosts.iter().filter(|(to, ..)| *to == 9);
    let mut refused: Vec<_> = to_node
        .map(
            |(_, _, bytes)| match ChorusMessageOwned::from_ww_bytes_owned(bytes).unwrap() {
                ChorusMessageOwned::Refused { seq, error } => (seq.0, format!("{error:?}")),
                other => panic!("{other:?}"),
            },
        )
        .collect();
    refused.sort();
    assert_eq!(refused.len(), 2, "{refused:?}");
    for ((seq, error), sent) in refused.iter().zip([7, 8]) {
        assert_eq!(*seq, sent);
        assert!(error.contains("InUse"), "{error}");
    }
    drop(wire);
    // what comes after the safe state is a new command
    push_bus(&device, 9, &set(0, &[4]));
    device.run();
    assert_eq!(device.board.writes(), ["set [1, 0, 0]=4"]);
}

/// A sync runs its commits one after the other: the end of a hold between two of them takes the rest.
#[test]
fn the_rest_of_a_sync_is_dropped() {
    static TWO: Table = Table {
        roles: &[],
        groups: &[],
        sync_points: &[&[&[id(0)], &[id(1), id(0)]]],
    };
    let mut bus = Node::<1, 1, 64, 1>::new(&TWO);
    let sync = ChorusMessage::Sync {
        seq: UNib32(8),
        point: SyncPointIndex::new(UNib32(0)),
        n: SyncSeq::new(1),
    };
    let (mut buf, mut out) = ([0; 32], [0; 32]);
    let received = ww_chorus::Received {
        from: wire_weaver::NodeId(9),
        to: ww_chorus::Destination::All,
        priority: Priority::URGENT,
        message: sync.to_ww_bytes(&mut buf).unwrap(),
    };
    let shared = || SharedTime::Locked(UnixMicros::from_raw(0));
    assert!(bus.receive(&received, shared, &mut out).is_none());
    let output = |request: &[u8]| ids_of(&Request::from_ww_bytes(request).unwrap()) == OUTPUT_AT;
    assert!(
        bus.forget_if(output).is_none(),
        "what just came is a new command"
    );
    assert!(bus.next_request().is_some());
    assert!(bus.forget_if(|_| false).is_none());
    let (connection, waiting) = bus.forget_if(output).expect("the second commit");
    assert_eq!((waiting.seq, waiting.priority), (8, Priority::URGENT));
    assert_eq!(connection, ww_chorus::connection(received.from));
    assert!(bus.next_request().is_none());
}

/// A device that goes down runs nothing else between its steps, on the blocking server too.
#[test]
fn a_blocking_server_that_goes_down_runs_nothing_else() {
    let holds = new_holds();
    let clock = HandClock::new();
    let mut board = Board::new(holds.gate());
    let mut server = blocking::Server::new(
        config(),
        NoSink,
        leak([0; 64]),
        leak([0; 576]),
        leak([0; 512]),
        leak([0; 512]),
    )
    .with_timed(leak(AtQueue::<4, 64>::new()), shared_time(&clock))
    .with_lifecycle(holds);
    let now = || Instant::from_millis(clock.0.get());
    server.on_transport_up(now());
    for message in [
        Message::Hello(Hello::new(Role::Host, ww_client_server::GENERATION, 5)),
        Message::LinkSetup(LinkSetup {
            host_user_version: lifecycle_api::BENCH_FULL_GID,
            host_max_message_len: 512,
            token: 5,
            client_meta: None,
            host_user_wire: Some(lifecycle_api::BENCH_WIRE_VERSION),
            host_model_wire: None,
        }),
        Message::Data {
            channel: 0,
            bytes: &at(
                1,
                clock.0.get() + 20,
                LED,
                &Request::from_ww_bytes(&write(0, LED, 9)).unwrap().kind,
            ),
        },
    ] {
        let mut buf = [0; 512];
        let (kind, payload) = message.encode(&mut buf).unwrap();
        server.on_message(now(), kind, payload, &mut board);
    }
    assert!(server.is_up());
    board.steps.push_back(Step::Again(Millis::new(50)));
    let ticks = || {
        clock.advance(1);
        now()
    };
    server.on_going_down(GoingDown::Reboot, ticks, &mut board);
    assert_eq!(
        board.writes(),
        [&MOTOR_LOST[..], &["set [1, 0, 0]=0"][..]].concat()
    );
}

/// The outputs of a level that acts are not safe yet, so a request that restarts the device is still refused.
#[test]
fn a_level_counts_as_held_until_its_last_step() {
    let mut device = device();
    let gate = device.board.gate;
    device.connect(1);
    device.take(1, MOTOR_AT, A, "bench").granted();
    device.board.steps.push_back(Step::Again(Millis::new(50)));
    device.advance(500);
    device.advance(49);
    assert!(gate.any_held());
    device.advance(1);
    assert!(!gate.any_held());
    device.go_down(GoingDown::Update);
    assert!(!gate.any_held(), "a device that went down can be restarted");
}

/// An array has places for its first elements only.
#[test]
fn a_hold_on_an_element_without_a_place_says_why() {
    let mut device = device();
    device.connect(1);
    for (element, at) in [("2", &[1, 2][..]), ("4000000000", &[1, 4_000_000_000])] {
        let error = device
            .take(1, at, A, "bench")
            .refused_at(err_seq::HOLD_LEVEL);
        let reason = format!("element {element} has no place, raise `hold_elements`");
        assert!(error.contains(&reason), "{error}");
    }
    let error = device
        .take(1, LED, A, "bench")
        .refused_at(err_seq::HOLD_LEVEL);
    assert!(!error.contains("place"), "{error}");
}
