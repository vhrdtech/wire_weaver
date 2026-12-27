//! The node: it serves its waits.

use std::sync::{Arc, Mutex};

use tests_common::TestProcessEvents;
use wire_weaver::prelude::*;
use ww_chorus_api::PriorityWaits;
use ww_device::can::waits::{ReportRoom, TxWaits};

/// As many as the driver of an STM32G0 takes.
pub type Waits = TxWaits<8>;

pub struct Node {
    /// A firmware has it in its CAN driver.
    waits: Arc<Mutex<Waits>>,
    room: ReportRoom,
}

impl Node {
    pub fn new(waits: Arc<Mutex<Waits>>) -> Self {
        Node {
            waits,
            room: ReportRoom::new(),
        }
    }
}

// --8<-- [start:handlers]
impl Node {
    /// The eight priorities.
    fn valid_indices_root_tx_waits_waits(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..8)
    }

    fn get_tx_waits_waits(
        &mut self,
        _cx: &mut Context<'_, impl BlockingEventOut>,
        index_chain: [ww_client_server::ResourceIndex; 1],
    ) -> GetResult<PriorityWaits<'_>, CommonError<'_>> {
        let priority = Priority::saturating(index_chain[0].get().0 as u8);
        // in a firmware: `CAN.tx_waits(priority)` of `wire_weaver_can_mcan`
        let waits = self.waits.lock().expect("no test panicked").of(priority);
        Value(waits.report(&mut self.room))
    }

    fn tx_waits_reset(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) -> RpcResult<()> {
        // in a firmware: `CAN.reset_tx_waits()`
        self.waits.lock().expect("no test panicked").reset();
        Ready(())
    }
}
// --8<-- [end:handlers]

pub mod api_impl {
    wire_weaver::ww_codegen!(
        tx_waits_api :: CanNode for super::Node,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
    );
}

impl TestProcessEvents for Node {
    type Medium = ();

    fn process_request_from<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        bytes: &[u8],
        scratch: &'a mut [u8],
        out: &mut impl BlockingEventOut,
        medium: (),
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, bytes, scratch, out, medium)
    }
}
