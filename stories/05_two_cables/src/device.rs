//! The avionics board, simulated: the server, and its setup on several CAN buses.

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::rc::Rc;

use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use ww_can_sim::{Bus, Crystal, Driver, Node};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{CopyWindow, RedundantCan};
use ww_device::can::{CanSink, CanSource};
use ww_device::transport::RxFramer;
use ww_device::{FramedRx, FramedTx, LinkConfig, Server};
use ww_link::CanFraming;
use ww_link::can::{CanNodeId, CanSender};
use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Item;

use story_05_two_cables_api::BurnWire;

/// The bit rate of every bus.
pub(crate) const BIT_RATE: NonZeroU32 = NonZeroU32::new(1_000_000).expect("not zero");
/// The longest message.
const MAX_MESSAGE: usize = 256;

/// The board's CAN buses.
pub(crate) type Cables<const CABLES: usize> = RedundantCan<NoopRawMutex, Driver, Crystal, CABLES>;

/// What the board keeps: the wires it fired, in order. The test reads it too.
pub(crate) struct Board {
    pub(crate) fired: Rc<RefCell<Vec<BurnWire>>>,
}

// --8<-- [start:handlers]
impl Board {
    async fn burn(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        wire: BurnWire,
    ) -> RpcResult<bool> {
        let mut fired = self.fired.borrow_mut();
        let is_new = !fired.contains(&wire);
        if is_new {
            fired.push(wire);
        }
        Ready(is_new)
    }

    async fn burnt(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> RpcResult<Fixed<Item, One, u8>> {
        // there are two wires
        Ready(Fixed::new(self.fired.borrow().len() as u8))
    }
}
// --8<-- [end:handlers]

mod api_impl {
    wire_weaver::ww_codegen!(
        story_05_two_cables_api::Avionics for super::Board,
        server = true, no_alloc = true, use_async = true,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

impl WireWeaverAsyncApiBackend for Board {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], wire_weaver::shrink_wrap::Error> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        story_05_two_cables_api::AVIONICS_FULL_GID
    }
}

/// The board's controllers on all buses. A firmware keeps them in a `static`; here they are leaked.
pub(crate) fn cables<const CABLES: usize>(
    nodes: &[Node; CABLES],
    time: &Bus,
) -> &'static Cables<CABLES> {
    // --8<-- [start:cables]
    // One driver per bus, and the same window on every node of the buses.
    let drivers = nodes.each_ref().map(|node| Driver::new(node.clone()));
    let clock = Crystal::new(time, core::time::Duration::ZERO, 0);
    let can = Cables::new(drivers, clock, CopyWindow::classic(BIT_RATE));
    // --8<-- [end:cables]
    Box::leak(Box::new(can))
}

/// Serves `board` as node `own` on all buses, for ever.
pub(crate) async fn serve<const CABLES: usize>(
    can: &'static Cables<CABLES>,
    nodes: [Node; CABLES],
    time: Bus,
    own: CanNodeId,
    mut board: Board,
) {
    let clock = Crystal::new(&time, core::time::Duration::ZERO, 0);
    let (mut frame, mut assembly) = ([0; 8], [0; 3 * MAX_MESSAGE + 8]);
    let (mut scratch, mut event_scratch) = ([0; MAX_MESSAGE], [0; MAX_MESSAGE]);
    let config = LinkConfig::new(
        story_05_two_cables_api::AVIONICS_FULL_GID,
        story_05_two_cables_api::AVIONICS_WIRE_VERSION,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    );
    // --8<-- [start:server]
    // The receive halves of the same controllers, in the same order. The two halves of `split` then take the place of
    // one controller: a sink, a source, and the server on top stay as on one bus.
    let receivers = nodes.map(Driver::new);
    let (tx, rx) = can.split::<_, 32, 8>(receivers);
    let source = CanSource::<_, 64, 3, CanFraming>::new(rx, own);
    let rx = FramedRx::<_, _, RxFramer<'_, CanFraming, CanSender, 3>>::with_slots(
        source,
        &mut assembly,
        MAX_MESSAGE,
    );
    let tx = FramedTx::new(CanSink::<_, CanFraming>::new(tx, own), &mut frame);
    let mut server = Server::new(config, tx, rx, clock, &mut scratch, &mut event_scratch);
    loop {
        let ready = server.wait().await;
        server.handle(ready, &mut board).await;
    }
    // --8<-- [end:server]
}
