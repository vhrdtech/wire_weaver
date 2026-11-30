//! Shared body of the `qemu-media-*` bins: is an async generated server instantiated once per medium? One backend
//! (the `flash_budget_api::Typed16` server of the flash budget, TEST-30) served by one `ww_device::Server`, or by two
//! of different `Tx` types (a firmware serving USB and CAN), each passing `EventWriter<Sink<Tx, C>>` to the
//! dispatcher; `one_queued` and `two_queued` give the dispatcher one concrete [EventQueue] for every medium and drains it into the
//! medium's sink afterwards. The media are stand-ins with bodies of their own ([distinct]), so their code is not
//! merged; requests and readiness are opaque ([black_box]), so every arm of the dispatcher stays in the ELF.
//!
//! Built with `--features media`; the note `prj/P2401-wireweaver/design/dispatch-per-medium.md` has the sizes.

#![allow(dead_code)]

use core::future::Future;
use core::hint::black_box;
use core::pin::pin;
use core::task::{Poll, Waker};

use wire_weaver::prelude::ShrinkWrapError;
use wire_weaver::{EventOut, MessageSink, Priority, SendError};
use ww_device::{Clock, Instant, MessageRx, MessageTx};

/// The medium tag of every handler's `Context`, the same type in every bin.
#[derive(Copy, Clone)]
pub enum Medium {
    Usb,
    Can,
}

/// Polls a future once, with a waker that does nothing: the stand-in media never wait.
pub fn poll_once<F: Future>(f: F) -> Option<F::Output> {
    let mut f = pin!(f);
    match f
        .as_mut()
        .poll(&mut core::task::Context::from_waker(Waker::noop()))
    {
        Poll::Ready(v) => Some(v),
        Poll::Pending => None,
    }
}

/// A medium's `MessageTx` and `MessageRx`, with bodies of their own.
macro_rules! stand_in_medium {
    ($tx:ident, $rx:ident) => {
        pub struct $tx;

        impl MessageTx for $tx {
            type Error = ();

            async fn write_message(&mut self, kind: u8, message: &[u8]) -> Result<(), ()> {
                crate::flash_budget::distinct!();
                black_box((kind, message));
                black_box(Ok(()))
            }

            async fn flush(&mut self) -> Result<(), ()> {
                crate::flash_budget::distinct!();
                black_box(Ok(()))
            }

            fn reset(&mut self) {
                crate::flash_budget::distinct!();
            }
        }

        pub struct $rx {
            pub buf: [u8; 64],
        }

        impl MessageRx for $rx {
            type Error = ();

            async fn wait_message(&mut self) -> Result<(), ()> {
                crate::flash_budget::distinct!();
                black_box(Ok(()))
            }

            fn message(&self) -> Option<(u8, &[u8])> {
                black_box(Some((black_box(0u8), &self.buf[..])))
            }

            fn consume(&mut self) {
                crate::flash_budget::distinct!();
            }

            async fn wait_connected(&mut self) {
                crate::flash_budget::distinct!();
            }

            fn reset(&mut self) {
                crate::flash_budget::distinct!();
            }

            fn max_message_len(&self) -> usize {
                black_box(64)
            }
        }
    };
}

stand_in_medium!(UsbTx, UsbRx);
stand_in_medium!(CanTx, CanRx);

pub struct StandInClock;

impl Clock for StandInClock {
    fn now(&self) -> Instant {
        Instant::from_micros(black_box(0))
    }

    async fn wait_until(&self, at: Instant) {
        black_box(at);
    }
}

const PLAIN_EVENT: u8 = 0xFF;
const HEADER_LEN: usize = 5;

/// The proposed fix: events sent while one request is handled, serialized one after another into the event scratch
/// (a `u32` length and the reply's priority level, or [PLAIN_EVENT], before each), sent by [drain](Self::drain)
/// after the dispatcher returns. The dispatcher sees this one type for every medium.
pub struct EventQueue<'b> {
    buf: &'b mut [u8],
    len: usize,
}

impl<'b> EventQueue<'b> {
    pub fn new(buf: &'b mut [u8]) -> Self {
        EventQueue { buf, len: 0 }
    }

    fn push<F>(&mut self, tag: u8, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        let Some((header, free)) = self.buf[self.len..].split_first_chunk_mut::<HEADER_LEN>()
        else {
            return Err(SendError::Serialize(
                ShrinkWrapError::OutOfBoundsWriteRawSlice,
            ));
        };
        let message_len = ser(free)?;
        header[..4].copy_from_slice(&(message_len as u32).to_le_bytes());
        header[4] = tag;
        self.len += HEADER_LEN + message_len;
        Ok(())
    }

    /// Send the queued events to `sink`, in order, replies with their priority.
    pub async fn drain(&self, sink: &mut impl MessageSink) {
        let mut rest = &self.buf[..self.len];
        while let Some((header, tail)) = rest.split_first_chunk::<HEADER_LEN>() {
            let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
            let Some((message, tail)) = tail.split_at_checked(len) else {
                return;
            };
            rest = tail;
            _ = match header[4] {
                PLAIN_EVENT => sink.send(message).await,
                level => sink.send_reply(message, Priority::saturating(level)).await,
            };
        }
    }
}

impl EventOut for EventQueue<'_> {
    async fn send_with<F>(&mut self, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.push(PLAIN_EVENT, ser)
    }

    async fn send_reply_with<F>(&mut self, priority: Priority, ser: F) -> Result<(), SendError>
    where
        F: FnOnce(&mut [u8]) -> Result<usize, ShrinkWrapError>,
    {
        self.push(priority.level(), ser)
    }
}

