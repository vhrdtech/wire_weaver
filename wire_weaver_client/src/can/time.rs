//! The host as the time master of its bus (CBUS-5): [BusTime] sends `TimeSync` frames with the host's UTC, as long as no
//! node has a better clock, and the nodes follow it without a connection to any of them. The rules are
//! `ww_chorus::time`'s.
//!
//! It needs an interface that tells when a frame it sent started on the wire ([CanInterface::stamps_tx]). A host whose
//! interface doesn't leaves the job to the nodes: the one a host steers over its own link has the time too.

use std::sync::{Arc, Mutex};

use tokio::time::Instant;
use tracing::{debug, trace};
use wire_weaver::Priority;
use wire_weaver::shrink_wrap::UNib32;
use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::ChorusMessage;
use ww_chorus::time::{PERIOD, TimeMaster};
use ww_chorus::ww_chorus_api::{NodeId, TimeQuality};
use ww_si::Millis;
use ww_si::origins::DeviceMicros;

#[cfg(doc)]
use super::CanInterface;
use super::{ALL, CanBus, ChorusPort, ChorusRecvError, SourceId};

/// Room for a sync, one classic frame.
const SYNC_MAX: usize = 8;

/// The host's part in the time of a bus, see the [module docs](self). Dropping it stops its task, and a standby takes
/// over after 3 s.
pub struct BusTime {
    master: Arc<Mutex<TimeMaster>>,
    task: tokio::task::AbortHandle,
}

impl Drop for BusTime {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl BusTime {
    /// Starts on `bus`, on the current tokio runtime: the host is a standby first, and the master after 3 to 4.3 s
    /// without one, or at once when its clock is better than the master's. A sync goes out each [PERIOD].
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
        Self::start_with(bus, PERIOD)
    }

    /// [BusTime::start] with another time between two syncs, 100 ms to 1 s.
    ///
    /// # Errors
    ///
    /// As [BusTime::start].
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime.
    pub fn start_with(bus: &CanBus, period: Millis<u16>) -> Result<BusTime, String> {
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
        let master = Arc::new(Mutex::new(TimeMaster::new(period)));
        let task = tokio::spawn(run(bus.chorus(), master.clone())).abort_handle();
        Ok(BusTime { master, task })
    }

    /// Whether the host sends the bus's time now.
    pub fn is_master(&self) -> bool {
        self.master.lock().expect("not poisoned").is_master()
    }

    /// The node that sends it, and how good its clock is; `None` while the host does or nobody is heard.
    pub fn master(&self) -> Option<(NodeId, TimeQuality)> {
        self.master.lock().expect("not poisoned").heard()
    }
}

/// The task: other masters' syncs in, the host's out.
async fn run(mut port: ChorusPort, master: Arc<Mutex<TimeMaster>>) {
    let bus = port.bus().clone();
    let own = Some(NodeId(UNib32(u32::from(bus.own().get()))));
    let quality = Some(TimeQuality::HOST);
    let start = Instant::now();
    let now = || {
        let passed = start.elapsed().as_micros();
        DeviceMicros::from_raw(u64::try_from(passed).expect("585 000 years"))
    };
    loop {
        let (sync, wake_at) = {
            let mut master = master.lock().expect("not poisoned");
            while let Some(stamp) = bus.shared.control.take_tx_stamp() {
                master.started(stamp.mark, stamp.started);
            }
            let sync = master.poll(now(), own, quality);
            (sync, master.poll_at(now(), own))
        };
        if let Some(sync) = sync {
            let mark = sync.seq.get().value();
            let mut buf = [0u8; SYNC_MAX];
            let message = ChorusMessage::TimeSync(sync);
            let bytes = message.to_ww_bytes(&mut buf).expect("8 bytes");
            if let Err(e) = port.send_marked(ALL, Priority::HIGHEST, bytes, mark).await {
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
                if let SourceId::Node(from) = message.source
                    && let Ok(ChorusMessage::TimeSync(sync)) =
                        ChorusMessage::from_ww_bytes(&message.bytes)
                {
                    let from = NodeId(UNib32(u32::from(from.get())));
                    let mut master = master.lock().expect("not poisoned");
                    master.receive(now(), own, quality, from, &sync);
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
