//! Boards on a simulated CAN bus: `ww_device::Server` with a node, for hosts that speak Chorus and hosts that have a
//! link session.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chorus::{joint_board::JointBoard, torso::Torso};
use chorus_bus_api::{Angle, JointTorque};
use tokio::task::LocalSet;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::{NodeId, Peer, WireWeaverAsyncApiBackend};
use wire_weaver_client::can::discovery::{
    BusDiscovery, DiscoveryConfig, SharedClock, SwitchOutcome,
};
use wire_weaver_client::can::{CanBus, CanBusConfig, CanFrame, CanInterface, TxStamp};
use wire_weaver_client::{ClientConfig, Commander, WwClient};
use ww_can_sim::{
    BitRate, Bus, BusConfig, Driver, Filter, Frame, Id, Node as SimNode, NodeConfig, SendError,
};
use ww_chorus::discovery::{
    Event, IdPolicy, KeptId, NodeConfig as DiscoveryNodeConfig, NodeDiscovery,
};
use ww_chorus::ww_chorus_api::{BusBitRates, Membership, UniqueId};
use ww_chorus::{ChorusErrorOwned, ChorusMessage, ChorusMessageOwned, Node, Table};
use ww_client_server::held::SharedTime;
use ww_device::can::{CanFilter, CanSink, CanSource, CanTx};
use ww_device::transport::RxFramer;
use ww_device::{
    Clock, FrameMeta, FramedRx, FramedTx, Instant, LinkConfig, MessageRx, MessageTx, PacketSink,
    Server,
};
use ww_framer::can::CanHeadBits;
use ww_link::can::{ALL, AnonymousId, CanNodeId, CanSender, CanTransmitter, FIRST_GROUP};
use ww_link::{CanFraming, Kind};
use ww_si::Millis;
use ww_si::origins::UnixMicros;
use ww_version::{Version, WireVersion};

use chorus_node_api::joint_board as board_api;

use crate::message::{
    IMU, JOINT, at, freeze, group_item, item, read, step, torques, write, write_each,
};

/// The shared time when the bus was made, µs.
pub(crate) const EPOCH: u64 = 1_800_000_000_000_000;
pub(crate) const MESSAGE: usize = 256;
/// The first node id of a host that speaks Chorus. The other host is `wire_weaver_client`'s default.
pub(crate) const HOST: u8 = 0x30;

pub(crate) fn node_id(id: u8) -> CanNodeId {
    CanNodeId::new(id).expect("a node id")
}

/// A board's clock, the bus's to the microsecond.
#[derive(Clone)]
struct BusClock(Bus);

impl Clock for BusClock {
    fn now(&self) -> Instant {
        Instant::from_micros(micros(self.0.now()))
    }

    async fn wait_until(&self, at: Instant) {
        let left = Duration::from_micros(at.as_micros()).saturating_sub(self.0.now());
        self.0.sleep(left).await;
    }
}

pub(crate) fn micros(at: Duration) -> u64 {
    u64::try_from(at.as_micros()).expect("a short test")
}

/// What a joint board did, for the test to look at.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Seen {
    torque: i16,
    /// When the board took that torque, µs since the bus was made.
    torque_at: u64,
    freezes: u32,
    asked_by: Option<Peer>,
}

/// A board of the tests: what [serve] does with it besides its requests.
pub(crate) trait Board: WireWeaverAsyncApiBackend<Medium = ()> {
    const TABLE: &'static Table;

    /// Tells the test what the board did until `now`.
    fn show(&self, seen: &mut Seen, now: u64);

    /// Whether a call waits for [answer_later](Self::answer_later).
    fn owes_an_answer(&self) -> bool;

    async fn answer_later(&mut self, out: &mut impl EventOut);
}

impl Board for JointBoard {
    const TABLE: &'static Table = Self::CHORUS;

    fn show(&self, seen: &mut Seen, now: u64) {
        let torque = self.torque.get();
        if torque != seen.torque {
            (seen.torque, seen.torque_at) = (torque, now);
        }
        (seen.freezes, seen.asked_by) = (self.freezes, self.asked_by);
    }

    fn owes_an_answer(&self) -> bool {
        self.stopping.is_some()
    }

    async fn answer_later(&mut self, out: &mut impl EventOut) {
        self.stopped(out).await;
    }
}

impl Board for Torso {
    const TABLE: &'static Table = Self::CHORUS;

