//! Flash of a joint board on a CAN bus (CBUS-3), by feature: with a link session only, with a Chorus node too
//! (`chorus`), with a node that also holds requests for their shared time (`chorus-timed`), and with a node and no
//! session (`chorus-alone`). Built only, never run: the bus and the clock are opaque, so nothing of the server is
//! dropped. See `src/chorus_server.rs`.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[path = "../chorus_server.rs"]
mod chorus_server;

use chorus_server::{ManualClock, board, board_server, own_id, wires};
use core::cell::Cell;
use core::hint::black_box;
use core::pin::pin;
use core::task::{Context, Waker};
use cortex_m_rt::entry;
use static_cell::ConstStaticCell;

#[entry]
fn main() -> ! {
    static NOW: ConstStaticCell<Cell<u64>> = ConstStaticCell::new(Cell::new(0));
    let wires = black_box(wires());
    let server = board_server(wires, own_id(), ManualClock(NOW.take()));
    #[cfg(feature = "chorus-alone")]
    let server = server.with_sessions::<0>();
    #[cfg(feature = "chorus")]
    let server = {
        use chorus_server::JointBoard;
        use ww_chorus::Node;
        use ww_client_server::held::SharedTime;
        const AT: usize = if cfg!(feature = "chorus-timed") { 4 } else { 0 };
        static NODE: ConstStaticCell<Node<8, 4, 64, AT>> = ConstStaticCell::new(
            Node::new(JointBoard::CHORUS).in_group(JointBoard::CHORUS_LEG.at(1), 1),
        );
        server.with_chorus(NODE.take(), || black_box(SharedTime::Free))
    };
    let mut server = server;
    let mut run = pin!(server.run(board()));
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        _ = run.as_mut().poll(&mut cx);
    }
}
