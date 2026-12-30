//! An app of the C interface that several threads of a test use.

use ww_registry_c::WwApp;

/// The app of a C firmware, for its loop and its interrupt.
#[derive(Clone, Copy)]
pub struct Handle(*mut WwApp);

// SAFETY: the header allows calls for one app from several contexts
unsafe impl Send for Handle {}

impl Handle {
    /// The handle of the app that `ww_new` gave.
    pub fn new(app: *mut WwApp) -> Self {
        Self(app)
    }

    /// The app, as the C interface takes it.
    pub fn pointer(&self) -> *mut WwApp {
        self.0
    }
}