    fn show(&self, _seen: &mut Seen, _now: u64) {}

    fn owes_an_answer(&self) -> bool {
        false
    }

    async fn answer_later(&mut self, _out: &mut impl EventOut) {}
}

/// A simulated controller with the filters a Chorus node sets up in a real one.
fn controller(bus: &Bus, id: CanNodeId) -> SimNode {
    let filters = [CanFilter::to_node(id), CanFilter::MULTICAST];
    let filters = filters
        .iter()
        .map(|f| Filter::new(Id::extended(f.id).expect("29 bits"), f.mask));
    bus.attach(NodeConfig {
        filters: filters.collect(),
        ..NodeConfig::default()
    })
}

/// How long a slow joint takes to stop.
const STOPPING: Duration = Duration::from_millis(5);

/// Serves `board` as node `id` for `N` hosts with a session, after `join` put it in its groups.
pub(crate) async fn serve<const N: usize, B: Board>(
    bus: Bus,
    id: u8,
    join: impl FnOnce(&mut Node<8, 4, 64, 2>),
    mut board: B,
    seen: Rc<RefCell<Seen>>,
) {
    let id = node_id(id);
    let sim = controller(&bus, id);
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let config = LinkConfig::new(
        board_api::JOINT_BOARD_FULL_GID,
        board_api::JOINT_BOARD_WIRE_VERSION,
        chorus::joint_board::api_impl::api_hash(),
        chorus::joint_board::api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut node = Node::new(B::TABLE);
    join(&mut node);
    let shared = {
        let bus = bus.clone();
        move || SharedTime::Locked(UnixMicros::from_raw(EPOCH + micros(bus.now())))
    };
    // --8<-- [start:server]
    let source = CanSource::<_, 64, 3>::new(Driver::new(sim.clone()), id).with_groups();
    let mut server = Server::new(
        config,
        FramedTx::new(
            CanSink::<_, CanFraming>::new(Driver::new(sim.clone()), id),
            &mut frame,
        ),
        Rx::with_slots(source, &mut assembly, MESSAGE),
        BusClock(bus.clone()),
        &mut scratch,
        &mut event_scratch,
    )
    .with_sessions::<N>()
    .with_chorus(&mut node, shared);
    // --8<-- [end:server]
    let mut stopped = None;
    loop {
        let ready = server.wait_until(stopped).await;
        if ready.is_due() {
            stopped = None;
            board.answer_later(&mut server.sink()).await;
        }
        server.handle(ready, &mut board).await;
        if board.owes_an_answer() && stopped.is_none() {
            stopped = Some(Instant::from_micros(micros(bus.now() + STOPPING)));
        }
        board.show(&mut seen.borrow_mut(), micros(bus.now()));
    }
}

pub(crate) type Rx<'a> =
    FramedRx<'a, CanSource<Driver, 64, 3>, ww_tap::NoTap, RxFramer<'a, CanFraming, CanSender, 3>>;

/// The robot of the tests on its bus: joint `i` of 12 is node `i + 1`, in leg `i / 3`; every second one serves Chorus
/// only.
struct Robot {
    bus: Bus,
    joints: Vec<Rc<RefCell<Seen>>>,
}

const TORSO: u8 = 13;
const SLOW_JOINT: u8 = 14;

impl Robot {
    fn new() -> Self {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        let joints = (0..12).map(|i| Self::joint(&bus, i)).collect();
        Robot { bus, joints }
    }

    fn joint(bus: &Bus, i: u8) -> Rc<RefCell<Seen>> {
        let seen = Rc::<RefCell<Seen>>::default();
        let mut board = JointBoard::new();
        board.angle = Angle::new(i.into());
        let join = move |node: &mut Node<8, 4, 64, 2>| {
            node.join(JointBoard::CHORUS_LEG.at(i / 3), i % 3).unwrap();
            node.join_role(JOINT, i).unwrap();
        };
        let (bus, shown) = (bus.clone(), seen.clone());
        if i.is_multiple_of(2) {
            tokio::task::spawn_local(serve::<0, _>(bus, i + 1, join, board, shown));
        } else {
            tokio::task::spawn_local(serve::<2, _>(bus, i + 1, join, board, shown));
        }
        seen
    }

    fn torso(&self) {
        let (bus, seen) = (self.bus.clone(), Rc::default());
        tokio::task::spawn_local(serve::<1, _>(bus, TORSO, |_| {}, Torso::default(), seen));
    }

    fn slow_joint(&self) {
        let mut board = JointBoard::new();
        board.slow = true;
        let (bus, seen) = (self.bus.clone(), Rc::default());
        tokio::task::spawn_local(serve::<0, _>(bus, SLOW_JOINT, |_| {}, board, seen));
    }

    fn torques(&self) -> Vec<i16> {
        self.joints.iter().map(|j| j.borrow().torque).collect()
    }

    fn freezes(&self) -> Vec<u32> {
        self.joints.iter().map(|j| j.borrow().freezes).collect()
    }
}

/// A host's sink: frames to one node, a group or all.
struct HostSink {
    driver: Driver,
    transmitter: CanTransmitter,
    to: u8,
}

impl PacketSink for HostSink {
    type Error = SendError;
    type Framing = CanFraming;
    type Key = u8;
    const USES_PRIORITY: bool = true;

    fn switch_to(&mut self, to: u8) {
        self.to = to;
    }

    async fn write_packet(&mut self, _packet: &[u8]) -> Result<(), SendError> {
        unreachable!("the framer writes frames")
    }

    async fn write_frame(
        &mut self,
        frame: &[u8],
        meta: FrameMeta<CanHeadBits>,
    ) -> Result<(), SendError> {
        let id = self
            .transmitter
            .next_id(self.to, meta.out_of_band, meta.priority);
        self.driver.send(id.to_raw(), frame, None).await
    }
}

/// A host that speaks Chorus, without a session.
pub(crate) struct Host {
    bus: Bus,
    tx: FramedTx<'static, HostSink>,
    rx: Rx<'static>,
}

/// Longer than any answer takes.
const ANSWERS: Duration = Duration::from_millis(20);

impl Host {
    pub(crate) fn new(bus: &Bus, id: u8) -> Self {
        let id = node_id(id);
        let sim = bus.attach(NodeConfig {
            rx_fifo_len: 32,
            ..NodeConfig::default()
        });
        let sink = HostSink {
            driver: Driver::new(sim.clone()),
            transmitter: CanTransmitter::new(id),
            to: ALL,
        };
        let source = CanSource::new(Driver::new(sim.clone()), id);
        Host {
            bus: bus.clone(),
            tx: FramedTx::new(sink, vec![0; 8].leak()),
            rx: Rx::with_slots(source, vec![0; 3 * MESSAGE + 8].leak(), MESSAGE),
        }
    }

    pub(crate) async fn send(&mut self, to: u8, message: ChorusMessage<'_>) {
        let mut buf = [0; MESSAGE];
        let bytes = message.to_ww_bytes(&mut buf).unwrap();
        self.tx.switch_to(to, Default::default());
        self.tx
            .write_message(Kind::Data1 as u8, Priority::URGENT, bytes)
            .await
            .unwrap();
        self.tx.flush().await.unwrap();
    }

    /// The messages that come in the next [ANSWERS], each with its sender.
    async fn answers(&mut self) -> Vec<(u8, ChorusMessageOwned)> {
        let mut answers = vec![];
        let bus = self.bus.clone();
        let end = bus.sleep(ANSWERS);
        tokio::pin!(end);
        loop {
            tokio::select! {
                biased;
                received = self.rx.wait_message() => received.unwrap(),
                () = &mut end => return answers,
            }
            let (from, kind, message) = self.rx.message().unwrap();
            assert_eq!(kind, Kind::Data1 as u8);
            let message = ChorusMessageOwned::from_ww_bytes_owned(message).unwrap();
            answers.push((from.get(), message));
            self.rx.consume();
        }
    }

    async fn ask(&mut self, to: u8, message: ChorusMessage<'_>) -> Vec<(u8, ChorusMessageOwned)> {
        self.send(to, message).await;
        self.answers().await
    }

    /// [Self::ask] without what isn't a reply: the heartbeats and discovery's calls since the last one.
    async fn ask_replies(
        &mut self,
        to: u8,
        message: ChorusMessage<'_>,
    ) -> Vec<(u8, ChorusMessageOwned)> {
        let mut answers = self.ask(to, message).await;
        let is_reply = |message: &ChorusMessageOwned| {
            use ChorusMessageOwned::{Refused, Value};
            matches!(message, Value { .. } | Refused { .. })
        };
        answers.retain(|(_, message)| is_reply(message));
        answers
    }
}

fn assert_silent(answers: &[(u8, ChorusMessageOwned)]) {
    assert!(answers.is_empty(), "nobody asked: {answers:?}");
}

/// The values in `answers` to `seq`, by node.
fn values(answers: Vec<(u8, ChorusMessageOwned)>, seq: u32) -> Vec<(u8, Vec<u8>)> {
    let values = answers.into_iter().map(|(from, message)| match message {
        ChorusMessageOwned::Value { seq: s, data } if s.0 == seq => (from, data.0),
        other => panic!("not a value of {seq}: {other:?}"),
    });
    let mut values: Vec<_> = values.collect();
    values.sort();
    values
}

fn angle_bytes(angle: u8) -> Vec<u8> {
    let mut buf = [0; 8];
    Angle::new(angle.into())
        .to_ww_bytes(&mut buf)
        .unwrap()
        .to_vec()
}

#[tokio::test(start_paused = true)]
async fn one_frame_reaches_every_board() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            robot.torso();
            let mut host = Host::new(&robot.bus, HOST);
            assert_silent(&host.ask(ALL, freeze(0)).await);
            assert_eq!(robot.freezes(), [1; 12]);
            let peer = Peer::Node(NodeId(HOST.into()));
            assert_eq!(robot.joints[7].borrow().asked_by, Some(peer));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_roll_call_is_answered_by_every_board() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            robot.torso();
            let mut host = Host::new(&robot.bus, HOST);
            let answers = host.ask(ALL, read(5, item(JOINT, 1))).await;
            let expected: Vec<_> = (0..12).map(|i| (i + 1, angle_bytes(i))).collect();
            assert_eq!(values(answers, 5), expected);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_leg_moves_at_the_sync() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            let mut host = Host::new(&robot.bus, HOST);
            // a value for each joint, more than one frame holds
            let values = torques(&[10, -20, 30]);
            let message = write_each(0, group_item(0), &values);
            assert_silent(&host.ask(FIRST_GROUP + 2, message).await);
            assert_eq!(robot.torques(), [0; 12], "staged");
            assert_silent(&host.ask(ALL, step(0, 1)).await);
            assert_eq!(
                robot.torques(),
                [0, 0, 0, 0, 0, 0, 10, -20, 30, 0, 0, 0],
                "only leg 2"
            );
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn twelve_joints_take_their_values_at_one_time() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            let mut host = Host::new(&robot.bus, HOST);
            let all: Vec<i16> = (1..=12).collect();
            let values = torques(&all);
            host.ask(ALL, write_each(0, item(JOINT, 0), &values)).await;
            let when = micros(robot.bus.now()) + 7_300;
            let sync = step(0, 1);
            host.send(ALL, at(0, EPOCH + when, &sync)).await;
            robot.bus.sleep(Duration::from_millis(5)).await;
            assert_eq!(robot.torques(), [0; 12], "not yet");
            robot.bus.sleep(Duration::from_millis(5)).await;
            assert_eq!(robot.torques(), all);
            for joint in &robot.joints {
                assert_eq!(joint.borrow().torque_at, when);
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_without_the_role_says_so_only_when_asked_alone() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            robot.torso();
            let mut host = Host::new(&robot.bus, HOST);
            let answers = host.ask(TORSO, read(3, item(JOINT, 1))).await;
            match &answers[..] {
                [
                    (
                        TORSO,
                        ChorusMessageOwned::Refused {
                            seq,
                            error: ChorusErrorOwned::TraitNotHere,
                        },
                    ),
                ] => assert_eq!(seq.0, 3),
                other => panic!("not one refusal: {other:?}"),
            }
            let answers = host.ask(ALL, read(4, item(IMU, 0))).await;
            assert_eq!(values(answers, 4), [(TORSO, angle_bytes(0))]);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn hosts_with_equal_seqs_get_their_own_answers() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            let mut one = Host::new(&robot.bus, HOST);
            let mut two = Host::new(&robot.bus, HOST + 1);
            let (a, b) = tokio::join!(
                one.ask(4, read(9, item(JOINT, 1))),
                two.ask(5, read(9, item(JOINT, 1))),
            );
            assert_eq!(values(a, 9), [(4, angle_bytes(3))]);
            assert_eq!(values(b, 9), [(5, angle_bytes(4))]);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_deferred_method_answers_over_the_bus() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            robot.slow_joint();
            let mut host = Host::new(&robot.bus, HOST);
            host.send(SLOW_JOINT, freeze(1)).await;
            // the board serves others while the joint stops
            host.send(SLOW_JOINT, read(2, item(JOINT, 1))).await;
            let answers = host.answers().await;
            let seqs = answers.iter().map(|(from, message)| match message {
                ChorusMessageOwned::Value { seq, .. } => (*from, seq.0),
                other => panic!("not a value: {other:?}"),
            });
            assert_eq!(seqs.collect::<Vec<_>>(), [(SLOW_JOINT, 2), (SLOW_JOINT, 1)]);
        })
        .await;
}

