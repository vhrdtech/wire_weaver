//! Boards without an async runtime on the simulated bus (CBUS-13): `ww_device::blocking::Server` with a node, for the
//! scenarios of the other modules.

use std::cell::RefCell;
use std::rc::Rc;

use chorus::blocking_board::BlockingBoard;
use chorus::joint_board::JointBoard;
use wire_weaver::WireWeaverApiBackend;
use ww_can_sim::{Bus, Driver, NodeConfig};
use ww_chorus::Node;
use ww_chorus::discovery::{Event, NodeDiscovery};
use ww_device::blocking::Server;
use ww_device::can::{CanRx, CanSink, CanSource};
use ww_device::chorus::{BusMedium, BusRequests};
use ww_device::timed::NoTimed;
use ww_device::{Clock, Instant};
use ww_link::CanFraming;
use ww_link::can::{AnonymousId, SourceId};

use crate::bus::{
    Board, BusClock, Identity, MESSAGE, STOPPING, Seen, controller, link_config, micros, node_id,
    shared_time,
};

/// Room for all frames a server writes at once: the simulated time stands still meanwhile, so none goes out.
pub(crate) const MAILBOXES: usize = 256;

pub(crate) type Sink = CanSink<Driver, CanFraming>;
pub(crate) type Source = CanSource<(), 64, 3>;

/// The loop of a firmware, asleep between the turns.
pub(crate) struct SuperLoop<C> {
    /// The controller's receive half.
    can: Driver,
    clock: C,
}

impl<C: Clock> SuperLoop<C> {
    pub(crate) fn new(can: Driver, clock: C) -> Self {
        SuperLoop { can, clock }
    }

    /// Sleeps until a frame comes, a timer of the server runs out or `until`, then does what there is to do.
    pub(crate) async fn turn<H, B>(
        &mut self,
        server: &mut Server<'_, Sink, (), NoTimed, H, Source, 3>,
        board: &mut B,
        until: Option<Instant>,
    ) where
        H: BusRequests<SourceId> + BusMedium<SourceId, Sink, Source>,
        B: WireWeaverApiBackend<Medium = ()>,
    {
        if !server.is_transport_up() {
            server.on_transport_up(self.clock.now());
        }
        let timers = [server.poll_timeout(), server.timed_timeout(), until];
        let wake = timers.into_iter().flatten().min();
        let mut data = [0; 8];
        let received = tokio::select! {
            biased;
            received = self.can.receive(&mut data) => Some(received.unwrap()),
            () = sleep_until(&self.clock, wake) => None,
        };
        let lost = self.can.take_rx_overflows();
        // --8<-- [start:loop]
        let now = self.clock.now();
        server.source_mut().count_rx_lost(lost);
        if let Some(frame) = received {
            server.on_can_frame(now, frame, &data[..frame.len], board);
        }
        server.poll(now);
        server.poll_timed(now, board);
        // --8<-- [end:loop]
    }
}

/// Never returns without a time.
async fn sleep_until(clock: &impl Clock, at: Option<Instant>) {
    match at {
        Some(at) => clock.wait_until(at).await,
        None => std::future::pending().await,
    }
}

/// Serves `joint` as node `id`, for one host with a session, after `join` put it in its groups.
pub(crate) async fn serve<B: BlockingBoard>(
    bus: Bus,
    id: u8,
    join: impl FnOnce(&mut Node<8, 4, 64, 2>),
    joint: JointBoard,
    seen: Rc<RefCell<Seen>>,
) {
    let id = node_id(id);
    let sim = controller(&bus, id, MAILBOXES);
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let config = link_config();
    let mut node = Node::new(B::CHORUS);
    join(&mut node);
    let shared = shared_time(bus.clone());
    // --8<-- [start:server]
    let mut server = Server::on_bus::<_, 3>(
        config,
        CanSink::<_, CanFraming>::new(Driver::new(sim.clone()), id),
        CanSource::<(), 64, 3, CanFraming>::new((), id).with_groups(),
        &mut frame,
        &mut assembly,
        &mut scratch,
        &mut event_scratch,
    )
    .with_chorus(&mut node, shared);
    // --8<-- [end:server]
    let clock = BusClock(bus.clone());
    let mut turns = SuperLoop::new(Driver::new(sim), clock.clone());
    let mut board = B::new(joint);
    let mut stopped = None;
    loop {
        turns.turn(&mut server, &mut board, stopped).await;
        let now = clock.now();
        if stopped.is_some_and(|at| at <= now) {
            stopped = None;
            board.stopped(&mut server.sink(now));
        }
        if board.joint().owes_an_answer() && stopped.is_none() {
            stopped = Some(Instant::from_micros(micros(bus.now() + STOPPING)));
        }
        board
            .joint()
            .show(&mut seen.borrow_mut(), micros(bus.now()));
    }
}

/// Serves `joint`, which takes part in discovery, after `join` put it in its groups, as the async one of the scenarios
/// does.
pub(crate) async fn serve_discovering<B: BlockingBoard>(
    bus: Bus,
    identity: Identity,
    join: impl FnOnce(&mut Node<8, 4, 64, 2>),
    joint: JointBoard,
    events: Rc<RefCell<Vec<Event>>>,
) {
    let sim = bus.attach(NodeConfig {
        mailboxes: MAILBOXES,
        rx_fifo_len: 32,
        ..NodeConfig::default()
    });
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MESSAGE], [0; MESSAGE]);
    let mut node = Node::<8, 4, 64, 2>::new(B::CHORUS);
    join(&mut node);
    let seed = u32::from(identity.unique_id.0[0]);
    let mut discovery = NodeDiscovery::new(identity.about(), identity.kept, None, seed);
    let mut server = Server::on_bus::<_, 3>(
        link_config(),
        CanSink::<_, CanFraming>::anonymous(Driver::new(sim.clone()), AnonymousId::from_bits(0)),
        CanSource::<(), 64, 3, CanFraming>::unaddressed(()).with_groups(),
        &mut frame,
        &mut assembly,
        &mut scratch,
        &mut event_scratch,
    )
    .with_chorus(&mut node, shared_time(bus.clone()))
    .with_discovery(&mut discovery);
    let mut turns = SuperLoop::new(Driver::new(sim), BusClock(bus));
    let mut board = B::new(joint);
    loop {
        turns.turn(&mut server, &mut board, None).await;
        while let Some(event) = server.bus_mut().take_event() {
            events.borrow_mut().push(event);
        }
    }
}
