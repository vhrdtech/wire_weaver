//! A Chorus node on a Cortex-M (CBUS-3): the other nodes of the bus are scripted here too, and frame their messages
//! for the board of `src/chorus_server.rs`, whose replies and state are checked. The shared clock is set by hand.
//!
//! A run that replies or does anything else than expected fails. Each step is bracketed by `mark_start` / `mark_end`
//! for `qemu_icount`, and prints the stack it used below `main`'s frame, from a painted stack. A step is what the
//! firmware does with the frames of one message: `ww_device::Server` waits, handles, and sends the reply. Built for
//! Cortex-M0+ (`thumbv6m-none-eabi`) it runs on the same Cortex-M3 machine, so the count is of the M0+ build's
//! instructions. `examples_mcu/fw_budget --chorus` (`just chorus-budget`) runs it and adds the flash.
//!
//! With `chorus-discovery` the board also takes part in discovery (CBUS-2): every step goes through it first, and
//! each run adds a heartbeat and a roll call. With `chorus-bus-time` it follows the bus's time (CBUS-5), then gives it.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../chorus_server.rs"]
mod chorus_server;
#[path = "../steps.rs"]
mod steps;

use chorus_bus_api::{Angle, JointTorque};
use chorus_server::{
    Assembly, BoardServer, JointBoard, ManualClock, Rx, Wire, board, board_server, own_id,
    receiver, wires,
};
use core::cell::Cell;
use core::convert::Infallible;
use core::fmt::Write;
use core::pin::pin;
use core::task::{Context as TaskContext, Poll, Waker};
use cortex_m_rt::{ExceptionFrame, entry, exception};
use cortex_m_semihosting::hio::HostStream;
use cortex_m_semihosting::{debug, hio};
use static_cell::ConstStaticCell;
use steps::{high_water, mark_end, mark_start, paint};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use ww_chorus::{ChorusError, ChorusMessage, ChorusTarget, Node, SyncPointIndex, SyncSeq};
use ww_client_server::ResourceIndex;
use ww_client_server::held::SharedTime;
use ww_device::can::CanTx;
use ww_device::chorus::{BusMedium, BusRequests};
use ww_device::link::LinkTable;
use ww_device::{FrameMeta, FramedTx, MessageRx, MessageTx, PacketSink, Server};
use ww_framer::can::CanHeadBits;
use ww_link::can::{ALL, CanNodeId, CanTransmitter, FIRST_GROUP, SourceId};
use ww_link::{CanFraming, Kind};
use ww_si::origins::UnixMicros;
use ww_version::GlobalTypeId;

/// Two roles of the bus: the board has the first one.
const JOINT: GlobalTypeId = GlobalTypeId::new(517);
const IMU: GlobalTypeId = GlobalTypeId::new(518);
/// The board's leg: it is the second of its three joints.
const LEG: u8 = 1;
/// The shared time at the start.
const EPOCH: u64 = 1_700_000_000_000_000;
/// How far ahead a call is asked for, µs.
const AHEAD: u64 = 500;
/// The seq of a roll call, and the longest a node waits before it answers one, µs.
#[cfg(feature = "chorus-discovery")]
const ROLL_CALL: (u32, u64) = (8, 0x1_0000);

/// The node of the budget: the sizes a firmware gets by default, and room for four requests at a time.
type BoardNode = Node<8, 4, 64, 4>;

/// The reply a step expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reply {
    None,
    Value(Option<i16>),
    NoSuchTrait,
    #[cfg(feature = "chorus-discovery")]
    Heartbeat,
    #[cfg(feature = "chorus-discovery")]
    Info,
    #[cfg(feature = "chorus-bus-time")]
    TimeSync,
}

/// What the board has after a step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct State {
    torque: i16,
    max: i16,
    freezes: u32,
}

/// The script's sink: frames to one node, a group or all.
struct ScriptSink {
    wire: &'static Wire,
    transmitter: CanTransmitter,
    to: u8,
}

impl PacketSink for ScriptSink {
    type Error = Infallible;
    type Framing = CanFraming;
    type Key = u8;
    const USES_PRIORITY: bool = true;

    fn switch_to(&mut self, to: u8) {
        self.to = to;
    }

    async fn write_packet(&mut self, _packet: &[u8]) -> Result<(), Infallible> {
        unreachable!("the framer writes frames")
    }

    async fn write_frame(
        &mut self,
        frame: &[u8],
        meta: FrameMeta<CanHeadBits>,
    ) -> Result<(), Infallible> {
        let head = meta.out_of_band;
        let id = self.transmitter.next_id(self.to, head, meta.priority);
        self.wire.send(id.to_raw(), frame, None).await
    }
}

