//! The node on the bus of the bench: the whole way a firmware goes, with the server, discovery, the time of the bus, its
//! schedule and the load.

use core::sync::atomic::AtomicU32;

use can_slots_bench_api as _;
use chorus_bus_api::{Angle, JointTorque};
use chorus_node_api::joint_board as board_api;
use embassy_futures::yield_now;
use static_cell::ConstStaticCell;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::ww_version::{Version, WireVersion};
use wire_weaver::{CallContext, EventQueue, NoopRawMutex, WireWeaverAsyncApiBackend};
use ww_chorus::Node;
use ww_chorus::discovery::{IdPolicy, KeptId, NodeConfig, NodeDiscovery};
use ww_chorus::schedule::{BitRate, ScheduleTable};
use ww_chorus::time::{NodeTime, PERIOD};
use ww_chorus::ww_chorus_api::{BusBitRates, GroupId, Membership, NodeId, Rank, UniqueId};
use ww_device::can::schedule::{EachSlot, FrameFormat, Schedule, Slot, SlotClock};
use ww_device::can::{CanRx, CanSink, CanSource, CanTx};
use ww_device::transport::RxFramer;
use ww_device::{Clock, EmbassyClock, FramedRx, FramedTx, LinkConfig, Server};
use ww_link::CanFdFraming;
use ww_link::can::{CanNodeId, CanSender};
use ww_si::{Micros, Millis};
use ww_tap::NoTap;

#[cfg(feature = "redundant")]
use crate::board::BUSES;
use crate::board::{self, DATA_RATE, NOMINAL_RATE};
use crate::driver::Parts;
use crate::load::{self, Checked, Load};
use crate::stats::add;
use crate::who::{self, Place};

/// The longest message.
const MESSAGE: usize = 256;
/// The longest frame.
const FRAME: usize = 64;
/// Nodes whose split messages are put together.
const SOURCES: usize = 64;
const LEVELS: usize = 3;
/// Messages taken in before the next one of the load goes out.
const RECEIVED_MAX: usize = 16;
/// How long the server waits for a message while the load is off.
const IDLE: core::time::Duration = core::time::Duration::from_millis(1);
/// How long before its slot a value is measured. The task waits for the interrupts of the CAN bus at most.
const LEAD: Micros<u32> = Micros::new(1_000);
/// From the time that the task of the values is to wake up until it has set them, µs. With the time of the bus only.
pub static TO_VALUES: load::Turn = load::Turn::new(0, 100);
/// Values that were set after the frame of this board's first slot was prepared, so that the slot stayed empty.
pub static VALUES_LATE: AtomicU32 = AtomicU32::new(0);
/// Room for the slots of this board. It has two.
pub const OWN_SLOTS: usize = 4;
/// The group both boards are in.
pub const GROUP: GroupId = GroupId(JointBoard::CHORUS_BOARDS.first.0);

/// The slots of the bus.
pub const TABLE: &ScheduleTable<'static> = JointBoard::CHORUS_SCHEDULE;
/// The period of the schedule, µs.
pub const EVERY: u32 = TABLE.every.get();

pub static CLOCK: SlotClock = SlotClock::new();
static ANGLE: Slot<Angle> = Slot::new(JointBoard::SLOT_JOINT_ANGLE);
static TORQUE: Slot<JointTorque> = Slot::new(JointBoard::SLOT_JOINT_TORQUE);
pub static SCHEDULE: Schedule<OWN_SLOTS, EachSlot<{ crate::board::BUSES }>> =
    Schedule::new_counting(TABLE, &CLOCK, &[&ANGLE, &TORQUE]);

#[cfg(feature = "redundant")]
pub type Syncs = ww_device::chorus::BusSyncs<
    ww_device::can::mutex::CriticalSectionRawMutex,
    BUSES,
    CanFdFraming,
>;
#[cfg(feature = "redundant")]
pub static SYNCS: Syncs = Syncs::new();

