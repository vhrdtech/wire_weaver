//! Which API of the device its requests are built for, across a reconnect (CLT-81).
//!
//! The ids in a request name resources of one API: that of the facts it was built from. A device that comes back with
//! other firmware may have another resource at the same ids. Two places keep such a request from it:
//!
//! - the event loop, from link setup with a device of another API hash until the facts of that API are published
//!   ([ApiGate::publish]): requests wait there, except the one that asks for the API. Each is checked before it goes;
//! - the sender ([ApiGate::send]), for a request built or prepared before that and sent after it.
//!
//! No request passes between the two: the new facts and the command that tells the event loop of them are put in place
//! under one lock, which every sender takes to compare its facts and to queue its request.

use crate::Error;
use crate::client::mount_tags::to_slot;
use crate::compat::{ApiCompat, ApiMatch};
use crate::event_loop::command::Command;
use crate::event_loop::commander::{DeviceFacts, check_resource, kept_resource_holds, level_holds};
use crate::locked::{Locked, RwLocked};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::mpsc;
use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use ww_client_server::{PathKind, Request, RequestKind, ResourceIndex};
use ww_snapshots::Resolver;
use ww_version::ApiHashOwned;

/// Comparisons of two device APIs kept; one past it is made again when it is needed.
const COMPARED_MAX: usize = 8;

/// The device's API now, for the requests of one connection.
pub(crate) struct ApiGate {
    /// `None` until something is known of the device.
    now: RwLock<Option<Arc<DeviceFacts>>>,
    compared: Mutex<VecDeque<Compared>>,
    resolver: &'static Resolver,
}

/// The API `before` against the API `now`.
struct Compared {
    before: ApiHashOwned,
    now: ApiHashOwned,
    compat: Arc<ApiCompat>,
}

fn hash_of(facts: &DeviceFacts) -> &ApiHashOwned {
    &facts.connected_device.user_api_hash.no_docs
}

impl ApiGate {
    pub(crate) fn new(resolver: &'static Resolver) -> Arc<Self> {
        Arc::new(ApiGate {
            now: RwLock::default(),
            compared: Mutex::default(),
            resolver,
        })
    }

    /// What is known of the device now.
    pub(crate) fn now(&self) -> Option<Arc<DeviceFacts>> {
        self.now.read_locked().clone()
    }

    /// What was known until now, when a device with the API `hash` has another API; `None` when it has the same one, or
    /// nothing was known.
    pub(crate) fn before(&self, hash: &ApiHashOwned) -> Option<Arc<DeviceFacts>> {
        self.now().filter(|now| hash_of(now) != hash)
    }

