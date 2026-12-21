//! Shared body of the `qemu-flash-*` bins (TEST-30): a server of one root of `tests/flash_budget_api`, its handlers
//! behind [black_box] so nothing they return is known at compile time, fed one request whose bytes are opaque too,
//! so every arm of the dispatcher stays in the ELF. `examples_mcu/fw_budget --flash` (`just flash-budget`) builds
//! the bins and prints the flash of each against the others.
//!
//! Every handler is `#[inline(never)]` and has a body of its own ([distinct]): identical handlers would let LLVM merge
//! them and the arms that call them, and the budget is the dispatcher's arms, not the handlers.
//!
//! With the `flash-async` feature the server is generated with `use_async = true` and `handler_model = "_=sync"`,
//! as Portwright's is, and `main` polls the request's future once.
//!
//! The panic handler is `panic-semihosting`, which formats the panic message with `core::fmt`, as a firmware's
//! `panic-probe` with `print-defmt` does: a `Debug` impl reachable from a panic lands in flash here as it does
//! there.

#![allow(unused_macros)]

pub use core::hint::black_box;
#[cfg(not(feature = "flash-async"))]
pub use wire_weaver::BlockingEventOut as Out;
#[cfg(feature = "flash-async")]
pub use wire_weaver::EventOut as Out;

// --8<-- [start:handlers]
/// Makes a handler's body differ from every other's, by a static of its own: LLVM merges identical functions, and
/// then the dispatcher arms that call them.
macro_rules! distinct {
    () => {{
        static ID: u8 = 0;
        core::hint::black_box(&ID);
    }};
}
pub(crate) use distinct;

/// Handlers of calls without arguments or output.
macro_rules! calls {
    ($($name:ident),* $(,)?) => {$(
        #[inline(never)]
        fn $name(&mut self, _cx: &mut Context<'_, impl Out>) -> RpcResult<()> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(RpcResult::Ready(()))
        }
    )*};
}

/// Handlers of calls taking a `Code` and returning a `Reading`.
macro_rules! calls_args {
    ($($name:ident),* $(,)?) => {$(
        #[inline(never)]
        fn $name(
            &mut self,
            _cx: &mut Context<'_, impl Out>,
            code: flash_budget_api::Code,
        ) -> RpcResult<flash_budget_api::Reading> {
            let code = $crate::flash_budget::black_box(code);
            $crate::flash_budget::black_box(RpcResult::Ready(flash_budget_api::Reading(code.0 as u32)))
        }
    )*};
}

// --8<-- [end:handlers]

/// Handlers of calls with arguments and outputs of their own types.
macro_rules! calls_typed {
    ($(($name:ident, $arg:ident, $out:ident)),* $(,)?) => {$(
        #[inline(never)]
        fn $name(
            &mut self,
            _cx: &mut Context<'_, impl Out>,
            arg: flash_budget_api::$arg,
        ) -> RpcResult<flash_budget_api::$out> {
            let arg = $crate::flash_budget::black_box(arg);
            $crate::flash_budget::black_box(RpcResult::Ready(flash_budget_api::$out {
                reading: flash_budget_api::Reading(arg.code.0 as u32),
                code: arg.flag.then_some(arg.code),
            }))
        }
    )*};
}

/// Getters and setters of `Code` properties.
macro_rules! props {
    ($(($get:ident, $set:ident)),* $(,)?) => {$(
        #[inline(never)]
        fn $set(
            &mut self,
            _cx: &mut Context<'_, impl Out>,
            value: flash_budget_api::Code,
        ) -> SetResult<CommonError<'_>> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(value);
            $crate::flash_budget::black_box(SetResult::Set)
        }

        #[inline(never)]
        fn $get(&mut self, _cx: &mut Context<'_, impl Out>) -> GetResult<flash_budget_api::Code, CommonError<'_>> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(GetResult::Value(flash_budget_api::Code(1)))
        }
    )*};
}

