//! The host as the time leader of its bus (CBUS-5): [BusTime] sends `TimeSync` frames with the host's UTC, as long as no
//! node has a better clock, and the nodes follow it without a connection to any of them. The rules are
//! `ww_chorus::time`'s.
//!
//! It needs an interface that tells when a frame it sent started on the wire ([CanInterface::stamps_tx]). A host whose
//! interface doesn't leaves the job to the nodes: the one a host steers over its own link has the time too.

use std::sync::{Arc, Mutex};

use tokio::time::Instant;
use tracing::{debug, trace};
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::ChorusMessage;
use ww_chorus::time::{Candidate, PERIOD, SYNC_PRIORITY, TimeLeader};
use ww_chorus::ww_chorus_api::{NodeId, TimeQuality};
use ww_si::Millis;
use ww_si::origins::DeviceMicros;

pub use ww_chorus::time::Leadership;

#[cfg(doc)]
use super::CanInterface;
use super::presence::LeadsTime;
use super::{ALL, CanBus, ChorusPort, ChorusRecvError, SourceId};

/// Room for a sync, one classic frame.
const SYNC_MAX: usize = 8;

/// How a host takes part in the time of a bus.
#[derive(Copy, Clone, Debug)]
pub struct BusTimeConfig {
    period: Millis<u16>,
    leadership: Leadership,
}

impl BusTimeConfig {
    /// A sync each [PERIOD], and [Leadership::Auto].
    pub const fn new() -> Self {
        BusTimeConfig {
            period: PERIOD,
            leadership: Leadership::Auto,
        }
    }

    /// The time between two syncs, 100 ms to 1 s.
    #[must_use]
    pub const fn period(mut self, period: Millis<u16>) -> Self {
        self.period = period;
        self
    }

    /// Whether the host may be the time leader. [Leadership::Explicit] puts it before a node on a sync line.
    #[must_use]
    pub const fn leadership(mut self, leadership: Leadership) -> Self {
        self.leadership = leadership;
        self
    }
}

impl Default for BusTimeConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// The host's part in the time of a bus, see the [module docs](self). Dropping it stops its task, and a standby takes
/// over within [TAKEOVER](ww_chorus::time::TAKEOVER).
pub struct BusTime {
    leader: Arc<Mutex<TimeLeader>>,
    task: tokio::task::AbortHandle,
}

impl Drop for BusTime {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl BusTime {
    /// Starts on `bus`, on the current tokio runtime: the host is a standby first, and the leader after 3.2 s
    /// without one, or once its clock was better than the leader's for [HOLD](ww_chorus::time::HOLD).
    ///
    /// # Errors
    ///
    /// The bus's interface doesn't tell when a frame started on the wire, or the bus goes through the ww hub, which
    /// gives it the time itself while a program is its host.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub fn start(bus: &CanBus) -> Result<BusTime, String> {
        Self::start_with(bus, BusTimeConfig::new())
    }

    /// [BusTime::start] with a [BusTimeConfig].
    ///
    /// # Errors
    ///
    /// As [BusTime::start].
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub fn start_with(bus: &CanBus, config: BusTimeConfig) -> Result<BusTime, String> {
        if !bus.shared.has_interface() {
            return Err(format!(
                "CAN bus {} is shared through the ww hub, which gives it its time",
                bus.name()
            ));
        }
        if !bus.shared.control.stamps_tx() {
            return Err(format!(
                "the interface of CAN bus {} doesn't tell when a frame started, so the host can't give the bus its time",
                bus.name()
            ));
        }
        let leader = Arc::new(Mutex::new(TimeLeader::new(config.period)));
        let quality = config.leadership.quality(TimeQuality::HOST);
        let task = tokio::spawn(run(bus.chorus(), leader.clone(), quality)).abort_handle();
        Ok(BusTime { leader, task })
    }

    /// Whether the host sends the bus's time now.
    pub fn is_leader(&self) -> bool {
        self.leader.lock().expect("not poisoned").is_leader()
    }

    /// The node that sends it, and how good its clock is; `None` while the host does or nobody is heard.
    pub fn leader(&self) -> Option<(NodeId, TimeQuality)> {
        self.leader.lock().expect("not poisoned").heard()
    }
}

/// The task: other leaders' syncs in, the host's out.
async fn run(mut port: ChorusPort, leader: Arc<Mutex<TimeLeader>>, quality: Option<TimeQuality>) {
    let bus = port.bus().clone();
    // it sends no heartbeat: of two leaders as good, a board stays. The host's node id can change
    let own = || {
        Some(Candidate {
            node: NodeId(UNib32(u32::from(bus.own().get()))),
            uid_hash: None,
        })
    };
    let leads = LeadsTime::new(bus.clone());
    let start = Instant::now();
    let now = || {
        let passed = start.elapsed().as_micros();
        DeviceMicros::from_raw(u64::try_from(passed).expect("585 000 years"))
    };
    loop {
        let (sync, wake_at) = {
            let mut leader = leader.lock().expect("not poisoned");
            while let Some(stamp) = bus.shared.control.take_tx_stamp() {
                leader.started(stamp.mark, stamp.started);
            }
            let sync = leader.poll(now(), own(), quality);
            leads.tell(leader.is_leader());
            (sync, leader.poll_at(now()))
        };
        if let Some(sync) = sync {
            let mark = sync.seq.get().value();
            let mut buf = [0u8; SYNC_MAX];
            let message = ChorusMessage::TimeSync(sync);
            let bytes = message.to_ww_bytes(&mut buf).expect("8 bytes");
            if let Err(e) = port.send_marked(ALL, SYNC_PRIORITY, bytes, mark).await {
                debug!("CAN bus time stopped: {e}");
                return;
            }
        }
        let wake_at = start + std::time::Duration::from_micros(wake_at.raw());
        let message = tokio::select! {
            message = port.recv() => message,
            () = tokio::time::sleep_until(wake_at) => continue,
        };
        match message {
            Ok(message) => {
                let SourceId::Node(from) = message.source else {
                    continue;
                };
                let from = NodeId(UNib32(u32::from(from.get())));
                let mut leader = leader.lock().expect("not poisoned");
                match ChorusMessage::from_ww_bytes(&message.bytes) {
                    Ok(ChorusMessage::TimeSync(sync)) => {
                        leader.receive(now(), own(), quality, from, &sync);
                    }
                    Ok(ChorusMessage::Heartbeat(heartbeat)) => {
                        leader.heartbeat(from, heartbeat.uid_hash);
                    }
                    _ => {}
                }
            }
            Err(ChorusRecvError::Missed(missed)) => trace!("CAN bus time missed {missed} messages"),
            Err(ChorusRecvError::Closed(reason)) => {
                debug!("CAN bus time stopped: {reason}");
                return;
            }
        }
    }
}
