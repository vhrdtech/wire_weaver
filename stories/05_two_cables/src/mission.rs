//! The run of the story: the buses, the board, the rover's computer, and a cut in the middle of a command on each cable.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use tokio::task::LocalSet;
use ww_can_sim::{BitRate, Bus, BusConfig, Node, NodeConfig};
use wire_weaver_client::WwClient;
use wire_weaver_client::can::{CanBus, CanBusConfig};
use ww_link::can::CanNodeId;

use crate::BurnWire;
use crate::computer::{AvionicsClient, cable_port, run_cables};
use crate::device::{Board, cables, serve};

/// What happened, for the test and the printout.
#[derive(Debug)]
pub struct Report<const CABLES: usize> {
    /// The answer to the command during which each cable was cut: whether the wire fired now.
    pub answers: Vec<bool>,
    /// The answer to one more command for the mast, after all the cuts.
    pub fired_again: bool,
    /// The wires the board fired, in order.
    pub fired: Vec<BurnWire>,
    /// The board's own count.
    pub burnt: u8,
    /// Whether the board saw each cable stop while it was cut.
    pub seen_down: [bool; CABLES],
    /// Whether the board uses each cable again at the end.
    pub works_at_the_end: [bool; CABLES],
}

/// A CAN controller that drops its waiting frames at bus-off, as redundant CAN asks for.
fn controller(bus: &Bus) -> Node {
    bus.attach(NodeConfig {
        mailboxes: 3,
        rx_fifo_len: 31,
        cancel_at_bus_off: true,
        ..NodeConfig::default()
    })
}

/// Runs the story on `CABLES` buses. It needs a tokio runtime with a paused clock, which the simulated buses move.
///
/// # Errors
///
/// A call failed. No cut should make one fail.
pub async fn run<const CABLES: usize>() -> Result<Report<CABLES>, wire_weaver_client::Error> {
    LocalSet::new().run_until(mission()).await
}

async fn mission<const CABLES: usize>() -> Result<Report<CABLES>, wire_weaver_client::Error> {
    let first = Bus::new(BusConfig::classic(BitRate::M1));
    let buses: [Bus; CABLES] = std::array::from_fn(|index| match index {
        0 => first.clone(),
        _ => first.beside(BusConfig::classic(BitRate::M1)),
    });
    let board_nodes = buses.each_ref().map(controller);
    let computer_nodes = buses.each_ref().map(controller);

    let own = CanNodeId::new(16).expect("a node id");
    let can = cables(&board_nodes, &first);
    let fired = Rc::default();
    let board = Board {
        fired: Rc::clone(&fired),
    };
    let device = serve(can, board_nodes.clone(), first.clone(), own, board);
    let _device = tokio::task::spawn_local(device);

    let (port, ends) = cable_port();
    let _computer = tokio::task::spawn_local(run_cables(computer_nodes, first.clone(), ends));
    let name = format!("two_cables {CABLES}");
    let _bus = CanBus::attach(&name, port, CanBusConfig::new()).expect("a new bus name");
    let avionics = AvionicsClient::config(|c| c.can(&name, own))
        .connect()
        .await?;

    let mut answers = Vec::new();
    let mut seen_down = [false; CABLES];
    for (cable, (node, bus)) in board_nodes.iter().zip(&buses).enumerate() {
        let wire = if cable == 0 {
            BurnWire::Mast
        } else {
            BurnWire::Cradle
        };
        // --8<-- [start:cut]
        // The call is the one of a board on one cable. The cable breaks while its frame is on the wire.
        let call = avionics.burn(wire).call();
        let cut = async {
            bus.sleep(Duration::from_micros(50)).await;
            node.set_connected(false);
        };
        let (fired_now, ()) = tokio::join!(call, cut);
        answers.push(fired_now?);
        // --8<-- [end:cut]
        first.sleep(Duration::from_millis(10)).await;
        seen_down[cable] = !can.health()[cable].tx.works;

        node.set_connected(true);
        // a mended cable is used again from the frames that come after
        for _ in 0..2 {
            avionics.burnt().call().await?;
        }
        first.sleep(Duration::from_millis(10)).await;
    }
    let fired_again = avionics.burn(BurnWire::Mast).call().await?;
    let burnt = avionics.burnt().call().await?.get();
    let works_at_the_end = can.health().map(|bus| bus.tx.works);
    let fired = fired.borrow().clone();
    Ok(Report {
        answers,
        fired_again,
        fired,
        burnt,
        seen_down,
        works_at_the_end,
    })
}