/// Getters and setters of `MaxLen<&str, N>` properties, a different bound each (SW-72): every `N` is its own
/// monomorphisation of the bound check, as Portwright's `&str` fields at N = 16, 32, 64, 128 are.
macro_rules! maxlen_props {
    ($(($get:ident, $set:ident, $n:literal)),* $(,)?) => {$(
        #[inline(never)]
        fn $set(
            &mut self,
            _cx: &mut Context<'_, impl Out>,
            value: MaxLen<&'_ str, $n>,
        ) -> SetResult<CommonError<'_>> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(value);
            $crate::flash_budget::black_box(SetResult::Set)
        }

        #[inline(never)]
        fn $get(&mut self, _cx: &mut Context<'_, impl Out>) -> GetResult<MaxLen<&'_ str, $n>, CommonError<'_>> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(GetResult::Value(MaxLen::new_unchecked("x")))
        }
    )*};
}

/// Open, close and sideband handlers of streams.
macro_rules! streams {
    ($(($open:ident, $close:ident, $sideband:ident)),* $(,)?) => {$(
        #[inline(never)]
        fn $open(&mut self, _cx: &mut Context<'_, impl Out>) -> RpcResult<()> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(RpcResult::Ready(()))
        }

        #[inline(never)]
        fn $close(&mut self, _cx: &mut Context<'_, impl Out>) {
            $crate::flash_budget::distinct!();
        }

        #[inline(never)]
        fn $sideband(
            &mut self,
            _cx: &mut Context<'_, impl Out>,
            sideband: ww_client_server::StreamSideband,
        ) -> Option<ww_client_server::StreamSideband> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(Some(sideband))
        }
    )*};
}

/// The valid indices and getter of the `item[]` array of `flash_budget_api::Arrayed` and `Keyed`.
macro_rules! item_array {
    () => {
        #[inline(never)]
        fn valid_indices_root_item(&mut self) -> ValidIndices<'_> {
            $crate::flash_budget::black_box(ValidIndices::range_u32(0..4))
        }

        #[inline(never)]
        fn get_item(
            &mut self,
            _cx: &mut Context<'_, impl Out>,
            index_chain: [ww_client_server::ResourceIndex; 1],
        ) -> GetResult<flash_budget_api::Code, CommonError<'_>> {
            let index = $crate::flash_budget::black_box(index_chain[0].get().0);
            $crate::flash_budget::black_box(GetResult::Value(flash_budget_api::Code(index as u16)))
        }
    };
}

/// The handlers of `flash_budget_api::Base` at `base`.
macro_rules! base_handlers {
    () => {
        calls!(base_c0, base_c1);
        calls_args!(base_a0, base_a1);
        props!((get_base_p0, set_base_p0), (get_base_p1, set_base_p1));
        streams!(
            (base_s0, close_base_s0, sideband_base_s0),
            (base_s1, close_base_s1, sideband_base_s1)
        );
    };
}

