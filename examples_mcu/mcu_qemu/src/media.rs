//! Shared body of the `qemu-media-*` bins: is an async generated server instantiated once per medium? One backend
//! (the `flash_budget_api::Typed16` server of the flash budget, TEST-30) served by one `ww_device::Server`, or by two
//! of different `Tx` types (a firmware serving USB and CAN). Each server passes the same `EventQueue` type to the
//! dispatcher and drains it into its medium while the dispatcher runs, so the dispatcher is compiled once (SRV-66). The media are
//! stand-ins with bodies of their own (`distinct!`), so their code is not merged; requests and readiness are opaque
//! ([black_box]), so every arm of the dispatcher stays in the ELF.
//!
//! Built with `--features media`; `FEATURES.md` SRV-66 has the sizes.

#![allow(dead_code)]

use core::future::Future;
use core::hint::black_box;
use core::pin::pin;
use core::task::{Poll, Waker};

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

/// What the media tell hosts apart by, and the sessions a server keeps: one host by default, four keyed by a byte
/// with `--features media-hosts` (TR-28).
#[cfg(not(feature = "media-hosts"))]
pub type HostKey = ();
#[cfg(not(feature = "media-hosts"))]
pub const HOSTS: usize = 1;
#[cfg(feature = "media-hosts")]
pub type HostKey = u8;
#[cfg(feature = "media-hosts")]
pub const HOSTS: usize = 4;

/// A medium's `MessageTx` and `MessageRx`, with bodies of their own.
macro_rules! stand_in_medium {
    ($tx:ident, $rx:ident) => {
        pub struct $tx;

        impl MessageTx for $tx {
            type Error = ();
            type Key = HostKey;
            type PeerState = ();

            fn switch_to(&mut self, to: HostKey, _state: ()) {
                crate::flash_budget::distinct!();
                black_box(to);
            }

            async fn write_message(
                &mut self,
                kind: u8,
                priority: ww_device::Priority,
                message: &[u8],
            ) -> Result<(), ()> {
                crate::flash_budget::distinct!();
                black_box((kind, priority, message));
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
            type Key = HostKey;

            async fn wait_message(&mut self) -> Result<(), ()> {
                crate::flash_budget::distinct!();
                black_box(Ok(()))
            }

            fn message(&self) -> Option<(HostKey, u8, &[u8])> {
                black_box(Some((
                    black_box(HostKey::default()),
                    black_box(0u8),
                    &self.buf[..],
                )))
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

/// The server struct, `ww_codegen!` for `flash_budget_api::Typed16` with `medium = Medium`, its handlers, the
/// backend, and `main` serving `$media` (`one` or `two`).
macro_rules! media_server {
    ($media:ident) => {
        use cortex_m_rt::entry;
        use cortex_m_semihosting::debug;
        use wire_weaver::prelude::ShrinkWrapError;
        use wire_weaver::prelude::*;
        use wire_weaver::WireWeaverAsyncApiBackend;
        use ww_device::{LinkConfig, Server};
        use $crate::flash_budget::Out;
        use $crate::media::*;
        use core::hint::black_box;
        use core::mem::MaybeUninit;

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
            type Lock = wire_weaver::NoopRawMutex;

            async fn process_bytes<'a>(
                &mut self,
                origin: &wire_weaver::CallContext,
                out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
                medium: Medium,
                data: &[u8],
                scratch: &'a mut [u8],
            ) -> Result<&'a [u8], ShrinkWrapError> {
                self.process_request_from(origin, data, scratch, out, medium).await
            }

            fn version(&self) -> FullVersion<'_> {
                flash_budget_api::TYPED_16_FULL_GID
            }
        }

        /// One medium's work: wait once, handle what came.
        #[inline(never)]
        fn serve<Tx: ww_device::MessageTx<Key = HostKey>, Rx: ww_device::MessageRx<Key = HostKey>>(
            server: &mut Server<'_, Tx, Rx, StandInClock, Medium, HOSTS>,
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
            // in place, as a firmware sets it up in a static: the session table is never copied on the way (TR-28)
            let mut usb = MaybeUninit::uninit();
            let usb = Server::<_, _, _, _, HOSTS>::init(
                &mut usb,
                link_config(),
                UsbTx,
                UsbRx { buf: [0; 64] },
                StandInClock,
                &mut usb_scratch,
                &mut usb_events,
                Medium::Usb,
            );
            media_server!(@more_media $media, backend, can_scratch, can_events, can);
            for _ in 0..black_box(1) {
                serve(usb, &mut backend);
                media_server!(@serve_more $media, backend, can);
            }
            debug::exit(debug::EXIT_SUCCESS);
            loop {}
        }
    };

    (@more_media one, $backend:ident, $scratch:ident, $events:ident, $can:ident) => {};
    (@more_media $two:ident, $backend:ident, $scratch:ident, $events:ident, $can:ident) => {
        let (mut $scratch, mut $events) = ([0u8; 256], [0u8; 256]);
        let mut $can = MaybeUninit::uninit();
        let $can = Server::<_, _, _, _, HOSTS>::init(
            &mut $can,
            link_config(),
            CanTx,
            CanRx { buf: [0; 64] },
            StandInClock,
            &mut $scratch,
            &mut $events,
            Medium::Can,
        );
    };

    (@serve_more one, $backend:ident, $can:ident) => {};
    (@serve_more $two:ident, $backend:ident, $can:ident) => {
        serve($can, &mut $backend);
    };
}
