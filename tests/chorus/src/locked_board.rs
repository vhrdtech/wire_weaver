//! A board with the lock of a node (CBUS-26), with and without an async runtime.

use std::cell::RefCell;
use std::rc::Rc;

use wire_weaver::lock::NodeLock;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::{
    BlockingEventQueue, CallContext, EventQueue, NoopRawMutex, WireWeaverApiBackend,
    WireWeaverAsyncApiBackend,
};
use ww_chorus::{Role, Step, Table};
use ww_client_server::{ResourceIndex, StreamSideband};
use ww_stream::sink::SinkCredit;
use ww_version::GlobalTypeId;

/// The valve as a role of a bus. No bus API names it, so the table is written by hand.
pub const VALVE: GlobalTypeId = GlobalTypeId::new(77);

/// Where the valve is in the board's API, and which of its items leave a lasting change.
pub static TABLE: Table = Table {
    roles: &[Role {
        gid: VALVE,
        base: &[ResourceIndex::new(UNib32(0))],
        each: &[],
        lasting: &[
            &[Step::Item(2)],
            &[Step::Item(3)],
            &[Step::Item(4)],
            &[Step::Item(5)],
            &[Step::Item(6)],
        ],
    }],
    groups: &[],
    sync_points: &[],
};

/// Bytes of the firmware image the board has room for.
const IMAGE_ROOM: u32 = 64;

/// The names of the handlers that ran, in order.
pub type Ran = Rc<RefCell<Vec<&'static str>>>;

macro_rules! locked_board {
    ($(#[$doc:meta])* $board:ident, $Out:ident) => {
        $(#[$doc])*
        pub struct $board {
            lock: &'static NodeLock,
            ran: Ran,
            image: SinkCredit,
        }

        impl $board {
            /// A board with this lock, which tells `ran` what its handlers did.
            pub fn new(lock: &'static NodeLock, ran: Ran) -> Self {
                $board {
                    lock,
                    ran,
                    image: SinkCredit::new(IMAGE_ROOM),
                }
            }

            fn note(&self, what: &'static str) {
                self.ran.borrow_mut().push(what);
            }

            // --8<-- [start:node_lock]
            fn node_lock(&self) -> &NodeLock {
                self.lock
            }
            // --8<-- [end:node_lock]

            fn get_valve_setpoint(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
            ) -> GetResult<bool, CommonError<'_>> {
                Value(true)
            }

            fn set_valve_setpoint(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                _value: bool,
            ) -> SetResult<CommonError<'_>> {
                self.note("setpoint");
                Set
            }

            fn valve_stop(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("stop");
                Ready(())
            }

            fn valve_save(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("save");
                Ready(())
            }

            fn valve_erase(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("erase");
                Ready(())
            }

            fn valve_burn(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("burn");
                Ready(())
            }

            fn valve_restart(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("restart");
                Ready(())
            }

            fn get_valve_reversed(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
            ) -> GetResult<bool, CommonError<'_>> {
                Value(true)
            }

            fn set_valve_reversed(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                _value: bool,
            ) -> SetResult<CommonError<'_>> {
                self.note("reversed");
                Set
            }

            fn valve_publish(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("publish");
                Ready(())
            }

            fn valve_measure(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("measure");
                Ready(())
            }

            fn valve_lift(&mut self, _cx: &mut Context<'_, impl $Out>) -> RpcResult<()> {
                self.note("lift");
                Ready(())
            }

            fn credit_image(&mut self) -> &mut SinkCredit {
                &mut self.image
            }

            fn sideband_image(
                &mut self,
                _cx: &mut Context<'_, impl $Out>,
                _sideband: StreamSideband,
            ) -> Option<StreamSideband> {
                None
            }

            fn write_image(&mut self, _cx: &mut Context<'_, impl $Out>, _data: &TailBytes<'_>) {
                self.note("image");
                let len = self.image.last_item_len();
                self.image.free(len);
            }
        }
    };
}

locked_board!(
    /// The board on an async server.
    LockedBoard,
    EventOut
);
locked_board!(
    /// The board on a blocking server.
    BlockingLockedBoard,
    BlockingEventOut
);

// --8<-- [start:codegen]
/// The generated async server.
pub mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: locked_board :: LockedBoard for super::LockedBoard,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        method_model = "_=immediate",
        property_model = "_=get_set",
        lock = true,
        introspect = "no_docs",
    );
}
// --8<-- [end:codegen]

/// The generated blocking server.
pub mod blocking_api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: locked_board :: LockedBoard for super::BlockingLockedBoard,
        server = true, no_alloc = true, use_async = false,
        method_model = "_=immediate",
        property_model = "_=get_set",
        lock = true,
        introspect = "no_docs",
    );
}

impl WireWeaverAsyncApiBackend for LockedBoard {
    type Medium = ();
    type Lock = NoopRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, NoopRawMutex>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        chorus_node_api::locked_board::LOCKED_BOARD_FULL_GID
    }
}

impl WireWeaverApiBackend for BlockingLockedBoard {
    type Medium = ();

    fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut BlockingEventQueue<'_>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
    }

    fn version(&self) -> FullVersion<'_> {
        chorus_node_api::locked_board::LOCKED_BOARD_FULL_GID
    }
}
