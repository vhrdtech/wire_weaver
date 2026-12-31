//! The device at each revision: the same handlers, and observing as far as the revision has it.

use ww_si::Fixed;
use ww_si::prefix::One;
use ww_si::units::Item;

pub type Ticks = Fixed<Item, One, u32>;
pub type Load = Fixed<Item, One, u16>;

/// The server `$module` of revision `$rev` with `$args` of its `ww_codegen!` call; `$observe` is what a server that observes
/// has beside its handlers, `$poll` its part of the event loop.
macro_rules! server {
    ($module:ident: $rev:ident, [$($args:tt)*], { $($field:ident: $ty:ty = $init:expr,)* }, { $($observe:tt)* }, |$server:ident, $out:ident, $now:ident| $poll:expr) => {
        pub mod $module {
            use super::*;
            use wire_weaver::prelude::*;

            pub struct Server {
                ticks: u32,
                status: u8,
                $($field: $ty,)*
            }

            impl Server {
                pub fn new() -> Self {
                    Server { ticks: 0, status: 3, $($field: $init,)* }
                }

                fn get_ticks(&mut self, _cx: &mut Context<'_, impl EventOut>) -> GetResult<Ticks, CommonError<'_>> {
                    GetResult::Value(Fixed::new(self.ticks))
                }

                fn get_status(&mut self, _cx: &mut Context<'_, impl EventOut>) -> GetResult<u8, CommonError<'_>> {
                    GetResult::Value(self.status)
                }

                fn set_status(&mut self, _cx: &mut Context<'_, impl EventOut>, value: u8) -> SetResult<CommonError<'_>> {
                    self.status = value;
                    SetResult::Set
                }

                fn get_load(&mut self, _cx: &mut Context<'_, impl EventOut>) -> GetResult<Load, CommonError<'_>> {
                    GetResult::Value(Fixed::new(70))
                }

                fn get_bus_state(&mut self, _cx: &mut Context<'_, impl EventOut>) -> GetResult<u8, CommonError<'_>> {
                    GetResult::Value(5)
                }

                fn get_bus_errors(&mut self, _cx: &mut Context<'_, impl EventOut>) -> GetResult<Ticks, CommonError<'_>> {
                    GetResult::Value(Fixed::new(9))
                }

                $($observe)*
            }

            pub mod api_impl {
                wire_weaver::ww_codegen!(
                    observe_gained_api :: $rev :: Bench for super::Server,
                    server = true, no_alloc = true, use_async = true,
                    handler_model = "_=sync",
                    property_model = "_=get_set",
                    introspect = "no_docs",
                    $($args)*
                );
            }

            impl tests_common::TestProcessEventsAsync for Server {
                type Medium = ();

                async fn process_request_from<'a>(
                    &mut self,
                    origin: &wire_weaver::CallContext,
                    bytes: &[u8],
                    scratch: &'a mut [u8],
                    out: &mut impl EventOut,
                    medium: (),
                ) -> Result<&'a [u8], ShrinkWrapError> {
                    self.process_request_from(origin, bytes, scratch, out, medium).await
                }

                async fn poll(&mut self, $out: &mut impl EventOut, $now: u64) {
                    self.ticks += 1;
                    let $server = self;
                    $poll
                }
            }
        }
    };
}

/// A server that observes, see [server].
macro_rules! observing_server {
    ($module:ident: $rev:ident, [$($args:tt)*]) => {
        server!($module: $rev, [$($args)*], { observe: api_impl::ObserveState = api_impl::ObserveState::new(Default::default()), }, {
            fn observe_state(&mut self) -> &mut api_impl::ObserveState {
                &mut self.observe
            }
        }, |server, out, now_ms| {
            let mut buf = [0; 256];
            let sent = server.poll_properties(out, (), now_ms * 1000, &mut buf).await;
            sent.expect("room for an update");
        });
    };
}

server!(none: none, [], {}, {}, |_server, _out, _now| {});
observing_server!(some: some, []);
observing_server!(gained: gained, [observe_samples = false,]);
// built for the new revision, and observing no more than before (SRV-132): by a property's path and by a trait's
observing_server!(kept: gained, [not_observed = ["status", "load", "bus"],]);
// without `observe_state()`, as `none`
server!(silent: gained, [not_observed = ["ticks", "status", "load", "bus.state", "bus.errors"],], {}, {}, |_server, _out, _now| {});
