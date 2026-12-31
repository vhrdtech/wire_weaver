//! Chorus messages with the names and types of the bus API.

use std::sync::Arc;
use std::time::Duration;

use shrink_wrap::{DeserializeShrinkWrap, RefVec};
use ww_chorus::bulk::{BulkMessage, Progress};
use ww_chorus::{ChorusError, ChorusMessage, ChorusTarget};
use ww_chorus_api::{Heartbeat, HostHeartbeat, TimeSync};
use ww_client_server::{ErrorKind, ResourceIndex};
use ww_link::Priority;
use ww_self::ApiItemKindOwned;
use ww_si::origins::UnixMicros;

use crate::event::{Action, Address, Message, Timed};
use crate::names::{Item, Names, Typed};
use crate::requests::{Expected, Pending, Requests};
use crate::values;

/// Where a message was and between whom.
pub(crate) struct Envelope<'a> {
    pub(crate) interface: &'a Arc<str>,
    pub(crate) from: u8,
    pub(crate) to: u8,
    pub(crate) priority: Priority,
}

/// Reads messages. It remembers requests to name what their replies are about.
pub(crate) struct Reader {
    names: Names,
    requests: Requests,
}

/// What a message says, without who sent it.
struct Body {
    action: Action,
    seq: u32,
    role: Option<String>,
    item: Option<String>,
    detail: String,
}

impl Body {
    /// A message about no item.
    fn plain(action: Action, detail: String) -> Self {
        Self {
            action,
            seq: 0,
            role: None,
            item: None,
            detail,
        }
    }

    fn unreadable(detail: String) -> Self {
        Self::plain(Action::Unreadable, detail)
    }
}

impl Reader {
    pub(crate) fn new(names: Names) -> Self {
        Self {
            names,
            requests: Requests::default(),
        }
    }

    /// Whom a frame to `address` is for.
    pub(crate) fn destination(&self, address: u8) -> Address {
        Address::destination(address, |id| self.names.group(id))
    }

    /// Reads one Chorus message.
    pub(crate) fn read(&mut self, envelope: &Envelope<'_>, bytes: &[u8]) -> Message {
        let (body, timed) = match ChorusMessage::from_ww_bytes(bytes) {
            Ok(ChorusMessage::At { seq, t, inner }) => match inner.read() {
                Ok(inner) => self.timed(envelope, seq.0, t, &inner),
                Err(e) => (unreadable(&e, bytes), None),
            },
            Ok(message) => (self.body(envelope, &message), None),
            Err(e) => (unreadable(&e, bytes), None),
        };
        Message {
            from: Address::source(envelope.from),
            to: self.destination(envelope.to),
            priority: envelope.priority,
            action: body.action,
            seq: (body.seq != 0).then_some(body.seq),
            timed,
            role: body.role,
            item: body.item,
            detail: body.detail,
        }
    }

    /// A request to run at `t`. Nodes answer `seq` when they queued it, then the seq of `inner` when it ran.
    fn timed(
        &mut self,
        envelope: &Envelope<'_>,
        seq: u32,
        t: UnixMicros<u64>,
        inner: &ChorusMessage<'_>,
    ) -> (Body, Option<Timed>) {
        let timed = Timed {
            at: Duration::from_micros(t.raw()),
            seq: (seq != 0).then_some(seq),
        };
        // never one in another: they could nest as deep as the message is long
        if matches!(inner, ChorusMessage::At { .. }) || !inner.is_request() {
            let detail = "a timed message that holds no request".to_owned();
            return (Body::unreadable(detail), Some(timed));
        }
        let body = self.body(envelope, inner);
        // with one id for both, nothing tells the answers apart: they show as the request's
        if seq != body.seq {
            let request = Pending {
                role: body.role.clone(),
                item: body.item.clone(),
                expected: Expected::Queued,
                error: None,
            };
            self.expect(envelope, seq, request);
        }
        (body, Some(timed))
    }

    fn expect(&mut self, envelope: &Envelope<'_>, seq: u32, request: Pending) {
        if seq != 0 {
            let Envelope {
                interface,
                from,
                to,
                ..
            } = *envelope;
            self.requests.add(interface, from, seq, to, request);
        }
    }

