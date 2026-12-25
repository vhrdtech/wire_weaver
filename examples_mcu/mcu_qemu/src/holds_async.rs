//! The async half of `qemu-flash-holds` (feature `holds-async`): its backend, its medium, its clock and its loop.

use super::{Board, MESSAGE_LEN_MAX, config};
use core::hint::black_box;
use static_cell::ConstStaticCell;
use wire_weaver::WireWeaverAsyncApiBackend;
use wire_weaver::prelude::*;
use ww_device::{Clock, Instant, MessageRx, MessageTx, Server};

impl WireWeaverAsyncApiBackend for Board {
    type Medium = ();
    type Lock = wire_weaver::NoopRawMutex;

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
        flash_budget_api::FLOOR_FULL_GID
    }

    #[cfg(feature = "holds-declared")]
    fn levels(&mut self) -> Option<&mut dyn wire_weaver::lifecycle::Levels> {
        Some(self)
    }
}

/// The medium: takes every message.
struct Tx;
impl MessageTx for Tx {
    type Error = ();
    type Key = ();
    type PeerState = ();
    fn switch_to(&mut self, _to: (), _state: ()) {}
    async fn write_message(
        &mut self,
        kind: u8,
        priority: ww_device::Priority,
        message: &[u8],
    ) -> Result<(), ()> {
        black_box((kind, priority, message));
        black_box(Ok(()))
    }
    async fn flush(&mut self) -> Result<(), ()> {
        black_box(Ok(()))
    }
    fn reset(&mut self) {}
}
/// The medium: has a message whenever it is asked.
struct Rx([u8; 64]);
impl MessageRx for Rx {
    type Error = ();
    type Key = ();
    async fn wait_message(&mut self) -> Result<(), ()> {
        black_box(Ok(()))
    }
    fn message(&self) -> Option<((), u8, &[u8])> {
        black_box(Some(((), black_box(0u8), &self.0[..])))
    }
    fn consume(&mut self) {}
    async fn wait_connected(&mut self) {
        black_box(());
    }
    fn reset(&mut self) {}
    fn max_message_len(&self) -> usize {
        black_box(64)
    }
}
/// An opaque clock that never waits.
struct OpaqueClock;
impl Clock for OpaqueClock {
    fn now(&self) -> Instant {
        Instant::from_micros(black_box(0))
    }
    async fn wait_until(&self, at: Instant) {
        black_box(at);
    }
}
/// Polls a future once: nothing here waits.
fn once<F: core::future::Future>(f: F) -> Option<F::Output> {
    let mut f = core::pin::pin!(f);
    match f.as_mut().poll(&mut core::task::Context::from_waker(
        core::task::Waker::noop(),
    )) {
        core::task::Poll::Ready(v) => Some(v),
        core::task::Poll::Pending => None,
    }
}
/// Serves opaque messages.
pub fn run() -> ! {
    static SCRATCH: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    static EVENTS: ConstStaticCell<[u8; MESSAGE_LEN_MAX]> =
        ConstStaticCell::new([0; MESSAGE_LEN_MAX]);
    let server: Server<'_, _, _, _> = Server::new(
        config(),
        Tx,
        Rx([0; 64]),
        OpaqueClock,
        SCRATCH.take(),
        EVENTS.take(),
    );
    #[cfg(feature = "holds-declared")]
    let (mut server, mut board) = {
        use ww_device::lifecycle::{Holds, VALUES_LEN};
        const BYTES: usize = if cfg!(feature = "holds-no-values") {
            0
        } else {
            VALUES_LEN
        };
        static HOLDS: Holds<{ super::api_impl::PLACES }, BYTES> = Holds::new();
        (server.with_lifecycle(&HOLDS), Board { holds: &HOLDS })
    };
    #[cfg(not(feature = "holds-declared"))]
    let (mut server, mut board) = (server, Board {});
    loop {
        if let Some(ready) = once(server.wait()) {
            black_box(once(server.handle(ready, &mut board)));
        }
    }
}
