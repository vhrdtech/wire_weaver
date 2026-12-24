//! A board and its caller on a simulated line.

use std::cell::Cell;
use std::rc::Rc;

use board_peers_api::NODE_WIRE_VERSION;
use board_sim::line::{End, Line};
use board_sim::tasks::{Mailbox, SimClock, World};
use wire_weaver::ww_version::WireVersion;
use ww_device::Server;
use ww_device::client::{Client, Peer};

use crate::board::{Board, Other, Question, SLOT_LEN, client, link_config, serve, token};

/// The slots under test.
pub type Slots<const SLOTS: usize> = Peer<SLOTS, SLOT_LEN, SimClock>;

/// A board that is called, and the loop of the one that calls it.
pub struct Called<'a, O = Other<'a, SimClock>> {
    pub world: World<'a>,
    pub line: Line,
    pub other: O,
    /// The questions the board's `later` got.
    pub later: Mailbox<Question>,
    pub answers: Mailbox<Question>,
    /// Answers nobody waited for.
    pub unwaited: Rc<Cell<u32>>,
}

/// Starts both and connects.
pub fn connect<'a, const SLOTS: usize>(peer: &'a Slots<SLOTS>, clock: &SimClock) -> Called<'a> {
    let mut called = start(peer, clock, NODE_WIRE_VERSION);
    let other = called.other;
    called.world.run(other.connected());
    called.world.settle();
    called
}

/// Starts both; the board says it is of the wire version `wire`.
pub fn start<'a, const SLOTS: usize>(
    peer: &'a Slots<SLOTS>,
    clock: &SimClock,
    wire: WireVersion,
) -> Called<'a> {
    start_with(peer, Other::new(peer), clock, wire)
}

/// Starts both, with any client on `peer`.
pub fn start_with<'a, O, const SLOTS: usize, const BYTES: usize>(
    peer: &'a Peer<SLOTS, BYTES, SimClock>,
    other: O,
    clock: &SimClock,
    wire: WireVersion,
) -> Called<'a, O> {
    let line = Line::default();
    let mut world = World::new(clock);
    let [caller, called] = line.ends();
    let board = Board::new(7);
    let (later, answers) = (board.later.clone(), Mailbox::new());
    world.spawn(serve_line(
        called,
        clock.clone(),
        wire,
        board,
        answers.clone(),
    ));
    let unwaited = Rc::new(Cell::new(0));
    let (clock, seen) = (clock.clone(), unwaited.clone());
    world.spawn(async move {
        let (tx, rx) = caller.halves();
        let mut scratch = [0; ww_device::client::LINK_MESSAGE_LEN_MAX];
        let link = peer.on_line(client::link_config(token));
        let mut client = Client::new(tx, rx, clock, &mut scratch, [link]);
        loop {
            let ready = client.wait().await;
            client.handle(ready).await;
            seen.set(client.unwaited()[0]);
        }
    });
    Called {
        world,
        line,
        other,
        later,
        answers,
        unwaited,
    }
}

async fn serve_line(
    end: End,
    clock: SimClock,
    wire: WireVersion,
    board: Board,
    answers: Mailbox<Question>,
) {
    let (tx, rx) = end.halves();
    let (mut scratch, mut events) = ([0; 512], [0; 512]);
    let server = Server::new(link_config(wire), tx, rx, clock, &mut scratch, &mut events);
    serve(server, board, answers).await;
}

/// Two boards on one line, each serving and calling the other.
pub fn both_ways<'a, const SLOTS: usize>(
    world: &mut World<'a>,
    peers: [&'a Slots<SLOTS>; 2],
    boards: [Board; 2],
) {
    let line = Line::default();
    for ((end, peer), board) in line.ends().into_iter().zip(peers).zip(boards) {
        let clock = world.clock.clone();
        let answers = Mailbox::new();
        world.spawn(crate::board::ask_other(
            Other::new(peer),
            board.to_ask.clone(),
            answers.clone(),
        ));
        world.spawn(async move {
            let (tx, rx) = end.halves();
            let (mut scratch, mut events) = ([0; 512], [0; 512]);
            let config = link_config(NODE_WIRE_VERSION);
            let server = Server::new(config, tx, rx, clock, &mut scratch, &mut events)
                .with_peers([peer.on_line(client::link_config(token))]);
            serve(server, board, answers).await;
        });
    }
}