    fn body(&mut self, envelope: &Envelope<'_>, message: &ChorusMessage<'_>) -> Body {
        let to = envelope.to;
        match message {
            ChorusMessage::Call { seq, target, args } => {
                let item = self.target(to, target);
                let detail = self.arguments(&item, args.0);
                self.request(envelope, Action::Call, seq.0, item, detail)
            }
            ChorusMessage::Read { seq, target } => {
                let item = self.target(to, target);
                self.request(envelope, Action::Read, seq.0, item, String::new())
            }
            ChorusMessage::Write { seq, target, data } => {
                let item = self.target(to, target);
                let detail = self.item_value(&item, data.0);
                self.request(envelope, Action::Write, seq.0, item, detail)
            }
            ChorusMessage::WriteEach {
                seq,
                target,
                values,
            } => {
                let item = self.target(to, target);
                let detail = self.item_values(&item, values.0);
                self.request(envelope, Action::WriteEach, seq.0, item, detail)
            }
            ChorusMessage::Sync { seq, point, n } => {
                let point = point.get().0;
                let name = self.names.sync_point(point);
                let item = Item {
                    name: Some(name.map_or_else(|| format!("#{point}"), str::to_owned)),
                    ..Item::default()
                };
                let detail = format!("number {}", n.get());
                self.request(envelope, Action::Sync, seq.0, item, detail)
            }
            ChorusMessage::Publish {
                trait_gid,
                item,
                data,
            } => {
                let item = self.names.trait_item(trait_gid.id.0, &[item.get().0]);
                self.published(item, data.0)
            }
            ChorusMessage::PublishPath {
                trait_gid,
                path,
                data,
            } => {
                let item = self.names.trait_item(trait_gid.id.0, &indices(path));
                self.published(item, data.0)
            }
            ChorusMessage::Value { seq, data } => {
                let request = self.answered(envelope, seq.0);
                let detail = self.result(request.as_ref(), data.0);
                reply(Action::Reply, seq.0, request, detail)
            }
            ChorusMessage::Refused { seq, error } => {
                let request = self.answered(envelope, seq.0);
                let detail = self.refusal(request.as_ref(), error);
                reply(Action::Refuse, seq.0, request, detail)
            }
            ChorusMessage::Heartbeat(heartbeat) => {
                Body::plain(Action::Heartbeat, heartbeat_text(heartbeat))
            }
            ChorusMessage::Host(host) => Body::plain(Action::Host, host_text(host)),
            ChorusMessage::TimeSync(sync) => Body::plain(Action::TimeSync, time_sync_text(sync)),
            ChorusMessage::Bulk(message) => Body::plain(Action::Bulk, bulk_text(message)),
            ChorusMessage::At { .. } => Body::unreadable("a timed message in another".to_owned()),
            ChorusMessage::Unknown(kind) => {
                Body::unreadable(format!("message kind {kind} is not known"))
            }
        }
    }

    fn target(&self, to: u8, target: &ChorusTarget<'_>) -> Item {
        match target {
            ChorusTarget::GroupItem(item) => self.names.group_item(to, &[item.get().0]),
            ChorusTarget::GroupPath(path) => self.names.group_item(to, &indices(path)),
            ChorusTarget::Item { trait_gid, item } => {
                self.names.trait_item(trait_gid.id.0, &[item.get().0])
            }
            ChorusTarget::Path { trait_gid, path } => {
                self.names.trait_item(trait_gid.id.0, &indices(path))
            }
            ChorusTarget::Unknown(form) => Item {
                name: Some(format!("target of unknown form {form}")),
                ..Item::default()
            },
        }
    }

    /// Notes the request for its replies.
    fn request(
        &mut self,
        envelope: &Envelope<'_>,
        action: Action,
        seq: u32,
        item: Item,
        detail: String,
    ) -> Body {
        let (expected, error) = outcome(action, item.typed);
        let request = Pending {
            role: item.role.clone(),
            item: item.name.clone(),
            expected,
            error,
        };
        self.expect(envelope, seq, request);
        Body {
            action,
            seq,
            role: item.role,
            item: item.name,
            detail,
        }
    }

    fn published(&self, item: Item, data: &[u8]) -> Body {
        Body {
            action: Action::Publish,
            seq: 0,
            detail: self.item_value(&item, data),
            role: item.role,
            item: item.name,
        }
    }

    fn answered(&self, envelope: &Envelope<'_>, seq: u32) -> Option<Pending> {
        let Envelope {
            interface,
            from,
            to,
            ..
        } = *envelope;
        self.requests.answered(interface, to, seq, from).cloned()
    }

