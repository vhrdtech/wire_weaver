//! What a device's event loop hands to the device's task (SRV-113), bounded: a device fills it as fast as its link
//! goes, and the task may wait meanwhile (for the device to take a request, for a program's claim).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;
use tracing::warn;
use wire_weaver_client::Overrun;
use wire_weaver_client::internal::Forwarded;

use crate::envelope::{self, Unsolicited};
use crate::tunnel::{KEPT_BYTES_MAX, QUEUE_DATA_BYTES, cost};

/// A queue from the event loop's receive task to the device's task.
pub(crate) fn queue() -> (ForwardTx, ForwardRx) {
    let (tx, rx) = mpsc::unbounded_channel();
    let queued = Arc::new(AtomicUsize::new(0));
    let tx = ForwardTx {
        tx,
        queued: queued.clone(),
        dropped: 0,
    };
    (tx, ForwardRx { rx, queued })
}

pub(crate) struct ForwardTx {
    tx: mpsc::UnboundedSender<Forwarded>,
    /// The [cost] of what is queued
    queued: Arc<AtomicUsize>,
    dropped: u64,
}

impl ForwardTx {
    /// Queues `forwarded`. Past [QUEUE_DATA_BYTES] stream data and property updates are dropped and counted, as for a
    /// client that is behind; past [KEPT_BYTES_MAX] the device sent more than it can have been asked for.
    pub(crate) fn push(&mut self, forwarded: Forwarded) -> Result<(), Overrun> {
        let cost = cost_of(&forwarded);
        let queued = self.queued.load(Ordering::Relaxed).saturating_add(cost);
        match &forwarded {
            // one for each request at most, and what waits on the request must hear it
            Forwarded::Failed { .. } => {}
            Forwarded::Event(event) if queued > QUEUE_DATA_BYTES && is_droppable(event) => {
                self.dropped += 1;
                if self.dropped.is_power_of_two() {
                    warn!(
                        "ww hub: a device is ahead of the hub, {} stream events dropped",
                        self.dropped
                    );
                }
                return Ok(());
            }
            _ if queued > KEPT_BYTES_MAX => {
                return Err(Overrun::HubFlood {
                    limit: KEPT_BYTES_MAX,
                });
            }
            _ => {}
        }
        self.queued.fetch_add(cost, Ordering::Relaxed);
        // the task is gone: so is the device soon
        _ = self.tx.send(forwarded);
        Ok(())
    }
}

pub(crate) struct ForwardRx {
    rx: mpsc::UnboundedReceiver<Forwarded>,
    queued: Arc<AtomicUsize>,
}

impl ForwardRx {
    /// The next one, `None` once the event loop is gone. Cancel-safe.
    pub(crate) async fn recv(&mut self) -> Option<Forwarded> {
        let forwarded = self.rx.recv().await?;
        Some(self.taken(forwarded))
    }

    /// The next one, if it is there already.
    pub(crate) fn try_recv(&mut self) -> Option<Forwarded> {
        let forwarded = self.rx.try_recv().ok()?;
        Some(self.taken(forwarded))
    }

    fn taken(&self, forwarded: Forwarded) -> Forwarded {
        self.queued
            .fetch_sub(cost_of(&forwarded), Ordering::Relaxed);
        forwarded
    }
}

fn cost_of(forwarded: &Forwarded) -> usize {
    match forwarded {
        Forwarded::Reply { event, .. } | Forwarded::Event(event) => cost(event),
        Forwarded::Loopback(payload) => cost(payload),
        Forwarded::Failed { .. } => cost(&[]),
    }
}

/// Stream data and property updates; not introspection data, which comes at the root path and can't miss a part.
fn is_droppable(event: &[u8]) -> bool {
    match envelope::classify_event(event) {
        Unsolicited::Data(path) => !path.is_empty(),
        Unsolicited::PropertyUpdate(_) => true,
        Unsolicited::Sideband { .. } | Unsolicited::Other => false,
    }
}

/// The events of an introspection answer so far, each after its seq: [KEPT_BYTES_MAX] at most, which holds the
/// largest bundle a device may have, in events of 640 bytes or more.
#[derive(Default)]
pub(crate) struct Fetched {
    events: Vec<Vec<u8>>,
    /// The [cost] of `events`
    bytes: usize,
}

impl Fetched {
    pub(crate) fn push(&mut self, event: &[u8]) -> Result<(), Overrun> {
        self.bytes += cost(event);
        if self.bytes > KEPT_BYTES_MAX {
            return Err(Overrun::StreamFlood {
                path: vec![],
                limit: KEPT_BYTES_MAX,
            });
        }
        self.events.push(event.to_vec());
        Ok(())
    }

    pub(crate) fn into_events(self) -> Vec<Vec<u8>> {
        self.events
    }
}
