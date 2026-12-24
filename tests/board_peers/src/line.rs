//! A line between two boards that a test can cut, hold up or lose messages on. Writes wait once before they go on, as
//! a DMA transfer does.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};

use board_peers_api::NODE_WIRE_VERSION;
use wire_weaver::Priority;
use wire_weaver::ww_version::WireVersion;
use ww_device::client::{Client, Peer};
use ww_device::{MessageRx, MessageTx, Server};

use crate::board::{Board, Other, Question, SLOT_LEN, client, link_config, serve, token};
use crate::tasks::{Mailbox, SimClock, World};

type Message = (u8, Vec<u8>);

/// What travels one way.
#[derive(Default)]
struct Way {
    messages: RefCell<VecDeque<Message>>,
    reader: RefCell<Option<Waker>>,
    /// Drops what is sent.
    loses: Cell<bool>,
    /// Keeps what is sent until it is let go.
    holds: Cell<bool>,
    held: RefCell<Vec<Message>>,
}

impl Way {
    fn deliver(&self, messages: impl IntoIterator<Item = Message>) {
        if self.loses.get() {
            messages.into_iter().for_each(drop);
        } else if self.holds.get() {
            self.held.borrow_mut().extend(messages);
        } else {
            self.messages.borrow_mut().extend(messages);
            self.wake();
        }
    }

    fn wake(&self) {
        if let Some(waker) = self.reader.borrow_mut().take() {
            waker.wake();
        }
    }
}

/// The line, for the test.
#[derive(Clone, Default)]
pub struct Line {
    to_board: Rc<Way>,
    to_caller: Rc<Way>,
    is_cut: Rc<Cell<bool>>,
}

impl Line {
    fn ends(&self) -> [End; 2] {
        [
            (&self.to_board, &self.to_caller),
            (&self.to_caller, &self.to_board),
        ]
        .map(|(out, inbox)| End {
            out: out.clone(),
            inbox: inbox.clone(),
            is_cut: self.is_cut.clone(),
        })
    }

    /// Cuts the line, or connects it again.
    pub fn set_cut(&self, is_cut: bool) {
        self.is_cut.set(is_cut);
        for way in [&self.to_board, &self.to_caller] {
            way.messages.borrow_mut().clear();
            way.wake();
        }
    }

    /// Loses every message to the board.
    pub fn set_lost(&self, is_lost: bool) {
        self.to_board.loses.set(is_lost);
    }

    /// Holds up what the board sends.
    pub fn hold(&self) {
        self.to_caller.holds.set(true);
    }

    pub fn let_go(&self) {
        self.to_caller.holds.set(false);
        let held = std::mem::take(&mut *self.to_caller.held.borrow_mut());
        self.to_caller.deliver(held);
    }
}

#[derive(Clone)]
struct End {
    out: Rc<Way>,
    inbox: Rc<Way>,
    is_cut: Rc<Cell<bool>>,
}

impl End {
    fn halves(self) -> (Tx, Rx) {
        let tx = Tx {
            end: self.clone(),
            unflushed: vec![],
        };
        let rx = Rx {
            end: self,
            current: None,
        };
        (tx, rx)
    }

    fn check(&self) -> Result<(), ()> {
        if self.is_cut.get() { Err(()) } else { Ok(()) }
    }
}

/// Waits once.
async fn transfer() {
    let mut is_done = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut is_done, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

pub struct Tx {
    end: End,
    unflushed: Vec<Message>,
}

impl MessageTx for Tx {
    type Error = ();
    type Key = ();
    type PeerState = ();

    async fn write_message(
        &mut self,
        kind: u8,
        _priority: Priority,
        message: &[u8],
    ) -> Result<(), ()> {
        transfer().await;
        self.end.check()?;
        self.unflushed.push((kind, message.to_vec()));
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), ()> {
        transfer().await;
        self.end.check()?;
        self.end.out.deliver(self.unflushed.drain(..));
        Ok(())
    }

    fn reset(&mut self) {
        self.unflushed.clear();
    }

    fn switch_to(&mut self, _to: (), _state: ()) {}
}

pub struct Rx {
    end: End,
    current: Option<Message>,
}

impl MessageRx for Rx {
    type Error = ();
    type Key = ();

    async fn wait_message(&mut self) -> Result<(), ()> {
        poll_fn(|cx| {
            if self.end.is_cut.get() {
                return Poll::Ready(Err(()));
            }
            if self.current.is_none() {
                self.current = self.end.inbox.messages.borrow_mut().pop_front();
            }
            if self.current.is_some() {
                return Poll::Ready(Ok(()));
            }
            *self.end.inbox.reader.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    fn message(&self) -> Option<((), u8, &[u8])> {
        let (kind, message) = self.current.as_ref()?;
        Some(((), *kind, message))
    }

    fn consume(&mut self) {
        self.current = None;
    }

    async fn wait_connected(&mut self) {
        poll_fn(|cx| {
            if !self.end.is_cut.get() {
                return Poll::Ready(());
            }
            *self.end.inbox.reader.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    fn reset(&mut self) {
        self.current = None;
    }

    fn max_message_len(&self) -> usize {
        512
    }
}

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