/// The bench: the board, the script's side of the bus and the step it is at.
struct Bench<H: BusRequests<SourceId> + BusMedium<SourceId, chorus_server::Tx, Rx>> {
    server:
        Server<'static, chorus_server::Tx, Rx, ManualClock, (), 0, ww_device::timed::NoTimed, H>,
    board: &'static mut JointBoard,
    tx: FramedTx<'static, ScriptSink>,
    rx: Rx,
    stdout: HostStream,
    steps: usize,
    run: usize,
}

impl<H: BusRequests<SourceId> + BusMedium<SourceId, chorus_server::Tx, Rx>> Bench<H> {
    /// Sends `message` to `to`, runs the board on it and checks its reply and its state.
    fn message(
        &mut self,
        label: &str,
        to: u8,
        message: ChorusMessage<'_>,
        expected: (Reply, State),
    ) {
        let mut buf = [0; 64];
        let bytes = message.to_ww_bytes(&mut buf).expect("fits");
        self.tx.switch_to(to, Default::default());
        now(self
            .tx
            .write_message(Kind::Data1 as u8, Priority::URGENT, bytes))
        .expect("sent");
        now(self.tx.flush()).expect("sent");
        self.step(label, expected);
    }

    /// Lets the board do all it can and checks its reply and its state.
    fn step(&mut self, label: &str, expected: (Reply, State)) {
        let top = paint();
        mark_start();
        serve(&mut self.server, self.board);
        mark_end();
        let stack = high_water(top);
        let (steps, run) = (self.steps, self.run);
        writeln!(self.stdout, "bracket={steps} {label} run={run} ops=1")
            .expect("semihosting write");
        writeln!(self.stdout, "stack {stack} {label}").expect("semihosting write");
        assert_eq!(self.reply(), expected.0, "{label}: the reply");
        let state = State {
            torque: self.board.torque.get(),
            max: self.board.max.get(),
            freezes: self.board.freezes,
        };
        assert_eq!(state, expected.1, "{label}: the board");
        self.steps += 1;
    }

    /// The one reply the board sent, if any.
    fn reply(&mut self) -> Reply {
        let mut found = Reply::None;
        while ready(self.rx.wait_message()).is_some() {
            let (_, kind, message) = self.rx.message().expect("a message is ready");
            assert_eq!(kind, Kind::Data1 as u8);
            assert_eq!(found, Reply::None, "one reply");
            found = match ChorusMessage::from_ww_bytes(message).expect("a reply") {
                ChorusMessage::Value { seq, data } if seq.0 == 7 => Reply::Value(
                    (!data.0.is_empty())
                        .then(|| Angle::from_ww_bytes(data.0).expect("an angle").get()),
                ),
                #[cfg(feature = "chorus-discovery")]
                ChorusMessage::Heartbeat(_) => Reply::Heartbeat,
                #[cfg(feature = "chorus-discovery")]
                ChorusMessage::Value { seq, .. } if seq.0 == ROLL_CALL.0 => Reply::Info,
                #[cfg(feature = "chorus-bus-time")]
                ChorusMessage::TimeSync(_) => Reply::TimeSync,
                ChorusMessage::Refused { seq, error } if seq.0 == 7 => {
                    assert!(matches!(error, ChorusError::TraitNotHere), "{error:?}");
                    Reply::NoSuchTrait
                }
                other => panic!("{other:?}"),
            };
            self.rx.consume();
        }
        found
    }
}

/// The firmware's loop, until nothing is left to do.
#[inline(never)]
fn serve<H: BusRequests<SourceId> + BusMedium<SourceId, chorus_server::Tx, Rx>>(
    server: &mut Server<
        'static,
        chorus_server::Tx,
        Rx,
        ManualClock,
        (),
        0,
        ww_device::timed::NoTimed,
        H,
    >,
    board: &mut JointBoard,
) {
    while let Some(what) = ready(server.wait()) {
        now(server.handle(what, board));
    }
}

/// What `future` gives when it needs not wait.
fn ready<T>(future: impl Future<Output = T>) -> Option<T> {
    let mut cx = TaskContext::from_waker(Waker::noop());
    match pin!(future).poll(&mut cx) {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}

/// What `future` gives, which never waits: the wires always have room.
fn now<T>(future: impl Future<Output = T>) -> T {
    ready(future).expect("nothing to wait for")
}

fn item(trait_gid: GlobalTypeId, item: u32) -> ChorusTarget<'static> {
    ChorusTarget::Item {
        trait_gid,
        item: ResourceIndex::new(UNib32(item)),
    }
}