    /// Replaces what is known of the device, and queues `announcement` at the same moment: what the event loop takes
    /// before it was built for the API before, or for one that was compared with it.
    pub(crate) fn publish(
        &self,
        facts: Arc<DeviceFacts>,
        announcement: Option<(mpsc::Permit<'_, Command>, Command)>,
    ) {
        let mut now = self.now.write_locked();
        *now = Some(facts);
        if let Some((permit, command)) = announcement {
            permit.send(command);
        }
    }

    /// Queues `command`, whose request was built for the API of `built_for`, unless the device has another API by now
    /// where the request's resource doesn't hold. Who waits for the answer of a refused one gets the error as the
    /// answer; it is returned where nobody does.
    pub(crate) fn send(
        &self,
        built_for: &Arc<DeviceFacts>,
        permit: mpsc::Permit<'_, Command>,
        command: Command,
    ) -> Result<(), Error> {
        loop {
            let checked = self.now();
            if let (Some(now), Some(request)) = (&checked, command.request())
                && let Err(e) = self.check(built_for, now, request)
            {
                return command.refuse(e);
            }
            let now = self.now.read_locked();
            // compared without the lock, as it may read snapshots
            if now.as_ref().map(Arc::as_ptr) == checked.as_ref().map(Arc::as_ptr) {
                permit.send(command);
                return Ok(());
            }
        }
    }

    /// Whether `request`, built for the API of `before`, reaches the resource it was built for on the device `now`
    /// describes.
    pub(crate) fn check(
        &self,
        before: &DeviceFacts,
        now: &DeviceFacts,
        request: &[u8],
    ) -> Result<(), Error> {
        if hash_of(before) == hash_of(now) {
            return Ok(());
        }
        let request = Request::from_ww_bytes(request)?;
        let PathKind::Absolute { path } = &request.path_kind else {
            // the device finds the trait itself (API-20)
            return Ok(());
        };
        let path = path.iter().collect::<Result<Vec<_>, _>>()?;
        let is_observe = matches!(request.kind.innermost()?, RequestKind::Observe { .. });
        if path.is_empty() && !is_observe {
            // of the whole device: its introspection data, a commit, a hold
            return Ok(());
        }
        let (old, new) = (&before.connected_device, &now.connected_device);
        if let (Some(old_wire), Some(new_wire)) = (old.user_api_wire, new.user_api_wire)
            && !old_wire.same_line(&new_wire)
        {
            return Err(Error::ReconnectedOnAnotherLine {
                device: Box::new(new.user_api_version.clone()),
                old_wire,
                new_wire,
            });
        }
        check_resource(now, &path)?;
        if !before.learned {
            // built from the client's own API, no device was known
            return Ok(());
        }
        let holds = match self.compare(before, now) {
            Some(devices) => holds_on(before, now, &devices, &path, is_observe),
            None => holds_unknown(now),
        };
        holds.map_err(|reason| Error::IncompatibleResource {
            resource: format!("{path:?}"),
            device: Box::new(new.user_api_version.clone()),
            reason,
        })
    }

    /// The device's API of `before` against that of `now`, `None` when one of them is unknown. May read snapshots.
    pub(crate) fn compare(
        &self,
        before: &DeviceFacts,
        now: &DeviceFacts,
    ) -> Option<Arc<ApiCompat>> {
        let is_it = |c: &&Compared| c.before == *hash_of(before) && c.now == *hash_of(now);
        if let Some(known) = self.compared.locked().iter().find(is_it) {
            return Some(known.compat.clone());
        }
        let compat = match (&before.device_introspect, &now.device_introspect) {
            (Some(before), Some(now)) => Some(Arc::new(ApiCompat::new(
                &before.api_bundle,
                &now.api_bundle,
                self.resolver,
            ))),
            _ => None,
        };
        // the data of an API may still come: only a comparison made is kept
        if let Some(compat) = &compat {
            let mut compared = self.compared.locked();
            if compared.len() == COMPARED_MAX {
                compared.pop_front();
            }
            compared.push_back(Compared {
                before: hash_of(before).clone(),
                now: hash_of(now).clone(),
                compat: compat.clone(),
            });
        }
        compat
    }
}

/// Whether the resource at `path` of the device `before` holds on the device `now`, by their comparison `devices`. The
/// API of a mount slot isn't the device's: up to the slot counts here, the slot's tag covers the rest (SRV-129).
fn holds_on(
    before: &DeviceFacts,
    now: &DeviceFacts,
    devices: &ApiCompat,
    path: &[ResourceIndex],
    is_observe: bool,
) -> Result<(), String> {
    let path = match &before.device_introspect {
        Some(before) => to_slot(&before.api_bundle, path),
        None => path,
    };
    match is_observe {
        true => level_holds(now, Some(devices), path),
        false => kept_resource_holds(now, Some(devices), path),
    }
}

/// [holds_on] where the API before or now is unknown: from w1 on ids stay on a wire line, and a generated client's
/// were checked as far as anything is known.
fn holds_unknown(now: &DeviceFacts) -> Result<(), String> {
    let wire = now.connected_device.user_api_wire;
    let keeps_ids = wire.is_some_and(|wire| !wire.is_design_line());
    if keeps_ids || !matches!(now.api_match, ApiMatch::NoClientApi) {
        return Ok(());
    }
    Err("the device's API before or now is unknown, a moved resource can't be told apart".into())
}
