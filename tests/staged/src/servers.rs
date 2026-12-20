//! Two servers of `staged_api`, which record what their handlers applied: a blocking one as a firmware has it, with
//! the label left out, and an async one on a host.

use staged_api::{Duty, LimitError};
use std::sync::{Arc, Mutex, PoisonError};
use tests_common::{TestProcessEvents, TestProcessEventsAsync};
use wire_weaver::prelude::*;
use ww_client_server::ResourceIndex;
use ww_si::Fixed;
use ww_si::prefix::{Deci, Milli};
use ww_si::units::{Second, Volt};

/// What the handlers applied, in the order they ran.
#[derive(Clone, Default)]
pub struct Applied(Arc<Mutex<Vec<String>>>);

impl Applied {
    pub fn push(&self, what: String) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(what);
    }

    /// What ran since the last call.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The handlers both servers have; `$maybe_async` is `async` for the one that awaits.
macro_rules! handlers {
    ($out:ident $(, $maybe_async:ident)?) => {
// --8<-- [start:state]
        fn staged_state(&mut self) -> &mut api_impl::StagedState {
            &mut self.staged
        }
// --8<-- [end:state]

        fn valid_indices_root_delay(&mut self) -> ValidIndices<'_> {
            ValidIndices::range_u32(0..self.legs)
        }

        fn valid_indices_root_leg(&mut self) -> ValidIndices<'_> {
            ValidIndices::range_u32(0..self.legs)
        }

        $($maybe_async)? fn set_voltage(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
            value: Fixed<Volt, Milli, u16>,
        ) -> SetResult<CommonError<'_>> {
            self.voltage = value;
            self.applied.push(format!("voltage {}", value.get()));
            Set
        }

        $($maybe_async)? fn get_voltage(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
        ) -> GetResult<Fixed<Volt, Milli, u16>, CommonError<'_>> {
            Value(self.voltage)
        }

        $($maybe_async)? fn set_limit(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
            value: Fixed<Volt, Milli, u16>,
        ) -> SetResult<wire_weaver::Error<'_, LimitError>> {
            if value < self.voltage {
                return SetError(LimitError::BelowVoltage.into());
            }
            self.limit = value;
            self.applied.push(format!("limit {}", value.get()));
            Set
        }

        $($maybe_async)? fn get_limit(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
        ) -> GetResult<Fixed<Volt, Milli, u16>, wire_weaver::Error<'_, LimitError>> {
            Value(self.limit)
        }

        $($maybe_async)? fn set_delay(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
            index_chain: [ResourceIndex; 1],
            value: Fixed<Second, Deci, u8>,
        ) -> SetResult<CommonError<'_>> {
            self.applied
                .push(format!("delay[{}] {}", index_chain[0].get().0, value.get()));
            Set
        }

        $($maybe_async)? fn changed_leg_duty(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
            index_chain: [ResourceIndex; 1],
        ) {
            let leg = index_chain[0].get().0;
            let duty = self.leg_duty[leg as usize].get();
            self.applied.push(format!("leg[{leg}].duty {duty}"));
        }

        $($maybe_async)? fn set_leg_enabled(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
            index_chain: [ResourceIndex; 1],
            value: bool,
        ) -> SetResult<CommonError<'_>> {
            self.applied
                .push(format!("leg[{}].enabled {value}", index_chain[0].get().0));
            Set
        }

        $($maybe_async)? fn get_leg_enabled(
            &mut self,
            _cx: &mut Context<'_, impl $out>,
            _index_chain: [ResourceIndex; 1],
        ) -> GetResult<bool, CommonError<'_>> {
            Unimplemented.into()
        }
    };
}

/// A leg or the fan before its first write.
const OFF: Duty = Duty::bounded(0);

/// What both servers keep, and the label of the one with a display.
macro_rules! state {
    ($($label:ident)?) => {
        pub struct Server {
            pub staged: api_impl::StagedState,
            pub applied: Applied,
            /// Legs the stage has: one can be unplugged between a write and the commit.
            pub legs: u32,
            pub voltage: Fixed<Volt, Milli, u16>,
            pub limit: Fixed<Volt, Milli, u16>,
            pub ramp: Fixed<Second, Milli, u16>,
            pub leg_duty: [Duty; LEGS as usize],
            pub fan_duty: Duty,
            $(
                pub $label: String,
                /// With one, the link keeps timed requests.
                pub clock: Option<tests_common::SharedClock>,
            )?
        }

        impl Server {
            pub fn new(applied: Applied) -> Self {
                Self {
                    staged: api_impl::StagedState::new(),
                    applied,
                    legs: LEGS,
                    voltage: Fixed::new(0),
                    limit: Fixed::new(0),
                    ramp: Fixed::new(0),
                    leg_duty: [OFF; LEGS as usize],
                    fan_duty: OFF,
                    $($label: String::new(), clock: None,)?
                }
            }
        }
    };
}

/// Legs of the stage, one more than have a shadow in [blocking].
pub const LEGS: u32 = 3;

/// As a firmware has it: no allocation, two shadows per array, no display.
pub mod blocking {
    use super::*;

    state!();

    impl Server {
        handlers!(BlockingEventOut);

        fn changed_ramp(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}

        fn changed_fan_duty(&mut self, _cx: &mut Context<'_, impl BlockingEventOut>) {}
    }

    // --8<-- [start:codegen]
    pub mod api_impl {
        wire_weaver::ww_codegen!(
            staged_api :: Staged for super::Server,
            server = true, no_alloc = true, use_async = false,
            property_model = "ramp=value_on_changed, duty=value_on_changed, _=get_set",
            omit = ["label"],
            staged_elements = 2,
            multi_req = true,
        );
    }
    // --8<-- [end:codegen]

    impl TestProcessEvents for Server {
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
}

/// On a host: async handlers, a shadow of a `String`.
pub mod hosted {
    use super::*;

    state!(label);

    impl Server {
        handlers!(EventOut, async);

        async fn changed_ramp(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

        async fn changed_fan_duty(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

        async fn changed_label(&mut self, _cx: &mut Context<'_, impl EventOut>) {
            self.applied.push(format!("label {}", self.label));
        }
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            staged_api :: Staged for super::Server,
            server = true, no_alloc = false, use_async = true,
            property_model = "ramp=value_on_changed, duty=value_on_changed, label=value_on_changed, _=get_set",
            multi_req = true,
        );
    }

    impl TestProcessEventsAsync for Server {
        type Medium = ();

        async fn process_request_from<'a>(
            &mut self,
            origin: &wire_weaver::CallContext,
            bytes: &[u8],
            scratch: &'a mut [u8],
            out: &mut impl EventOut,
            medium: (),
        ) -> Result<&'a [u8], ShrinkWrapError> {
            self.process_request_from(origin, bytes, scratch, out, medium)
                .await
        }

        fn shared_clock(&self) -> Option<tests_common::SharedClock> {
            self.clock.clone()
        }
    }
}