fn freeze(seq: u32) -> ChorusMessage<'static> {
    ChorusMessage::Call {
        seq: UNib32(seq),
        target: item(JOINT, 2),
        args: TailBytes(&[]),
    }
}

fn read(seq: u32, target: ChorusTarget<'static>) -> ChorusMessage<'static> {
    ChorusMessage::Read {
        seq: UNib32(seq),
        target,
    }
}

fn step(n: u8) -> ChorusMessage<'static> {
    ChorusMessage::Sync {
        seq: UNib32(0),
        point: SyncPointIndex::new(UNib32(0)),
        n: SyncSeq::new(n),
    }
}

/// The board hears a master, then takes over from it, twice.
#[cfg(feature = "chorus-bus-time")]
fn bus_time<H: BusRequests<SourceId> + BusMedium<SourceId, chorus_server::Tx, Rx>>(
    bench: &mut Bench<H>,
    wires: &'static chorus_server::Wires,
    clock: &'static Cell<u64>,
    state: State,
) {
    use ww_chorus::ww_chorus_api::{TimeQuality, TimeSync, TimeSyncSeq};
    const PERIOD: u64 = 250_000;
    const SYNCS: u64 = 12;
    let set = |now: u64| {
        clock.set(now);
        wires.to_board.now.set(now);
        wires.from_board.now.set(now);
    };
    for run in 0..2 {
        bench.run = run;
        let start = (run as u64 + 1) * 60_000_000;
        set(start);
        // the master of the run before sends one more
        serve(&mut bench.server, bench.board);
        bench.reply();
        for n in 0..SYNCS {
            let now = start + n * PERIOD;
            set(now);
            let prev = if n == 0 { 0 } else { EPOCH + now - PERIOD };
            let sync = ChorusMessage::TimeSync(TimeSync {
                seq: TimeSyncSeq::new(U4::new(n as u8).expect("below 16")),
                quality: TimeQuality::LINE,
                prev: UnixMicros::from_raw(U52::new(prev).expect("52 bits")),
            });
            let label = match n {
                0 => "time sync, the first",
                11 => "time sync, steers the clock",
                _ => "(time sync)",
            };
            bench.message(label, ALL, sync, (Reply::None, state));
        }
        // 3 s of silence and 20 ms for each node id below its own
        set(start + SYNCS * PERIOD + 4_000_000);
        bench.step("time sync, sent as the master", (Reply::TimeSync, state));
    }
}

#[exception]
unsafe fn HardFault(_frame: &ExceptionFrame) -> ! {
    debug::exit(debug::EXIT_FAILURE);
    loop {
        cortex_m::asm::wfi();
    }
}

