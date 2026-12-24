//! A client with routes and the board it calls, on a simulated line or a simulated CAN bus.

use board_sim::can::{CanBuffers, TokioClock, node_id};
use board_sim::line::Line;
use board_sim::tasks::{SimClock, World};
use tokio::task::spawn_local;
use wire_weaver::ww_version::WireVersion;
use ww_can_sim::Bus;
use ww_can_sim::NodeConfig;
use ww_device::client::{Client, LINK_MESSAGE_LEN_MAX, Peer, Route};

use crate::device::{Board, Handle, serve};

// --8<-- [start:codegen]
/// The generated client.
pub mod client {
    wire_weaver::ww_codegen!(
        client_routes_api :: Routes for Thermo,
        client = "embedded", use_async = true,
    );
}
pub use client::{SLOT_LEN, Thermo};

/// The slots of a client whose clock is `C`.
pub type Slots<C> = Peer<2, SLOT_LEN, C>;
// --8<-- [end:codegen]

/// Different for each call, as random bits are.
fn token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0x0123_4567_89ab_cdef);
    NEXT.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
}

/// A client and its board on a line.
pub struct OnLine<'a> {
    pub world: World<'a>,
    pub line: Line,
    pub board: Handle,
    pub thermo: Thermo<'a, SimClock>,
}

/// Starts both on a line and connects. The board says it is of the wire version `wire`.
pub fn on_line<'a>(
    peer: &'a Slots<SimClock>,
    routes: &'a [&'a dyn Route],
    clock: &SimClock,
    wire: WireVersion,
    board: Board,
) -> OnLine<'a> {
    let line = Line::default();
    let mut world = World::new(clock);
    let [caller, called] = line.ends();
    let handle = board.handle.clone();
    let of_board = clock.clone();
    world.spawn(async move {
        let (tx, rx) = called.halves();
        serve(tx, rx, || of_board.clone(), wire, board).await;
    });
    let of_client = clock.clone();
    world.spawn(async move {
        let (tx, rx) = caller.halves();
        // --8<-- [start:loop]
        let mut scratch = [0; LINK_MESSAGE_LEN_MAX];
        let link = peer.on_line(client::link_config(token)).with_routes(routes);
        let mut client = Client::new(tx, rx, of_client, &mut scratch, [link]);
        loop {
            let ready = client.wait().await;
            client.handle(ready).await;
        }
        // --8<-- [end:loop]
    });
    let thermo = Thermo::new(peer);
    world.run(thermo.connected());
    world.settle();
    OnLine {
        world,
        line,
        board: handle,
        thermo,
    }
}

/// Starts both on `bus`, on tokio's paused time, and connects. The caller runs in a `LocalSet`.
pub async fn on_can(
    bus: &Bus,
    routes: &'static [&'static dyn Route],
    board: Board,
) -> (Thermo<'static, TokioClock>, Handle) {
    const LEN_MAX: usize = 512;
    const CLIENT: u8 = 1;
    const BOARD: u8 = 2;
    let node = || {
        bus.attach(NodeConfig {
            rx_fifo_len: 256,
            ..NodeConfig::default()
        })
    };
    let handle = board.handle.clone();
    let of_board = node();
    spawn_local(async move {
        let mut buffers = CanBuffers::new(LEN_MAX);
        let (tx, rx) = buffers.halves(of_board, node_id(BOARD));
        serve(tx, rx, TokioClock::start, crate::device::WIRE, board).await;
    });
    let peer: &'static Slots<TokioClock> =
        Box::leak(Box::new(Peer::with_clock(TokioClock::start())));
    let of_client = node();
    spawn_local(async move {
        let mut buffers = CanBuffers::new(LEN_MAX);
        let (tx, rx) = buffers.halves(of_client, node_id(CLIENT));
        let mut scratch = [0; LINK_MESSAGE_LEN_MAX];
        let link = peer
            .at(node_id(BOARD), client::link_config(token))
            .with_routes(routes);
        let mut client = Client::new(tx, rx, TokioClock::start(), &mut scratch, [link]);
        loop {
            let ready = client.wait().await;
            client.handle(ready).await;
        }
    });
    let thermo = Thermo::new(peer);
    thermo.connected().await;
    (thermo, handle)
}