/// The server struct, `ww_codegen!` for `flash_budget_api::$root` and `serve`, which handles one request.
/// Introspection is `no_docs` unless given (`introspect = "disabled"` for a server that resolves global trait paths
/// itself, SRV-53), `state` the server's fields, none unless given.
macro_rules! flash_budget_server_impl {
    ($root:ident) => {
        flash_budget_server_impl!($root, introspect = "no_docs");
    };
    ($root:ident, introspect = $introspect:literal $(, state: { $($field:ident: $ty:ty = $init:expr),* })?) => {
        pub struct ServerState {
            $($($field: $ty),*)?
        }

        #[cfg(not(feature = "flash-async"))]
        pub mod api_impl {
            wire_weaver::ww_codegen!(
                flash_budget_api :: $root for super::ServerState,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = $introspect,
            );
        }

        #[cfg(feature = "flash-async")]
        pub mod api_impl {
            wire_weaver::ww_codegen!(
                flash_budget_api :: $root for super::ServerState,
                server = true, no_alloc = true, use_async = true,
                handler_model = "_=sync",
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = $introspect,
            );
        }

        use $crate::flash_budget::Out;

        struct DummyTx;
        #[cfg(not(feature = "flash-async"))]
        impl wire_weaver::BlockingMessageSink for DummyTx {
            fn send(&mut self, event: wire_weaver::SerializedEvent<'_>) -> Result<(), ()> {
                $crate::flash_budget::distinct!();
                $crate::flash_budget::black_box(event.bytes());
                Ok(())
            }
        }
        #[cfg(feature = "flash-async")]
        impl wire_weaver::MessageSink for DummyTx {
            async fn send(&mut self, event: wire_weaver::SerializedEvent<'_>) -> Result<(), ()> {
                $crate::flash_budget::distinct!();
                $crate::flash_budget::black_box(event.bytes());
                Ok(())
            }
        }

        /// The server's work, out of `main`, so `main` is the same in every bin.
        #[inline(never)]
        fn serve(request: &[u8]) -> Option<usize> {
            let mut scratch = [0u8; 256];
            let mut event_scratch = [0u8; 256];
            let mut server = ServerState { $($($field: $init),*)? };
            // as `ww_device`'s servers do (SRV-66): sync, each event goes to the medium as it is written; async,
            // the queue is drained into the medium while the dispatcher runs
            #[cfg(not(feature = "flash-async"))]
            let r = {
                let mut tx = DummyTx;
                let buffer = wire_weaver::EventBuffer::with_blocking_sink(&mut event_scratch, &mut tx);
                server.process_request_bytes(request, &mut scratch, &mut buffer.queue(), ())
            };
            #[cfg(feature = "flash-async")]
            let r = {
                let buffer = wire_weaver::EventBuffer::<wire_weaver::NoopRawMutex>::new(&mut event_scratch);
                let mut fut = core::pin::pin!(async {
                    let mut out = buffer.queue();
                    let dispatch =
                        core::pin::pin!(server.process_request_bytes(request, &mut scratch, &mut out, ()));
                    buffer.serve(dispatch, &mut DummyTx).await
                });
                let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
                match fut.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(r) => r,
                    core::task::Poll::Pending => Ok(&[][..]),
                }
            };
            r.map(|b| b.len()).ok()
        }
    };
}

