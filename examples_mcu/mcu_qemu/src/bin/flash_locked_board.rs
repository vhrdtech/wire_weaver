//! Flash of the lock's checks in a server (CBUS-26): the board of `tests/chorus_node_api` with one valve, where six
//! items leave a lasting change. `locked-board-lock` generates it with `lock = true`. Built only, never run: the request
//! and the clock are opaque, so nothing is dropped. The handlers are those of `src/flash_budget.rs`.
#![no_main]
#![no_std]

extern crate panic_semihosting;

#[macro_use]
#[path = "../flash_budget.rs"]
mod flash_budget;

use core::pin::pin;
use core::task::{Context as TaskContext, Poll, Waker};
use cortex_m_rt::entry;
use flash_budget::{Out, black_box};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::{EventBuffer, MessageSink, NoopRawMutex, SerializedEvent};
use ww_client_server::StreamSideband;
use ww_stream::sink::SinkCredit;

struct Board {
    image: SinkCredit,
}

#[cfg(not(feature = "locked-board-lock"))]
mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: locked_board :: LockedBoard for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        method_model = "_=immediate",
        property_model = "_=get_set",
        introspect = "no_docs",
    );
}

#[cfg(feature = "locked-board-lock")]
mod api_impl {
    wire_weaver::ww_codegen!(
        chorus_node_api :: locked_board :: LockedBoard for super::Board,
        server = true, no_alloc = true, use_async = true,
        handler_model = "_=sync",
        method_model = "_=immediate",
        property_model = "_=get_set",
        lock = true,
        introspect = "no_docs",
    );
}

#[cfg(feature = "locked-board-lock")]
static LOCK: wire_weaver::lock::NodeLock =
    wire_weaver::lock::NodeLock::new(|| wire_weaver::lifecycle::Instant::from_millis(black_box(0)));

/// Getters and setters of `bool` properties.
macro_rules! switches {
    ($(($get:ident, $set:ident)),* $(,)?) => {$(
        #[inline(never)]
        fn $get(&mut self, _cx: &mut Context<'_, impl Out>) -> GetResult<bool, CommonError<'_>> {
            flash_budget::distinct!();
            black_box(GetResult::Value(true))
        }

        #[inline(never)]
        fn $set(&mut self, _cx: &mut Context<'_, impl Out>, value: bool) -> SetResult<CommonError<'_>> {
            flash_budget::distinct!();
            black_box(value);
            black_box(SetResult::Set)
        }
    )*};
}

impl Board {
    calls!(
        valve_stop,
        valve_save,
        valve_erase,
        valve_burn,
        valve_restart,
        valve_publish,
        valve_measure,
        valve_lift,
    );
    switches!(
        (get_valve_setpoint, set_valve_setpoint),
        (get_valve_reversed, set_valve_reversed),
    );

    #[cfg(feature = "locked-board-lock")]
    fn node_lock(&self) -> &wire_weaver::lock::NodeLock {
        &LOCK
    }

    fn credit_image(&mut self) -> &mut SinkCredit {
        &mut self.image
    }

    #[inline(never)]
    fn sideband_image(
        &mut self,
        _cx: &mut Context<'_, impl Out>,
        _sideband: StreamSideband,
    ) -> Option<StreamSideband> {
        flash_budget::distinct!();
        None
    }

    #[inline(never)]
    fn write_image(&mut self, _cx: &mut Context<'_, impl Out>, data: &TailBytes<'_>) {
        flash_budget::distinct!();
        black_box(data.0);
    }
}

struct Wire;

impl MessageSink for Wire {
    async fn send(&mut self, event: SerializedEvent<'_>) -> Result<(), ()> {
        black_box(event.bytes());
        Ok(())
    }
}

/// Handles one request.
#[inline(never)]
fn serve(request: &[u8]) -> Option<usize> {
    let mut scratch = [0u8; 256];
    let mut events = [0u8; 256];
    let mut board = Board {
        image: SinkCredit::new(black_box(64)),
    };
    let buffer = EventBuffer::<NoopRawMutex>::new(&mut events);
    let mut served = pin!(async {
        let mut out = buffer.queue();
        let dispatch = pin!(board.process_request_bytes(request, &mut scratch, &mut out, ()));
        buffer.serve(dispatch, &mut Wire).await
    });
    match served
        .as_mut()
        .poll(&mut TaskContext::from_waker(Waker::noop()))
    {
        Poll::Ready(answer) => answer.map(|bytes| bytes.len()).ok(),
        Poll::Pending => None,
    }
}

#[entry]
fn main() -> ! {
    #[cfg(feature = "locked-board-lock")]
    {
        use wire_weaver::lifecycle::ResetCause;
        use wire_weaver::lock::{AccessMode, BUTTON_WINDOW_DEFAULT};
        LOCK.start(
            black_box(AccessMode::Locked),
            black_box(ResetCause::Software),
        );
        if black_box(false) {
            // the button
            LOCK.open_for(BUTTON_WINDOW_DEFAULT);
        }
    }
    let mut request = [0u8; 64];
    let request = black_box(&mut request[..]);
    loop {
        black_box(serve(request));
    }
}