static DISCOVERY: ConstStaticCell<NodeDiscovery<'static>> =
    ConstStaticCell::new(NodeDiscovery::new(
        NodeConfig {
            unique_id: UniqueId([board::NODE; 16]),
            api_hash: &[0, 0, 0, board::NODE],
            bus_wire: WireVersion::new(1, 0),
            firmware: Version::new(0, 1, 0),
            groups: &[Membership {
                group: GroupId(JointBoard::CHORUS_BOARDS.first.0),
                rank: Rank::new(board::RANK),
            }],
            serial: None,
            max_node_id: NodeId(UNib32(63)),
            id_policy: IdPolicy::ByOrigin,
            heartbeat_period: Millis::new(1000),
            can_run_at: |_| false, // the bench has the rates it was built with
        },
        Some(KeptId::allocated(NodeId(UNib32(board::NODE as u32)))),
        None,
        board::NODE as u32,
    ));

/// What the server works in.
struct Buffers {
    frame: [u8; FRAME],
    assembly: [u8; LEVELS * MESSAGE + FRAME],
    scratch: [u8; MESSAGE],
    events: [u8; MESSAGE],
}

static BUFFERS: ConstStaticCell<Buffers> = ConstStaticCell::new(Buffers {
    frame: [0; FRAME],
    assembly: [0; LEVELS * MESSAGE + FRAME],
    scratch: [0; MESSAGE],
    events: [0; MESSAGE],
});

/// Tells the schedule the bit rates and the format of the frames.
pub fn set_bus() {
    let rates = BusBitRates {
        nominal: BitRate::new(NOMINAL_RATE),
        data: Some(BitRate::new(DATA_RATE)),
    };
    SCHEDULE.set_bus(rates, FrameFormat::FdSwitched);
}

/// Gives each slot a new value, shortly before it: angles count up from 0 and torques down from -1, so that a receiver
/// tells them apart. In an executor of its own, or the server and its load would keep it waiting past the slot.
#[embassy_executor::task]
pub async fn measure() {
    for n in (0..=i16::MAX).cycle() {
        ANGLE.before(LEAD).await;
        let now = EmbassyClock.now();
        ANGLE.set(Angle::new(n), now);
        TORQUE.set(JointTorque::new(-1 - n), now);
        note_values();
    }
}

/// The values are set: notes how long after the wake-up that is. A delay of over half a period shows as a negative one.
fn note_values() {
    let Some(reading) = CLOCK.read(EmbassyClock.now()) else {
        return;
    };
    let Some(first) = SCHEDULE.slot_stats(0) else {
        return;
    };
    let every = i64::from(EVERY);
    // below the period
    let offset = (reading.shared.raw() % u64::from(EVERY)) as i64;
    let prepared = i64::from(first.slot.start.get()) - i64::from(crate::board::SLOT_LEAD.get());
    let woken = prepared - i64::from(LEAD.get());
    let late = (offset - woken + every / 2).rem_euclid(every) - every / 2;
    // half a period at most
    TO_VALUES.note(late as i32);
    if late > i64::from(LEAD.get()) {
        add(&VALUES_LATE, 1);
    }
}