#[entry]
fn main() -> ! {
    // --8<-- [start:node]
    static NODE: ConstStaticCell<BoardNode> = ConstStaticCell::new(
        Node::new(JointBoard::CHORUS)
            .in_group(JointBoard::CHORUS_LEG.at(LEG), 1)
            .in_role(JOINT, 4),
    );
    // --8<-- [end:node]
    static NOW: ConstStaticCell<Cell<u64>> = ConstStaticCell::new(Cell::new(0));
    static SCRIPT_FRAME: ConstStaticCell<[u8; 8]> = ConstStaticCell::new([0; 8]);
    static SCRIPT_ASSEMBLY: ConstStaticCell<Assembly> =
        ConstStaticCell::new([0; size_of::<Assembly>()]);

    let mut stdout = hio::hstdout().expect("semihosting stdout");
    #[cfg(feature = "chorus-discovery")]
    writeln!(
        stdout,
        "static {} NodeDiscovery",
        size_of::<ww_chorus::discovery::NodeDiscovery<'_>>()
    )
    .expect("semihosting write");
    for (what, size) in [
        ("Node", size_of::<Node>()),
        ("Node, four requests at a time", size_of::<BoardNode>()),
        (
            "the session of a host",
            size_of::<LinkTable<'_, CanNodeId, 1>>() - size_of::<LinkTable<'_, CanNodeId, 0>>(),
        ),
    ] {
        writeln!(stdout, "static {size} {what}").expect("semihosting write");
    }
    let clock: &'static Cell<u64> = NOW.take();
    let wires = wires();
    let script = CanNodeId::new(1).expect("a node id");
    let server: BoardServer = board_server(wires, own_id(), ManualClock(clock));
    let server = server.with_sessions::<0>().with_chorus(NODE.take(), || {
        SharedTime::Locked(UnixMicros::from_raw(EPOCH + clock.get()))
    });
    #[cfg(feature = "chorus-discovery")]
    let server = server.with_discovery(chorus_server::discovery());
    #[cfg(feature = "chorus-bus-time")]
    let server = {
        let (time, steered) = chorus_server::bus_time();
        server.with_time(time, steered)
    };
    #[cfg(feature = "chorus-bus-time")]
    writeln!(
        stdout,
        "static {} NodeTime",
        size_of::<ww_chorus::time::NodeTime>()
    )
    .expect("semihosting write");
    let mut bench = Bench {
        server,
        board: board(),
        tx: FramedTx::new(
            ScriptSink {
                wire: &wires.to_board,
                transmitter: CanTransmitter::new(script),
                to: ALL,
            },
            SCRIPT_FRAME.take(),
        ),
        rx: receiver(&wires.from_board, script, SCRIPT_ASSEMBLY.take()),
        stdout,
        steps: 0,
        run: 0,
    };
    bench.board.angle = Angle::new(-1234);
    serve(&mut bench.server, bench.board);
    #[cfg(feature = "chorus-discovery")]
    assert_eq!(bench.reply(), Reply::Heartbeat, "the first one at once");
    mark_start();
    mark_end();

    let own = own_id().get();
    let mut state = State {
        max: i16::MAX,
        ..State::default()
    };
    let mut synced = 0;
    for run in 0..2 {
        bench.run = run;
        state.freezes += 1;
        bench.message(
            "call to all, no reply",
            ALL,
            freeze(0),
            (Reply::None, state),
        );
        state.freezes += 1;
        bench.message(
            "call to the board, reply",
            own,
            freeze(7),
            (Reply::Value(None), state),
        );
        let angle = Reply::Value(Some(-1234));
        bench.message(
            "read to all, reply",
            ALL,
            read(7, item(JOINT, 1)),
            (angle, state),
        );
        bench.message(
            "read to all of a role it lacks",
            ALL,
            read(7, item(IMU, 0)),
            (Reply::None, state),
        );
        let lacks = (Reply::NoSuchTrait, state);
        bench.message(
            "read to the board of a role it lacks",
            own,
            read(7, item(IMU, 0)),
            lacks,
        );

        synced += 1;
        bench.message(
            "sync, nothing staged",
            ALL,
            step(synced),
            (Reply::None, state),
        );
        let torque = 100 + run as i16;
        let mut values = [0; 6];
        for (value, bytes) in [1, torque, 3].iter().zip(values.as_chunks_mut::<2>().0) {
            JointTorque::new(*value)
                .to_ww_bytes(bytes)
                .expect("2 bytes");
        }
        let write_each = ChorusMessage::WriteEach {
            seq: UNib32(0),
            target: ChorusTarget::GroupItem(ResourceIndex::new(UNib32(0))),
            values: TailBytes(&values),
        };
        bench.message(
            "write to each of its leg, staged",
            FIRST_GROUP + LEG,
            write_each,
            (Reply::None, state),
        );
        synced += 1;
        state.torque = torque;
        bench.message(
            "sync of one property",
            ALL,
            step(synced),
            (Reply::None, state),
        );

        clock.set(0);
        let inner = freeze(0);
        let at = ChorusMessage::At {
            seq: UNib32(0),
            t: UnixMicros::from_raw(EPOCH + AHEAD),
            inner: RefBox::new(&inner),
        };
        bench.message("call at a time, arrives", ALL, at, (Reply::None, state));
        clock.set(AHEAD);
        state.freezes += 1;
        bench.step("call at a time, runs", (Reply::None, state));
        bench.step("wait, nothing to do", (Reply::None, state));

        #[cfg(feature = "chorus-discovery")]
        {
            use ww_chorus::discovery::BUS_NODE_GID;
            use ww_chorus::ww_chorus_api::args::bus_node;
            let second = (run as u64 + 1) * 1_000_000;
            clock.set(second);
            bench.step("heartbeat", (Reply::Heartbeat, state));
            let roll_call = read(ROLL_CALL.0, item(BUS_NODE_GID, bus_node::INFO));
            let waits = (Reply::None, state);
            bench.message("roll call, the node waits", ALL, roll_call, waits);
            clock.set(second + ROLL_CALL.1);
            bench.step("roll call, the node answers", (Reply::Info, state));
        }
    }
    #[cfg(feature = "chorus-bus-time")]
    bus_time(&mut bench, wires, clock, state);
    writeln!(bench.stdout, "chorus: ok").expect("semihosting write");
    debug::exit(debug::EXIT_SUCCESS);
    loop {
        cortex_m::asm::wfi();
    }
}