    fn arguments(&self, item: &Item, bytes: &[u8]) -> String {
        if let Some(Typed { api, kind }) = &item.typed
            && let ApiItemKindOwned::Method { args, .. } = kind
            && let Some(bundle) = self.names.api(*api)
        {
            values::args(bytes, args, bundle)
        } else if bytes.is_empty() {
            String::new()
        } else {
            values::hex(bytes)
        }
    }

    fn item_value(&self, item: &Item, bytes: &[u8]) -> String {
        if let Some(Typed { api, kind }) = &item.typed
            && let ApiItemKindOwned::Property { ty, .. }
            | ApiItemKindOwned::Stream { ty, .. }
            | ApiItemKindOwned::StreamFn { ty, .. } = kind
            && let Some(bundle) = self.names.api(*api)
        {
            values::value(bytes, ty, bundle)
        } else {
            values::hex(bytes)
        }
    }

    fn item_values(&self, item: &Item, bytes: &[u8]) -> String {
        if let Some(Typed { api, kind }) = &item.typed
            && let ApiItemKindOwned::Property { ty, .. } = kind
            && let Some(bundle) = self.names.api(*api)
        {
            values::each(bytes, ty, bundle)
        } else {
            values::hex(bytes)
        }
    }

    fn result(&self, request: Option<&Pending>, data: &[u8]) -> String {
        match request.map(|request| &request.expected) {
            Some(Expected::Value(api, ty)) => match self.names.api(*api) {
                Some(bundle) => values::value(data, ty, bundle),
                None => values::hex(data),
            },
            Some(Expected::Queued) if data.is_empty() => "queued".to_owned(),
            Some(Expected::Done | Expected::Raw) if data.is_empty() => "done".to_owned(),
            Some(Expected::Queued | Expected::Done | Expected::Raw) | None => values::hex(data),
        }
    }

    fn refusal(&self, request: Option<&Pending>, error: &ChorusError<'_>) -> String {
        let text = match error {
            ChorusError::Request(error) => {
                if let ErrorKind::UserBytes(bytes) = error.kind()
                    && let Some((api, ty)) = request.and_then(|request| request.error.as_ref())
                    && let Some(bundle) = self.names.api(*api)
                {
                    return values::value(bytes, ty, bundle);
                }
                return match error.make_owned() {
                    Ok(error) => error.to_string(),
                    Err(e) => format!("an error that can't be read: {e}"),
                };
            }
            ChorusError::TraitNotHere => "no such role on this node",
            ChorusError::NoSlot => "no slot for this node",
            ChorusError::ClockNotLocked => "clock not locked",
            ChorusError::AtQueueFull => "queue of timed requests full",
            ChorusError::NotTimed => "not possible as a timed request",
            ChorusError::UnknownSyncPoint => "unknown sync point",
            ChorusError::KindNotSupported => "message kind not supported",
            ChorusError::TargetNotSupported => "target form not supported",
            ChorusError::Unknown(error) => return format!("error {error} is not known"),
        };
        text.to_owned()
    }
}

/// What the replies to a request hold: its data, and the item's own error with its bundle.
fn outcome(
    action: Action,
    typed: Option<Typed>,
) -> (Expected, Option<(usize, ww_self::TypeOwned)>) {
    let Some(Typed { api, kind }) = typed else {
        return (Expected::Raw, None);
    };
    match (action, kind) {
        (Action::Call, ApiItemKindOwned::Method { return_ty, .. }) => {
            let expected =
                return_ty.map_or(Expected::Done, |ty| Expected::Value(api, Box::new(ty)));
            (expected, None)
        }
        (
            Action::Read,
            ApiItemKindOwned::Property {
                ty, write_err_ty, ..
            },
        ) => (
            Expected::Value(api, Box::new(ty)),
            write_err_ty.map(|ty| (api, ty)),
        ),
        (Action::Write | Action::WriteEach, ApiItemKindOwned::Property { write_err_ty, .. }) => {
            (Expected::Done, write_err_ty.map(|ty| (api, ty)))
        }
        _ => (Expected::Raw, None),
    }
}

fn reply(action: Action, seq: u32, request: Option<Pending>, detail: String) -> Body {
    let (role, item) = request.map_or((None, None), |request| (request.role, request.item));
    Body {
        action,
        seq,
        role,
        item,
        detail,
    }
}

fn unreadable(error: &shrink_wrap::Error, bytes: &[u8]) -> Body {
    Body::unreadable(format!("{error}, {}", values::hex(bytes)))
}

/// The ids of a path up to the first that can't be read.
fn indices(path: &RefVec<'_, ResourceIndex>) -> Vec<u32> {
    path.iter()
        .map_while(Result::ok)
        .map(|index| index.get().0)
        .collect()
}