/// The simulated bus as a host with a session has it.
pub(crate) struct HostInterface(pub(crate) SimNode, pub(crate) Switches);

/// The bit rates a [HostInterface] was switched to: the simulated bus keeps its own.
pub(crate) type Switches = Arc<Mutex<Vec<BusBitRates>>>;

impl CanInterface for HostInterface {
    async fn send(&self, frame: &CanFrame) -> std::io::Result<()> {
        let id = Id::extended(frame.id).expect("29 bits");
        let frame = Frame::classic(id, frame.data()).map_err(std::io::Error::other)?;
        self.0.send(frame).await.map_err(std::io::Error::other)
    }

    fn stamps_tx(&self) -> bool {
        true
    }

    async fn send_marked(&self, frame: &CanFrame, mark: u8) -> std::io::Result<()> {
        let id = Id::extended(frame.id).expect("29 bits");
        let frame = Frame::classic(id, frame.data()).map_err(std::io::Error::other)?;
        let sent = self.0.send_marked(frame, mark).await;
        sent.map_err(std::io::Error::other)
    }

    fn take_tx_stamp(&self) -> Option<TxStamp> {
        self.0.take_started().map(|started| TxStamp {
            mark: started.mark,
            started: UnixMicros::from_raw(EPOCH + micros(started.at)),
        })
    }