/// The server struct, `ww_codegen!` for `flash_budget_api::Typed16` with `medium = Medium`, its handlers, the
/// backend, and `main` serving `$media` (`one`, `two`, `one_queued` or `two_queued`).
macro_rules! media_server {
    ($media:ident) => {
        use cortex_m_rt::entry;
        use cortex_m_semihosting::debug;
        use wire_weaver::prelude::ShrinkWrapError;
        use wire_weaver::prelude::*;
        use wire_weaver::{MessageSink, WireWeaverAsyncApiBackend};
        use ww_device::{LinkConfig, Server};
        use $crate::flash_budget::Out;
        use $crate::media::*;
        use core::hint::black_box;

        /// The handlers of `flash_budget.rs` name `Context<'_, impl Out>`: here it carries the medium.
        type Context<'c, O> = wire_weaver::Context<'c, O, Medium>;

        pub struct ServerState {}

        pub mod api_impl {
            wire_weaver::ww_codegen!(
                flash_budget_api :: Typed16 for super::ServerState,
                server = true, no_alloc = true, use_async = true,
                handler_model = "_=sync",
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = "no_docs",
                medium = "crate::media::Medium",
            );
        }

        impl ServerState {
            base_handlers!();
            calls_typed!(
                (x0, In0, Out0),
                (x1, In1, Out1),
                (x2, In2, Out2),
                (x3, In3, Out3),
                (x4, In4, Out4),
                (x5, In5, Out5),
                (x6, In6, Out6),
                (x7, In7, Out7),
                (x8, In8, Out8),
                (x9, In9, Out9),
                (x10, In10, Out10),
                (x11, In11, Out11),
                (x12, In12, Out12),
                (x13, In13, Out13),
                (x14, In14, Out14),
                (x15, In15, Out15),
            );
        }

        impl WireWeaverAsyncApiBackend for ServerState {
            type Medium = Medium;

            async fn process_bytes<'a>(
                &mut self,
                out: &mut EventWriter<'_, impl MessageSink>,
                medium: Medium,
                data: &[u8],
                scratch: &'a mut [u8],
            ) -> Result<&'a [u8], ShrinkWrapError> {
                media_server!(@process $media, self, out, medium, data, scratch)
            }

            fn version(&self) -> FullVersion<'_> {
                flash_budget_api::TYPED_16_FULL_GID
            }
        }

        /// One medium's work: wait once, handle what came.
        #[inline(never)]
        fn serve<Tx: ww_device::MessageTx, Rx: ww_device::MessageRx>(
            server: &mut Server<'_, Tx, Rx, StandInClock, Medium>,
            backend: &mut ServerState,
        ) {
            if let Some(ready) = poll_once(server.wait()) {
                black_box(poll_once(server.handle(ready, backend)));
            }
        }

        fn link_config() -> LinkConfig<'static> {
            LinkConfig::new(
                flash_budget_api::TYPED_16_FULL_GID,
                flash_budget_api::TYPED_16_WIRE_VERSION,
                api_impl::api_hash(),
                api_impl::image_facts(),
                ww_client_server::COMPACT_VERSION,
            )
        }

        #[entry]
        fn main() -> ! {
            let mut backend = ServerState {};
            let (mut usb_scratch, mut usb_events) = ([0u8; 256], [0u8; 256]);
            let mut usb = Server::new(
                link_config(),
                UsbTx,
                UsbRx { buf: [0; 64] },
                StandInClock,
                &mut usb_scratch,
                &mut usb_events,
            )
            .with_medium(Medium::Usb);
            media_server!(@more_media $media, backend, can_scratch, can_events, can);
            for _ in 0..black_box(1) {
                serve(&mut usb, &mut backend);
                media_server!(@serve_more $media, backend, can);
            }
            debug::exit(debug::EXIT_SUCCESS);
            loop {}
        }
    };

    (@process one, $s:ident, $out:ident, $medium:ident, $data:ident, $scratch:ident) => {
        $s.process_request_bytes($data, $scratch, $out, $medium).await
    };
    (@process two, $s:ident, $out:ident, $medium:ident, $data:ident, $scratch:ident) => {
        $s.process_request_bytes($data, $scratch, $out, $medium).await
    };
    (@process one_queued, $s:ident, $out:ident, $medium:ident, $data:ident, $scratch:ident) => {
        media_server!(@process two_queued, $s, $out, $medium, $data, $scratch)
    };
    (@process two_queued, $s:ident, $out:ident, $medium:ident, $data:ident, $scratch:ident) => {{
        let mut queue = $crate::media::EventQueue::new(&mut *$out.scratch);
        let r = $s.process_request_bytes($data, $scratch, &mut queue, $medium).await;
        queue.drain(&mut $out.sink).await;
        r
    }};

    (@more_media one, $backend:ident, $scratch:ident, $events:ident, $can:ident) => {};
    (@more_media one_queued, $backend:ident, $scratch:ident, $events:ident, $can:ident) => {};
    (@more_media $two:ident, $backend:ident, $scratch:ident, $events:ident, $can:ident) => {
        let (mut $scratch, mut $events) = ([0u8; 256], [0u8; 256]);
        let mut $can = Server::new(
            link_config(),
            CanTx,
            CanRx { buf: [0; 64] },
            StandInClock,
            &mut $scratch,
            &mut $events,
        )
        .with_medium(Medium::Can);
    };

    (@serve_more one, $backend:ident, $can:ident) => {};
    (@serve_more one_queued, $backend:ident, $can:ident) => {};
    (@serve_more $two:ident, $backend:ident, $can:ident) => {
        serve(&mut $can, &mut $backend);
    };
}
