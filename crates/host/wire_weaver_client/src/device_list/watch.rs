//! The list's changes as they come (CLT-96): a task looks again on every trigger and publishes the list when it
//! differs; the [DeviceWatch] turns lists into changes.

use std::collections::VecDeque;
use std::sync::Arc;

use tokio::sync::{Notify, watch};
use tracing::debug;

use super::sources::{self, HubFeed};
use super::{DeviceList, ListError, ListedDevice, merge};

/// One change of the list, see [DeviceWatch::next].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum DeviceChange {
    /// A device that wasn't on the list.
    Added(ListedDevice),
    /// A device on the list changed its state, reach or what is known of it: the entry now.
    Changed(ListedDevice),
    /// A device left the list: its last entry.
    Removed(ListedDevice),
}

impl DeviceChange {
    /// The device it is about.
    pub fn device(&self) -> &ListedDevice {
        match self {
            DeviceChange::Added(d) | DeviceChange::Changed(d) | DeviceChange::Removed(d) => d,
        }
    }
}

/// A list kept current, see [DeviceList::watch]. Its task stops when it is dropped.
pub struct DeviceWatch {
    lists: watch::Receiver<Arc<Vec<ListedDevice>>>,
    known: Vec<ListedDevice>,
    pending: VecDeque<DeviceChange>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl DeviceWatch {
    /// The list after the changes [Self::next] gave so far, sorted by key.
    pub fn devices(&self) -> &[ListedDevice] {
        &self.known
    }

    /// The next change, waiting for one. `None` only when the watch's task ended, which it doesn't by itself.
    pub async fn next(&mut self) -> Option<DeviceChange> {
        loop {
            if let Some(change) = self.pending.pop_front() {
                apply(&mut self.known, &change);
                return Some(change);
            }
            self.lists.changed().await.ok()?;
            let now = self.lists.borrow_and_update().clone();
            self.pending = diff(&self.known, &now);
        }
    }
}

/// `known` with `change` applied, sorted by key.
fn apply(known: &mut Vec<ListedDevice>, change: &DeviceChange) {
    let key = &change.device().key;
    let at = known.binary_search_by(|d| d.key.cmp(key));
    match (change, at) {
        (DeviceChange::Added(d) | DeviceChange::Changed(d), Ok(i)) => known[i] = d.clone(),
        (DeviceChange::Added(d) | DeviceChange::Changed(d), Err(i)) => known.insert(i, d.clone()),
        (DeviceChange::Removed(_), Ok(i)) => {
            known.remove(i);
        }
        (DeviceChange::Removed(_), Err(_)) => {}
    }
}

/// What turns `old` into `new`: removals first, then additions and changes, each by key.
fn diff(old: &[ListedDevice], new: &[ListedDevice]) -> VecDeque<DeviceChange> {
    let mut changes: VecDeque<DeviceChange> = old
        .iter()
        .filter(|o| !new.iter().any(|n| n.key == o.key))
        .map(|o| DeviceChange::Removed(o.clone()))
        .collect();
    for n in new {
        match old.iter().find(|o| o.key == n.key) {
            None => changes.push_back(DeviceChange::Added(n.clone())),
            Some(o) if o != n => changes.push_back(DeviceChange::Changed(n.clone())),
            Some(_) => {}
        }
    }
    changes
}

pub(super) async fn start(list: DeviceList) -> Result<DeviceWatch, ListError> {
    let mut feed = match sources::connect_hub(&list).await {
        Some(hub) => HubFeed::subscribe(hub).await,
        None => None,
    };
    let first = look(&list, &mut feed).await?;
    let (tx, lists) = watch::channel(Arc::new(first.clone()));
    let task = tokio::spawn(run(list, tx, feed));
    Ok(DeviceWatch {
        lists,
        known: first,
        pending: VecDeque::new(),
        task,
    })
}

/// The list now; a hub that doesn't answer is dropped from `feed`.
async fn look(
    list: &DeviceList,
    feed: &mut Option<HubFeed>,
) -> Result<Vec<ListedDevice>, ListError> {
    let hub = match feed {
        Some(f) => sources::hub_entries(f.hub(), list.hub_timeout).await,
        None => None,
    };
    if hub.is_none() {
        *feed = None;
    }
    let direct = sources::direct(list).await?;
    Ok(merge::merge(hub, direct))
}

async fn run(
    list: DeviceList,
    tx: watch::Sender<Arc<Vec<ListedDevice>>>,
    mut feed: Option<HubFeed>,
) {
    let mut triggers = Triggers::new(&list);
    let mut rescan = tokio::time::interval(list.rescan);
    rescan.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    rescan.tick().await;
    loop {
        tokio::select! {
            () = tx.closed() => return,
            _ = rescan.tick() => {}
            () = triggers.next(&list) => {}
            go_on = hub_changed(&mut feed) => {
                if !go_on {
                    feed = None;
                }
            }
        }
        if feed.is_none()
            && let Some(hub) = sources::connect_hub(&list).await
        {
            feed = HubFeed::subscribe(hub).await;
        }
        match look(&list, &mut feed).await {
            Ok(now) => {
                tx.send_if_modified(|current| {
                    let modified = **current != now;
                    if modified {
                        *current = Arc::new(now);
                    }
                    modified
                });
            }
            Err(e) => debug!("device list: {e:#}, looking again later"),
        }
    }
}

async fn hub_changed(feed: &mut Option<HubFeed>) -> bool {
    match feed {
        Some(f) => f.changed().await,
        None => std::future::pending().await,
    }
}

/// What tells when to look again, besides the hub and the rescan.
struct Triggers {
    #[cfg(feature = "usb")]
    hotplug: Option<nusb::hotplug::HotplugWatch>,
    #[cfg(feature = "in_process")]
    in_process: Option<watch::Receiver<u64>>,
    lan: Arc<Notify>,
}

impl Triggers {
    #[cfg_attr(
        not(any(feature = "usb", feature = "in_process", feature = "dns_sd")),
        expect(unused_variables, reason = "no source with events of its own is built")
    )]
    fn new(list: &DeviceList) -> Self {
        let lan = Arc::new(Notify::new());
        #[cfg(feature = "dns_sd")]
        if let Some(discovery) = &list.lan {
            let weak = Arc::downgrade(&lan);
            // a dropped watch leaves a callback that does nothing
            if !discovery.on_change(move || {
                if let Some(lan) = weak.upgrade() {
                    lan.notify_one();
                }
            }) {
                debug!("device list: the LAN discovery takes no more callbacks, rescanning only");
            }
        }
        Triggers {
            #[cfg(feature = "usb")]
            hotplug: if list.usb == super::UsbSource::Off {
                None
            } else {
                nusb::watch_devices()
                    .inspect_err(|e| debug!("device list: no hotplug events ({e}), rescanning"))
                    .ok()
            },
            #[cfg(feature = "in_process")]
            in_process: list.in_process.then(crate::in_process::changes),
            lan,
        }
    }

    /// Returns when one of them fired, after [DeviceList::hotplug_settle] for a USB hotplug event.
    async fn next(&mut self, list: &DeviceList) {
        #[cfg(feature = "usb")]
        let hotplug = async {
            use futures_lite::StreamExt;
            match self.hotplug.as_mut() {
                Some(h) => match h.next().await {
                    // a plug comes with several events, and the device needs a moment to enumerate
                    Some(_) => tokio::time::sleep(list.hotplug_settle).await,
                    None => {
                        self.hotplug = None;
                        std::future::pending::<()>().await;
                    }
                },
                None => std::future::pending().await,
            }
        };
        #[cfg(not(feature = "usb"))]
        let hotplug = {
            let _ = list;
            std::future::pending::<()>()
        };
        #[cfg(feature = "in_process")]
        let in_process = async {
            match self.in_process.as_mut() {
                Some(rx) => {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
                None => std::future::pending().await,
            }
        };
        #[cfg(not(feature = "in_process"))]
        let in_process = std::future::pending::<()>();
        tokio::select! {
            () = hotplug => {}
            () = in_process => {}
            () = self.lan.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeviceInfo;
    use crate::device_list::{DeviceState, Reach, Transport};

    fn device(key: &str, state: DeviceState) -> ListedDevice {
        ListedDevice {
            key: key.to_owned(),
            transport: Transport::of_key(key),
            reach: Reach::Direct,
            state,
            tunnels: 0,
            info: DeviceInfo {
                location: key.to_owned(),
                manufacturer: String::new(),
                product: String::new(),
                serials: Vec::new(),
                user_label: String::new(),
                api: None,
                usb: None,
            },
            urls: Vec::new(),
        }
    }

    /// The changes between two lists, applied one by one, give the second list.
    #[test]
    fn changes_turn_one_list_into_the_other() {
        let old = vec![
            device("inproc:a", DeviceState::Present),
            device("inproc:b", DeviceState::Present),
            device("inproc:c", DeviceState::Present),
        ];
        let new = vec![
            device("inproc:a", DeviceState::Present),
            device("inproc:b", DeviceState::Open),
            device("inproc:d", DeviceState::Present),
        ];
        let changes = diff(&old, &new);
        assert_eq!(
            changes,
            [
                DeviceChange::Removed(old[2].clone()),
                DeviceChange::Changed(new[1].clone()),
                DeviceChange::Added(new[2].clone()),
            ]
        );
        let mut known = old;
        for c in &changes {
            apply(&mut known, c);
        }
        assert_eq!(known, new);
    }
}