    async fn receive(&self) -> std::io::Result<CanFrame> {
        let frame = self.0.recv().await.frame;
        let id = frame.id();
        Ok(CanFrame::new(id.raw(), id.is_extended(), frame.data()).expect("a classic frame"))
    }

    fn take_rx_overflows(&self) -> u32 {
        0
    }

    fn is_fd(&self) -> bool {
        false
    }

    fn bit_rates(&self) -> Option<BusBitRates> {
        Some(BusBitRates {
            nominal: ww_si::Fixed::new(500_000),
            data: None,
        })
    }

    async fn set_bit_rates(&self, rates: BusBitRates) -> std::io::Result<()> {
        self.1.lock().expect("not poisoned").push(rates);
        Ok(())
    }
}

/// A client of one joint board.
pub(crate) struct Client {
    pub(crate) cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> ClientConfig {
        ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Client { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        chorus_node_api :: joint_board :: JointBoard for super::Client,
        client = "std_client",
    );
}

#[tokio::test(start_paused = true)]
async fn a_session_and_the_bus_reach_the_same_board() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new();
            let mut host = Host::new(&robot.bus, HOST);
            let node = robot.bus.attach(NodeConfig {
                rx_fifo_len: 32,
                ..NodeConfig::default()
            });
            let config = CanBusConfig::new();
            let _can =
                CanBus::attach("chorus", HostInterface(node, Switches::default()), config).unwrap();
            let client = Client::config(|c| {
                c.can("chorus", node_id(2))
                    .resolver(tests_common::resolver())
            })
            .connect()
            .await
            .expect("connect");
            let torque = torques(&[5]);
            let (angle, answers) = tokio::join!(
                async { client.joint().read_angle().read().await.unwrap() },
                host.ask(2, write(6, item(JOINT, 0), &torque)),
            );
            assert_eq!(angle, Angle::new(1));
            assert_eq!(values(answers, 6), [(2, vec![])]);
            let torque = client.joint().read_torque().read().await.unwrap();
            assert_eq!(torque, JointTorque::new(0), "staged");
            host.ask(ALL, step(0, 1)).await;
            let torque = client.joint().read_torque().read().await.unwrap();
            assert_eq!(torque, JointTorque::new(5));
        })
        .await;
}

