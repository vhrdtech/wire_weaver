//! The streams and sinks of a connection that wait for a resume, those of its mount views included.

use crate::event_loop::commander::{SinkRegistry, StreamRegistry};
use crate::locked::Locked;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// One API's streams and sinks: the device's own, or that of a mount view.
type Registries = (Weak<StreamsOf>, Weak<SinksOf>);
type StreamsOf = Mutex<Vec<Weak<crate::client::positioned::Shared>>>;
type SinksOf = Mutex<Vec<Weak<crate::client::sink::SinkLink>>>;

/// What a connection does with streams whose reopen lost the link, shared by its Commander, the clones and the views.
#[derive(Clone, Default)]
pub(crate) struct Kept {
    supervised: Arc<AtomicBool>,
    views: Arc<Mutex<Vec<Registries>>>,
}

impl Kept {
    /// From now on the connection's keeper ends what waits for a resume once no reconnect comes.
    pub(crate) fn supervise(&self) {
        self.supervised.store(true, Ordering::SeqCst);
    }

    /// Whether what lost the link waits: the keeper resumes it with the next link, or ends it. Without one it ends.
    pub(crate) fn waits(&self) -> bool {
        self.supervised.load(Ordering::SeqCst)
    }

    /// The streams and sinks of one more mount view, until the view is gone.
    pub(crate) fn add_view(&self, streams: &StreamRegistry, sinks: &SinkRegistry) {
        let mut views = self.views.locked();
        views.retain(|(streams, _)| streams.strong_count() > 0);
        views.push((Arc::downgrade(streams), Arc::downgrade(sinks)));
    }

    /// The streams and sinks of the views there are.
    pub(crate) fn of_views(&self) -> Vec<(StreamRegistry, SinkRegistry)> {
        let views = self.views.locked();
        let of_view = |(streams, sinks): &Registries| Some((streams.upgrade()?, sinks.upgrade()?));
        views.iter().filter_map(of_view).collect()
    }
}