/// Serves the node and sends the load. `run` is a number for this run of the firmware.
pub async fn serve(parts: Parts<impl CanTx, impl CanRx>, own: CanNodeId, run: u32) -> ! {
    let Parts { tx, rx, buses, .. } = parts;
    let buffers = BUFFERS.take();
    let mut node = Node::<8, 4, 64, 2>::new(JointBoard::CHORUS);
    node.join(GROUP, board::RANK)
        .expect("the group has a member for each board");
    let source = CanSource::<_, SOURCES, LEVELS, CanFdFraming>::new(rx, own).with_groups();
    let rx = FramedRx::<'_, _, NoTap, RxFramer<'_, CanFdFraming, CanSender, LEVELS>>::with_slots(
        source,
        &mut buffers.assembly,
        MESSAGE,
    );
    let config = LinkConfig::new(
        board_api::JOINT_BOARD_FULL_GID,
        board_api::JOINT_BOARD_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let server = Server::new(
        config,
        FramedTx::new(CanSink::<_, CanFdFraming>::new(tx, own), &mut buffers.frame),
        Checked::new(rx),
        EmbassyClock,
        &mut buffers.scratch,
        &mut buffers.events,
    )
    .with_sessions::<0>()
    .with_chorus(&mut node, || CLOCK.shared_time(EmbassyClock.now()));
    #[cfg(not(feature = "redundant"))]
    let mut time = NodeTime::new(PERIOD);
    #[cfg(not(feature = "redundant"))]
    let server = server.with_time(&mut time, &CLOCK);
    #[cfg(feature = "redundant")]
    let mut time = NodeTime::<BUSES>::on_buses(PERIOD);
    #[cfg(feature = "redundant")]
    let server = server.with_time_on(&mut time, &CLOCK, &SYNCS);
    let mut server = server
        .with_schedule(&SCHEDULE)
        .with_discovery(DISCOVERY.take());

    let mut board = JointBoard::new();
    let mut load = Load::new(run, buses);
    loop {
        let is_loaded = load::IS_ON.load(core::sync::atomic::Ordering::Relaxed)
            && !SCHEDULE.is_joining(EmbassyClock.now());
        let mut is_full = true;
        for _ in 0..RECEIVED_MAX {
            let mut until = EmbassyClock.now();
            if !is_loaded {
                until = until + IDLE;
            }
            let ready = who::at(Place::Waits, server.wait_until(Some(until))).await;
            let is_due = ready.is_due();
            // without sessions nothing changes for a host
            let handled = load::timed(&load::HANDLED, server.handle(ready, &mut board));
            _ = who::at(Place::Handles, handled).await;
            // the node keeps its id and its bit rates
            while server.bus_mut().take_event().is_some() {}
            if is_due {
                is_full = false;
                break;
            }
        }
        if is_full {
            who::ROUNDS_FULL.add();
        }
        if is_loaded {
            who::ROUNDS_LOADED.add();
            who::at(Place::Sends, load.send_next(server.tx_mut())).await;
        } else {
            who::ROUNDS_IDLE.add();
        }
        who::at(Place::Yields, load::timed(&load::YIELDED, yield_now())).await;
    }
}

/// The API of the board. Its values come from the schedule, its methods do nothing.
pub struct JointBoard {
    staged: api_impl::StagedState,
    torque: JointTorque,
    max: JointTorque,
}

/// The generated server.
pub mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: joint_board :: JointBoard for super::JointBoard,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        introspect = "no_docs",
        chorus = can_slots_bench_api::Bench,
    );
}

impl JointBoard {
    const fn new() -> Self {
        JointBoard {
            staged: api_impl::StagedState::new(),
            torque: JointTorque::new(0),
            max: JointTorque::new(i16::MAX),
        }
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    async fn identify(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    async fn get_brake(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<bool, CommonError<'_>> {
        Value(false)
    }

    async fn joint_freeze(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    async fn get_joint_angle(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Angle, CommonError<'_>> {
        Value(Angle::new(0))
    }

    async fn get_joint_torque(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<JointTorque, CommonError<'_>> {
        Value(self.torque)
    }

    async fn set_joint_torque(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: JointTorque,
    ) -> SetResult<CommonError<'_>> {
        self.torque = value;
        Set
    }

    async fn get_joint_limits_max(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<JointTorque, CommonError<'_>> {
        Value(self.max)
    }

    async fn set_joint_limits_max(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: JointTorque,
    ) -> SetResult<CommonError<'_>> {
        self.max = value;
        Set
    }
}

impl WireWeaverAsyncApiBackend for JointBoard {
    type Medium = ();
    type Lock = NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, NoopRawMutex>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        board_api::JOINT_BOARD_FULL_GID
    }
}
