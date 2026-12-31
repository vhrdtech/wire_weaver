//! What a call or write acts on, item by item: the innermost armed level over each of them decides whether it may go out, as
//! in the client.

use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use ww_client_server::{MultiIndex, MultiIndexOwned, Request, RequestKind, ResourceIndex};

/// What a call or write acts on.
pub(crate) enum Acts {
    /// The resource at this path
    On(Vec<u32>),
    /// These items under `path`, over an array of traits the resource `in_each` of them
    Each {
        path: Vec<u32>,
        items: MultiIndexOwned,
        in_each: Option<u32>,
    },
    /// Whatever was staged at and under this path
    Staged(Vec<u32>),
    /// The hub can't tell
    Anywhere,
}

impl Acts {
    /// What the call or write in `request` acts on, `path`: where the hub found its place.
    pub(crate) fn of(request: &[u8], path: Option<Vec<u32>>) -> Self {
        let (Some(path), Ok(request)) = (path, Request::from_ww_bytes(request)) else {
            return Acts::Anywhere;
        };
        let done = match &request.kind {
            RequestKind::At { kind, .. } => kind.read().and_then(|timed| timed.innermost()),
            kind => kind.innermost(),
        };
        match done {
            Ok(kind) => Self::of_kind(&kind, path),
            Err(_) => Acts::Anywhere,
        }
    }

    fn of_kind(kind: &RequestKind<'_>, path: Vec<u32>) -> Self {
        let each = |path, items: &MultiIndex<'_>, in_each: &Option<ResourceIndex>| {
            let in_each = in_each.map(|id| id.get().0);
            match items.make_owned() {
                Ok(items) => Acts::Each {
                    path,
                    items,
                    in_each,
                },
                Err(_) => Acts::Anywhere,
            }
        };
        match kind {
            RequestKind::MultiCall {
                multi_idx,
                in_each_array_id,
                ..
            }
            | RequestKind::MultiWrite {
                multi_idx,
                in_each_array_id,
                ..
            } => each(path, multi_idx, in_each_array_id),
            RequestKind::Commit => Acts::Staged(path),
            _ => Acts::On(path),
        }
    }

    /// Whether some of it is at or under `level`.
    pub(crate) fn reaches(&self, level: &[u32]) -> bool {
        match self {
            Acts::On(path) => path.starts_with(level),
            Acts::Each {
                path,
                items,
                in_each,
            } => {
                let one = match level.strip_prefix(path.as_slice()) {
                    Some([item]) => has(items, *item),
                    Some([item, id]) => *in_each == Some(*id) && has(items, *item),
                    _ => false,
                };
                one || path.starts_with(level)
            }
            Acts::Staged(path) => path.starts_with(level) || level.starts_with(path),
            Acts::Anywhere => true,
        }
    }

    /// Whether all of it that is at or under `level`, which it [reaches](Self::reaches), is `inside` something too.
    pub(super) fn all_in(&self, level: &[u32], inside: impl Fn(&[u32]) -> bool) -> bool {
        match self {
            Acts::On(path) => inside(path),
            Acts::Each {
                path,
                items,
                in_each,
            } => {
                let is_in = |item: u32| {
                    let mut at = path.clone();
                    at.push(item);
                    at.extend(in_each);
                    inside(&at)
                };
                match level.get(path.len()) {
                    // the level is one of the items
                    Some(item) => is_in(*item),
                    // the path first: a range can have 2^32 items. Else each item needs an armed level of its own, so this
                    // ends after as many steps as there are holds
                    None => inside(path) || items.iter_u32().all(is_in),
                }
            }
            Acts::Staged(path) => level.len() <= path.len() && inside(path),
            Acts::Anywhere => false,
        }
    }
}

fn has(items: &MultiIndexOwned, item: u32) -> bool {
    match items {
        MultiIndexOwned::Range(range) => (range.start.0..range.end.0).contains(&item),
        MultiIndexOwned::List(list) => list.iter().any(|index| index.get().0 == item),
        MultiIndexOwned::Mask32(mask) => mask.checked_shr(item).is_some_and(|m| m & 1 == 1),
    }
}