/// The node info of the boards that take part in discovery.
pub(crate) const DISCOVERY_API_HASH: [u8; 4] = [0xcd, 0xab, 0x12, 0x34];

/// What a board tells about itself in discovery, and the node id it kept, if any.
pub(crate) struct Identity {
    pub(crate) unique_id: UniqueId,
    pub(crate) kept: Option<KeptId>,
    pub(crate) api_hash: [u8; 4],
    pub(crate) bus_wire: WireVersion,
    pub(crate) groups: &'static [Membership],
}

impl Identity {
    /// A joint board in no group, built for the bus API as it is.
    pub(crate) fn new(byte: u8, kept: Option<KeptId>) -> Self {
        Identity {
            unique_id: discovery_uid(byte),
            kept,
            api_hash: DISCOVERY_API_HASH,
            bus_wire: chorus_bus_api::ROBOT_WIRE_VERSION,
            groups: &[],
        }
    }
}

/// Serves a board that takes part in discovery, for hosts that speak Chorus only, after `join` put it in its groups.
/// What discovery told it to do goes to `events`.
pub(crate) async fn serve_discovering<B: Board>(
    bus: Bus,
    identity: Identity,
    join: impl FnOnce(&mut Node<8, 4, 64, 2>),
    mut board: B,
    events: Rc<RefCell<Vec<Event>>>,
) {
    let sim = bus.attach(NodeConfig {
        rx_fifo_len: 32,
        ..NodeConfig::default()
    });
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let config = LinkConfig::new(
        board_api::JOINT_BOARD_FULL_GID,
        board_api::JOINT_BOARD_WIRE_VERSION,
        chorus::joint_board::api_impl::api_hash(),
        chorus::joint_board::api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    let mut node = Node::<8, 4, 64, 2>::new(B::TABLE);
    join(&mut node);
    let shared = {
        let bus = bus.clone();
        move || SharedTime::Locked(UnixMicros::from_raw(EPOCH + micros(bus.now())))
    };
    let seed = u32::from(identity.unique_id.0[0]);
    let about = DiscoveryNodeConfig {
        unique_id: identity.unique_id,
        api_hash: &identity.api_hash,
        bus_wire: identity.bus_wire,
        firmware: Version::new(1, 2, 3),
        groups: identity.groups,
        max_node_id: ww_chorus::ww_chorus_api::NodeId(UNib32(63)),
        id_policy: IdPolicy::ByOrigin,
        heartbeat_period: Millis::new(1000),
        can_run_at: |_| true,
    };
    let mut discovery = NodeDiscovery::new(about, identity.kept, None, seed);
    // --8<-- [start:discovery]
    let source = CanSource::<_, 64, 3>::unaddressed(Driver::new(sim.clone())).with_groups();
    let sink =
        CanSink::<_, CanFraming>::anonymous(Driver::new(sim.clone()), AnonymousId::from_bits(0));
    let mut server = Server::new(
        config,
        FramedTx::new(sink, &mut frame),
        Rx::with_slots(source, &mut assembly, MESSAGE),
        BusClock(bus.clone()),
        &mut scratch,
        &mut event_scratch,
    )
    .with_sessions::<0>()
    .with_chorus(&mut node, shared)
    .with_discovery(&mut discovery);
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut board).await;
        while let Some(event) = server.bus_mut().take_event() {
            // a firmware keeps a new id and a set bit rate over reboots, and sets each bit rate in its controller
            events.borrow_mut().push(event);
        }
    }
    // --8<-- [end:discovery]
}

