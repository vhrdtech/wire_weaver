//! The way from a device's event loop to the clients without the device's task: whose an answer is stands in its tag,
//! and the [Router] puts it into that client's queue.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use wire_weaver::shrink_wrap::UNib32;
use wire_weaver_client::Overrun;
use wire_weaver_client::internal::{ForwardSink, Forwarded};
use ww_device::ww_link::Kind;

use crate::envelope;
use crate::forwards::{self, ForwardRx, ForwardTx};
use crate::locked::Locked;
use crate::tunnel::TunnelQueue;

/// Tags of plain requests carry whose they are: this bit, the tunnel (31 bits) and the client's seq. Their answers go
/// from the event loop's receive task straight into the client's queue ([Router]), no task in between.
pub(super) const DIRECT: u64 = 1 << 63;

pub(super) fn direct_tag(tunnel: u32, seq: u32) -> u64 {
    DIRECT | (u64::from(tunnel & 0x7FFF_FFFF) << 32) | u64::from(seq)
}

/// The tags of a client's own requests: seq 0 for the ones without an answer, and for introspection of a mount slot,
/// whose data the client takes without a seq.
pub(super) fn direct_tags(tunnel: u32) -> std::ops::RangeInclusive<u64> {
    direct_tag(tunnel, 0)..=direct_tag(tunnel, u32::MAX)
}

/// What [Router] needs to put answers into the clients' queues on its own: a copy of the device's tunnels.
#[derive(Default)]
pub(super) struct Routes {
    pub(super) tunnels: Mutex<BTreeMap<u32, Arc<TunnelQueue>>>,
    /// The client whose loopback messages went out last, 0 for none
    pub(super) loopback_owner: std::sync::atomic::AtomicU32,
    /// Echoes that client asked for and didn't get yet: the device's others go nowhere (SRV-113)
    pub(super) loopback_owed: std::sync::atomic::AtomicU64,
    /// The device went past a bound: the tunnels hear it as the reason
    pub(super) overrun: std::sync::atomic::AtomicBool,
    /// The device's capture (SRV-64): told which client each forwarded request is, as it goes out
    pub(super) capture: std::sync::RwLock<Option<Arc<dyn crate::HostCapture>>>,
    /// While captured: the client and seq of requests forwarded with a counted tag (stream opens, introspection),
    /// until they go out
    pub(super) tagged: Mutex<HashMap<u64, (u32, u32)>>,
}

impl Routes {
    pub(super) fn queue(&self, tunnel: u32) -> Option<Arc<TunnelQueue>> {
        self.tunnels.locked().get(&tunnel).cloned()
    }

    /// Client `id` asks the device for `repeat` echoes, in place of whoever asked before.
    pub(super) fn loopback_asked(&self, id: u32, repeat: u32) {
        if self.loopback_owner.swap(id, Ordering::Relaxed) != id {
            self.loopback_owed.store(0, Ordering::Relaxed);
        }
        self.loopback_owed
            .fetch_add(u64::from(repeat), Ordering::Relaxed);
    }

    /// The queue the next echo of the device goes to, if a client waits for one.
    pub(super) fn loopback_queue(&self) -> Option<Arc<TunnelQueue>> {
        self.loopback_owed
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |owed| {
                owed.checked_sub(1)
            })
            .ok()?;
        self.queue(self.loopback_owner.load(Ordering::Relaxed))
    }

    pub(super) fn tagged(&self) -> std::sync::MutexGuard<'_, HashMap<u64, (u32, u32)>> {
        self.tagged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Whether `capture` is the device's capture now: a word about another one (ended since, or replaced) changes
/// nothing.
pub(crate) fn is_current(
    current: &Option<Arc<dyn crate::HostCapture>>,
    capture: &Arc<dyn crate::HostCapture>,
) -> bool {
    current.as_ref().is_some_and(|c| Arc::ptr_eq(c, capture))
}

/// The device's event loop forwards here, on its receive task: answers to plain requests and loopback echoes go
/// into the client's queue right away, the rest (answers the hub looks at, stream data, property updates) to the
/// device's task. Dropped with the event loop, which ends the task's channel: the device is gone.
pub(super) struct Router {
    routes: Arc<Routes>,
    task: ForwardTx,
}

impl ForwardSink for Router {
    fn sent(&mut self, tag: u64, seq: wire_weaver_client::SeqTy) {
        let capture = self
            .routes
            .capture
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(capture) = capture.as_ref() else {
            return;
        };
        let (client, client_seq) = match tag & DIRECT != 0 {
            true => (((tag >> 32) as u32) & 0x7FFF_FFFF, tag as u32),
            false => match self.routes.tagged().remove(&tag) {
                Some(owner) => owner,
                None => return,
            },
        };
        let map = ww_tap::ClientMap {
            client: UNib32(client),
            client_seq: UNib32(client_seq),
            device_seq: UNib32(seq),
        };
        // on the device's event loop: a host that panics loses this map, never the device
        let _ = crate::captures::host("client_map", || capture.client_map(map));
    }

    fn overrun(&mut self, _: &Overrun) {
        self.routes.overrun.store(true, Ordering::Relaxed);
    }

    fn forward(&mut self, forwarded: Forwarded) -> Result<(), Overrun> {
        match forwarded {
            Forwarded::Reply { tag, event, .. } if tag & DIRECT != 0 => {
                let (tunnel, seq) = (((tag >> 32) as u32) & 0x7FFF_FFFF, tag as u32);
                // a client that gave no seq expects no refusal: it would read as an event of nobody's request
                let is_expected = seq != 0 || envelope::is_ok(&event);
                if is_expected
                    && let Some(queue) = self.routes.queue(tunnel)
                    && let Some((_, rest)) = envelope::split_seq(&event)
                {
                    queue.push(Kind::Data2, envelope::with_seq(seq, rest));
                }
            }
            // the client times out on its own
            Forwarded::Failed { tag, .. } if tag & DIRECT != 0 => {}
            Forwarded::Loopback(payload) => {
                if let Some(queue) = self.routes.loopback_queue() {
                    queue.push(Kind::DeviceLoopback, payload);
                }
            }
            other => return self.task.push(other),
        }
        Ok(())
    }
}

/// The [Router] for a device's event loop, the tunnels it routes to, and what it passes to the device's task.
pub(super) fn wiring() -> (Router, Arc<Routes>, ForwardRx) {
    let (sink_tx, sink) = forwards::queue();
    let routes = Arc::new(Routes::default());
    let router = Router {
        routes: routes.clone(),
        task: sink_tx,
    };
    (router, routes, sink)
}
