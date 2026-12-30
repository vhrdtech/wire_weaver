//! A module with a level that programs hold (SRV-118): the bench of `lifecycle_api`. The device answers holds in its
//! link, which knows nothing of the levels in a module, so it takes none for them (SRV-119).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use ww_client_server::{Request, RequestKind};
use ww_device::mount::flat::Introspections;
use ww_device::mount::{Module, ModuleError, Outbox};

mod model {
    wire_weaver::ww_codegen!(lifecycle_api::Bench, bundle = "no_docs");
}

/// Hands out its model and refuses the rest.
#[derive(Default)]
pub struct HeldModule {
    /// Requests that reached it for anything but its model.
    pub others: Arc<AtomicU32>,
    introspections: Introspections,
}

impl Module for HeldModule {
    fn model(&self) -> &[u8] {
        &model::BENCH_BUNDLE
    }

    fn process<'r>(
        &mut self,
        request: &[u8],
        events: &mut Outbox<'_>,
        _reply: &'r mut [u8],
    ) -> Result<&'r [u8], ModuleError> {
        let request = Request::from_ww_bytes(request).map_err(|_| ModuleError::Fault)?;
        if !matches!(request.kind, RequestKind::Introspect) {
            self.others.fetch_add(1, Ordering::SeqCst);
            return Err(ModuleError::Fault);
        }
        self.introspections.add(request.seq.0);
        self.introspections.send(&model::BENCH_BUNDLE, events);
        Ok(&[])
    }

    fn poll(&mut self, events: &mut Outbox<'_>) -> Result<(), ModuleError> {
        self.introspections.send(&model::BENCH_BUNDLE, events);
        Ok(())
    }
}