pub(crate) fn discovery_uid(byte: u8) -> UniqueId {
    UniqueId([byte; 16])
}

#[tokio::test(start_paused = true)]
async fn boards_get_their_ids_and_switch_bit_rates_with_the_bus() {
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let interface = bus.attach(NodeConfig {
                rx_fifo_len: 32,
                ..NodeConfig::default()
            });
            let switches = Switches::default();
            let can = CanBus::attach(
                "chorus discovery",
                HostInterface(interface, switches.clone()),
                CanBusConfig::new(),
            )
            .unwrap();
            // the boards' shared time, on the bus's clock
            let clock = SharedClock::Since {
                start: tokio::time::Instant::now() - bus.now(),
                at: UnixMicros::from_raw(EPOCH),
            };
            let config = DiscoveryConfig::new().allocator(true).clock(clock);
            let discovery = BusDiscovery::start(&can, config);
            let events: Vec<Rc<RefCell<Vec<Event>>>> = (1..=2)
                .map(|byte| {
                    let events = Rc::default();
                    let board = serve_discovering(
                        bus.clone(),
                        Identity::new(byte, None),
                        |_| {},
                        JointBoard::new(),
                        Rc::clone(&events),
                    );
                    tokio::task::spawn_local(board);
                    events
                })
                .collect();
            bus.sleep(Duration::from_secs(3)).await;

            // allocated, heard from their new ids, with their node info
            let ids: Vec<u8> = events
                .iter()
                .map(|events| match events.borrow()[..] {
                    [Event::NodeId(Some(kept))] => u8::try_from(kept.node.0.0).unwrap(),
                    ref other => panic!("not one new id: {other:?}"),
                })
                .collect();
            assert_ne!(ids[0], ids[1]);
            let roster = discovery.roster();
            let mut online: Vec<u8> = roster
                .iter()
                .filter(|member| member.online && member.unique_id.is_some())
                .map(|member| u8::try_from(member.node.0.0).unwrap())
                .collect();
            online.sort_unstable();
            let mut expected = ids.clone();
            expected.sort_unstable();
            assert_eq!(online, expected);

            // the node serves the bus API from its new id, and discovery's messages don't reach it
            let mut host = Host::new(&bus, HOST);
            let answers = host.ask(ids[0], read(5, item(JOINT, 1))).await;
            assert_eq!(values(answers, 5), [(ids[0], angle_bytes(0))]);

            let rates = BusBitRates {
                nominal: ww_chorus::ww_chorus_api::BitRate::new(500_000),
                data: None,
            };
            let t = UnixMicros::from_raw(EPOCH + micros(bus.now()) + 1_000_000);
            let outcome = discovery.switch_bit_rate(rates, t).await.unwrap();
            assert_eq!(outcome, SwitchOutcome::Switched);
            assert_eq!(*switches.lock().unwrap(), [rates]);
            for events in &events {
                assert_eq!(
                    events.borrow()[1..],
                    [Event::TryBitRate(rates), Event::SetBitRate(rates)]
                );
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_board_serves_from_its_fixed_id_once_nobody_else_uses_it() {
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let interface = bus.attach(NodeConfig {
                rx_fifo_len: 32,
                ..NodeConfig::default()
            });
            let interface = HostInterface(interface, Switches::default());
            let can = CanBus::attach("chorus fixed ids", interface, CanBusConfig::new()).unwrap();
            let discovery = BusDiscovery::start(&can, DiscoveryConfig::new().allocator(true));
            let node = |id| ww_chorus::ww_chorus_api::NodeId(UNib32(id));
            let plug = |byte| {
                let events: Rc<RefCell<Vec<Event>>> = Rc::default();
                let kept = Some(KeptId::set(node(5)));
                let identity = Identity::new(byte, kept);
                let board = JointBoard::new();
                let board =
                    serve_discovering(bus.clone(), identity, |_| {}, board, Rc::clone(&events));
                tokio::task::spawn_local(board);
                events
            };
            let mut host = Host::new(&bus, HOST);
            let holder = plug(1);
            bus.sleep(Duration::from_secs(1)).await;
            assert_silent(&host.ask_replies(5, read(5, item(JOINT, 1))).await);
            bus.sleep(Duration::from_secs(2)).await;
            let answers = host.ask_replies(5, read(6, item(JOINT, 1))).await;
            assert_eq!(values(answers, 6), [(5, angle_bytes(0))]);

            let newcomer = plug(2);
            bus.sleep(Duration::from_secs(4)).await;
            assert_eq!(newcomer.borrow()[..], [Event::IdConflict(node(5))]);
            assert_eq!(discovery.silent().len(), 1);
            let answers = host.ask_replies(5, read(7, item(JOINT, 1))).await;
            assert_eq!(values(answers, 7), [(5, angle_bytes(0))], "one answer");

            discovery
                .set_node_id(discovery_uid(2), node(6))
                .await
                .unwrap();
            bus.sleep(Duration::from_secs(3)).await;
            let set = Event::NodeId(Some(KeptId::set(node(6))));
            assert_eq!(newcomer.borrow()[1..], [set]);
            assert!(holder.borrow().is_empty());
            for id in [5, 6] {
                let answers = host.ask_replies(id, read(8, item(JOINT, 1))).await;
                assert_eq!(values(answers, 8), [(id, angle_bytes(0))]);
            }
        })
        .await;
}
