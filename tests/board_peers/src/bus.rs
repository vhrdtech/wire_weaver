//! Two boards on a simulated CAN bus, each a server and a client of the other under one node id.

use std::time::Duration;

use board_peers_api::{BLOCK_LEN_MAX, BoardId, NODE_WIRE_VERSION, Reading};
use tokio::task::{JoinSet, LocalSet, spawn_local};
use wire_weaver::prelude::*;
use ww_can_sim::{BitRate, Bus, BusConfig, Driver, Fault, Node, NodeConfig};
use ww_device::can::{CanSink, CanSource};
use ww_device::client::Peer;
use ww_device::transport::RxFramer;
use ww_device::{Clock, FramedRx, FramedTx, Instant, Server};
use ww_link::can::{CanFraming, CanNodeId, CanSender};

use crate::board::{Board, Other, SLOT_LEN, ask_other, client, link_config, serve, token};
use crate::tasks::Mailbox;

/// tokio's paused time.
struct TokioClock(tokio::time::Instant);

impl Clock for TokioClock {
    fn now(&self) -> Instant {
        Instant::from_micros(self.0.elapsed().as_micros() as u64)
    }

    async fn wait_until(&self, at: Instant) {
        tokio::time::sleep_until(self.0 + Duration::from_micros(at.as_micros())).await
    }
}

/// Frames of a message with the longest block, 7 bytes each. Two requests and two answers can be on the way at once.
const FRAMES_OF_BLOCK: usize = (BLOCK_LEN_MAX + 20) / 7;

type Slots = Peer<3, SLOT_LEN, TokioClock>;
type Client = Other<'static, TokioClock>;

fn node_id(id: u8) -> CanNodeId {
    CanNodeId::new(id).expect("a node id")
}

/// Starts the board `id`, which calls the board `other`; gives its client.
fn start(node: Node, id: u8, other: u8) -> Client {
    const LEN_MAX: usize = 256;
    let clock = || TokioClock(tokio::time::Instant::now());
    let peer: &'static Slots = Box::leak(Box::new(Peer::with_clock(clock())));
    let calls = Other::new(peer);
    let board = Board::new(id);
    let answers = Mailbox::new();
    spawn_local(ask_other(calls, board.to_ask.clone(), answers.clone()));
    spawn_local(async move {
        let mut frame = [0; 8];
        let mut assembly = vec![0; 3 * LEN_MAX + 8];
        let (mut scratch, mut events) = ([0; LEN_MAX], [0; LEN_MAX]);
        let sink = CanSink::<_, CanFraming>::new(Driver::new(node.clone()), node_id(id));
        let source = CanSource::<_, 64, 3, CanFraming>::new(Driver::new(node), node_id(id));
        let rx = FramedRx::<_, _, RxFramer<'_, CanFraming, CanSender, 3>>::with_slots(
            source,
            &mut assembly,
            LEN_MAX,
        );
        let tx = FramedTx::new(sink, &mut frame);
        let config = link_config(NODE_WIRE_VERSION);
        let to_other = peer.at(node_id(other), client::link_config(token));
        let server = Server::new(config, tx, rx, clock(), &mut scratch, &mut events)
            .with_peers([to_other.with_in_flight_max(2)]);
        serve(server, board, answers).await;
    });
    calls
}

/// Many calls of several tasks at once, each checked to be answered by `of` and with its own values.
async fn call_much(client: Client, of: u8) {
    client.connected().await;
    let mut tasks = JoinSet::new();
    for task in 0..5u8 {
        tasks.spawn_local(async move {
            for n in 0..20u8 {
                let at = Reading::new(u16::from(task) * 100 + u16::from(n) + 1);
                assert_eq!(client.measure(at).call().await, Ok(at));
                assert_eq!(client.whoami().call().await, Ok(BoardId(of)));
                let block = [task * 20 + n; BLOCK_LEN_MAX];
                let data = MaxLen::new_unchecked(RefVec::new_bytes(&block));
                let reply = client.echo(data).call().await.unwrap();
                assert_eq!(reply.get().unwrap().as_slice(), &block);
            }
        });
    }
    while let Some(result) = tasks.join_next().await {
        result.unwrap();
    }
}

fn boards(bus: &Bus) -> (Client, Client) {
    // both send at once, and a loop doesn't receive while it sends: an interrupt keeps the frames until then
    let node = || {
        bus.attach(NodeConfig {
            rx_fifo_len: 4 * FRAMES_OF_BLOCK,
            ..NodeConfig::default()
        })
    };
    let (one, two) = (1, 2);
    (start(node(), one, two), start(node(), two, one))
}

#[tokio::test(start_paused = true)]
async fn two_boards_call_each_other_at_once() {
    let local = LocalSet::new();
    local
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (one, two) = boards(&bus);
            tokio::join!(call_much(one, 2), call_much(two, 1));
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn frames_that_come_twice() {
    let local = LocalSet::new();
    local
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let mut frames = 0;
            bus.set_faults(move |_| {
                frames += 1;
                (frames % 50 == 0).then(|| Fault::LastEofBit { missed_by: vec![] })
            });
            let (one, two) = boards(&bus);
            tokio::join!(call_much(one, 2), call_much(two, 1));
        })
        .await;
}

/// The board that is asked has to ask back before it can answer, both at once.
#[tokio::test(start_paused = true)]
async fn a_method_that_calls_back_answers_later() {
    let local = LocalSet::new();
    local
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let (one, two) = boards(&bus);
            one.connected().await;
            two.connected().await;
            for n in 1..=20 {
                let (at_one, at_two) = (Reading::new(n), Reading::new(1000 + n));
                let (from_two, from_one) =
                    tokio::join!(one.ask_other(at_one).call(), two.ask_other(at_two).call());
                assert_eq!((from_two, from_one), (Ok(at_one), Ok(at_two)));
            }
        })
        .await;
}