/// Getters of `i32` observed properties, the same for plain and `+batched` ones.
macro_rules! observed {
    ($($get:ident),* $(,)?) => {$(
        #[inline(never)]
        fn $get(&mut self, _cx: &mut Context<'_, impl Out>) -> GetResult<i32, CommonError<'_>> {
            $crate::flash_budget::distinct!();
            $crate::flash_budget::black_box(GetResult::Value(1))
        }
    )*};
}

/// The bin's `main` and a server of `flash_budget_api::$root` that observes: its `ObserveState` of type `$state`, built
/// in place by `$init`, and `serve` also runs `poll_properties`, with `$scratch` when the server takes samples. No
/// sampler runs, so a `+batched` server is what a firmware without a producer of rows costs. `$args` are more arguments
/// of `ww_codegen!`.
macro_rules! flash_budget_observe_server {
    (
        $root:ident,
        [$($args:tt)*],
        state: $state:ty,
        init: $init:expr
        $(, scratch: $scratch:expr)?
    ) => {
        use cortex_m_rt::entry;
        use cortex_m_semihosting::debug;
        use $crate::flash_budget::Out;

        pub struct ServerState {
            observe: &'static mut $state,
        }

        impl ServerState {
            fn observe_state(&mut self) -> &mut $state {
                &mut *self.observe
            }
        }

        #[cfg(not(feature = "flash-async"))]
        pub mod api_impl {
            wire_weaver::ww_codegen!(
                flash_budget_api :: $root for super::ServerState,
                server = true, no_alloc = true, use_async = false,
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = "no_docs",
                $($args)*
            );
        }

        #[cfg(feature = "flash-async")]
        pub mod api_impl {
            wire_weaver::ww_codegen!(
                flash_budget_api :: $root for super::ServerState,
                server = true, no_alloc = true, use_async = true,
                handler_model = "_=sync",
                method_model = "_=immediate",
                property_model = "_=get_set",
                introspect = "no_docs",
                $($args)*
            );
        }

        struct DummyTx;
        #[cfg(not(feature = "flash-async"))]
        impl wire_weaver::BlockingMessageSink for DummyTx {
            fn send(&mut self, event: wire_weaver::SerializedEvent<'_>) -> Result<(), ()> {
                $crate::flash_budget::distinct!();
                $crate::flash_budget::black_box(event.bytes());
                Ok(())
            }
        }
        #[cfg(feature = "flash-async")]
        impl wire_weaver::MessageSink for DummyTx {
            async fn send(&mut self, event: wire_weaver::SerializedEvent<'_>) -> Result<(), ()> {
                $crate::flash_budget::distinct!();
                $crate::flash_budget::black_box(event.bytes());
                Ok(())
            }
        }

        #[inline(never)]
        fn serve(request: &[u8], now_us: u64) -> Option<usize> {
            let mut scratch = [0u8; 256];
            let mut event_scratch = [0u8; 256];
            let mut buf = [0u8; 256];
            let mut server = ServerState { observe: $init };
            // requests as `ww_device`'s servers serve them (SRV-66); updates through the medium, as `Server::sink()`
            #[cfg(not(feature = "flash-async"))]
            let len = {
                let mut tx = DummyTx;
                let buffer = wire_weaver::EventBuffer::with_blocking_sink(&mut event_scratch, &mut tx);
                let len = server
                    .process_request_bytes(request, &mut scratch, &mut buffer.queue(), ())
                    .map(|b| b.len())
                    .ok();
                let mut out = EventWriter::new(DummyTx, &mut event_scratch);
                _ = server.poll_properties(&mut out, (), now_us, &mut buf $(, $scratch)?);
                len
            };
            #[cfg(feature = "flash-async")]
            let len = {
                let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
                let len = {
                    let buffer = wire_weaver::EventBuffer::<wire_weaver::NoopRawMutex>::new(&mut event_scratch);
                    let mut fut = core::pin::pin!(async {
                        let mut queue = buffer.queue();
                        let dispatch =
                            core::pin::pin!(server.process_request_bytes(request, &mut scratch, &mut queue, ()));
                        buffer.serve(dispatch, &mut DummyTx).await
                    });
                    match fut.as_mut().poll(&mut cx) {
                        core::task::Poll::Ready(r) => r.map(|b| b.len()).ok(),
                        core::task::Poll::Pending => None,
                    }
                };
                let mut out = EventWriter::new(DummyTx, &mut event_scratch);
                let mut fut = core::pin::pin!(server.poll_properties(&mut out, (), now_us, &mut buf $(, $scratch)?));
                _ = fut.as_mut().poll(&mut cx);
                len
            };
            len
        }

        #[entry]
        fn main() -> ! {
            let mut request = [0u8; 64];
            let request = $crate::flash_budget::black_box(&mut request[..]);
            $crate::flash_budget::black_box(serve(request, $crate::flash_budget::black_box(0)));
            debug::exit(debug::EXIT_SUCCESS);
            loop {}
        }
    };
}

/// The bin's `main` and server struct, with `ww_codegen!` for `flash_budget_api::$root`.
macro_rules! flash_budget_server {
    ($root:ident $(, introspect = $introspect:literal $(, state: $state:tt)?)?) => {
        use cortex_m_rt::entry;
        use cortex_m_semihosting::debug;

        flash_budget_server_impl!($root $(, introspect = $introspect $(, state: $state)?)?);

        #[entry]
        fn main() -> ! {
            let mut request = [0u8; 64];
            let request = $crate::flash_budget::black_box(&mut request[..]);
            $crate::flash_budget::black_box(serve(request));
            debug::exit(debug::EXIT_SUCCESS);
            loop {}
        }
    };
}