fn heartbeat_text(heartbeat: &Heartbeat) -> String {
    let id = if heartbeat.fixed { "fixed" } else { "movable" };
    format!(
        "{}, {}, up {} s, uid 0x{:04x}, api 0x{:04x}, {id} id",
        lowercase(&heartbeat.health),
        lowercase(&heartbeat.mode),
        heartbeat.uptime.get().value(),
        heartbeat.uid_hash.0,
        heartbeat.api_hash.0,
    )
}

fn host_text(host: &HostHeartbeat) -> String {
    let state = if host.starting { "starting" } else { "running" };
    let roles = match (host.allocator, host.time_leader) {
        (true, true) => "hands out node ids and gives the time",
        (true, false) => "hands out node ids",
        (false, true) => "gives the time",
        (false, false) => "no roles",
    };
    let uptime = host.uptime.get().value();
    format!(
        "{state}, {roles}, up {uptime} s, host 0x{:08x}",
        host.host.0
    )
}

/// The name of a variant without fields, in lower case.
fn lowercase(variant: &impl std::fmt::Debug) -> String {
    format!("{variant:?}").to_lowercase()
}

fn time_sync_text(sync: &TimeSync) -> String {
    let prev = Duration::from_micros(sync.prev.raw().value());
    let number = sync.seq.get().value();
    let quality = sync.quality.get();
    if prev.is_zero() {
        return format!("number {number}, quality {quality}, no time yet");
    }
    let (secs, micros) = (prev.as_secs(), prev.subsec_micros());
    format!("number {number}, quality {quality}, the one before it was at {secs}.{micros:06}")
}

fn bulk_text(message: &BulkMessage<'_>) -> String {
    match message {
        BulkMessage::Announce {
            transfer,
            round,
            offer,
        } => format!(
            "transfer {}, question {}: offers {} bytes in chunks of {}, crc 0x{:08x}, for trait {}",
            transfer.get(),
            round.get(),
            offer.size.get(),
            offer.chunk_size.get(),
            offer.crc.0,
            offer.trait_gid.id.0,
        ),
        BulkMessage::Chunk {
            transfer,
            index,
            data,
        } => {
            let (transfer, index) = (transfer.get(), index.get().0);
            format!("transfer {transfer}: chunk {index}, {} bytes", data.0.len())
        }
        BulkMessage::Query { transfer, round } => {
            format!("transfer {}, question {}", transfer.get(), round.get())
        }
        BulkMessage::Report {
            transfer,
            round,
            progress,
        } => {
            let progress = progress_text(progress);
            let (transfer, round) = (transfer.get(), round.get());
            format!("transfer {transfer}, question {round}: {progress}")
        }
        BulkMessage::Abort { transfer } => format!("transfer {}: aborted", transfer.get()),
        BulkMessage::Unknown(number) => format!("message {number} is not known"),
    }
}

fn progress_text(progress: &Progress<'_>) -> String {
    match progress {
        Progress::NotHere => "not in it".to_owned(),
        Progress::Receiving {
            dropped,
            next,
            window: _,
            have,
        } => {
            let later: u32 = have.0.iter().map(|byte| byte.count_ones()).sum();
            let mut text = format!("misses chunk {}", next.get().0);
            if later > 0 {
                text += &format!(", has {later} after it");
            }
            let dropped = dropped.get().0;
            if dropped > 0 {
                text += &format!(", had no room for {dropped}");
            }
            text
        }
        Progress::Checking => "checks".to_owned(),
        Progress::Done => "done".to_owned(),
        Progress::Failed(error) => format!("failed, {error:?}"),
        Progress::Unknown(number) => format!("state {number} is not known"),
    }
}

#[cfg(test)]
mod tests {
    use ww_self::{PropertyAccess, TypeOwned};

    use super::*;

    #[test]
    fn reads_and_writes_know_the_error_of_the_property() {
        for action in [Action::Read, Action::Write, Action::WriteEach] {
            let kind = ApiItemKindOwned::Property {
                ty: TypeOwned::Bool,
                access: PropertyAccess::ReadWrite { observe: false },
                write_err_ty: Some(TypeOwned::String),
                errors: None,
                batched: None,
            };
            let (_, error) = outcome(action, Some(Typed { api: 0, kind }));
            assert_eq!(error, Some((0, TypeOwned::String)), "{action:?}");
        }
    }
}
