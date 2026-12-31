//! A desk whose level waits for a commit. Each connection stages for itself, as a program that builds its backend per
//! connection does: what a link staged goes with it.

use super::*;

/// The levels the commits applied, of every connection.
pub type Applied = Arc<Mutex<Vec<u8>>>;

pub struct Desk {
    staged: api_impl::StagedState,
    applied: Applied,
    level: u8,
}

impl Desk {
    pub fn new(applied: Applied) -> Self {
        Desk {
            staged: api_impl::StagedState::new(),
            applied,
            level: 0,
        }
    }

    fn staged_state(&mut self) -> &mut api_impl::StagedState {
        &mut self.staged
    }

    async fn changed_level(&mut self, _cx: &mut Context<'_, impl EventOut>) {
        self.applied.lock().unwrap().push(self.level);
    }
}

backend_entries!(Desk, mount_backend_api::DESK_FULL_GID);

impl wire_weaver_server::Backend for Desk {}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        mount_backend_api :: Desk for super::Desk,
        server = true, no_alloc = false, use_async = true,
        property_model = "_=value_on_changed",
        introspect = "no_docs",
    );
}
