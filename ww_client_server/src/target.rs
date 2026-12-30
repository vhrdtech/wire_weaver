//! What a request does and where, read from its envelope alone (SRV-34, SRV-46): the access, the path as the
//! request names it, and whether it reaches several resources. Claims in the hub and a host server's authorization
//! decide on it without the user API's types.

use std::string::ToString;
use std::vec::Vec;

use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, RefVec};

pub use wire_weaver::authorize::{Access, PayloadKind, Place, TraitRef};

use crate::extended::ExtendedKind;
use crate::hold::HoldOp;
use crate::observe::ObserveMode;
use crate::{PathKind, Request, RequestKind, ResourceIndex};

/// What a request does where, and what it carries there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target<'r> {
    pub access: Access,
    pub place: Place,
    /// A multi request: it reaches resources under its path, by the indices in its body.
    pub multi: bool,
    /// The bytes the request carries to its item, borrowed from it (SRV-93): a call's or a stream open's arguments,
    /// a write's value (of a property, or an item of a plain sink: only the model tells them apart), a sink write's
    /// item. `None` for a request that carries nothing, and for a multi request.
    pub payload: Option<(PayloadKind, &'r [u8])>,
}

/// Why a request has no [Target].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unplaced {
    /// The request doesn't decode with this build: malformed, or of a newer envelope.
    Unreadable,
    /// A kind that names no resource of the API: `Cancel` (of another request), or one from a newer version.
    NoResource,
}

/// What a request of `kind` does in the end: a timed one when its time comes, one into a mount slot in the API there.
fn done<'r>(kind: &RequestKind<'r>) -> Result<RequestKind<'r>, Unplaced> {
    let unreadable = |_| Unplaced::Unreadable;
    match kind {
        RequestKind::At { kind, .. } => kind.read().map_err(unreadable)?.innermost(),
        kind => kind.innermost(),
    }
    .map_err(unreadable)
}

/// What the request in `request` does where. The path of one into a mount slot is the whole path, through the slot.
///
/// # Errors
///
/// [Unplaced] for a request that can't be placed: who decides on it must not let it through as if it were
/// harmless.
pub fn target(request: &[u8]) -> Result<Target<'_>, Unplaced> {
    let req = Request::from_ww_bytes(request).map_err(|_| Unplaced::Unreadable)?;
    let (access, multi, payload) = match done(&req.kind)? {
        RequestKind::Call { args } => (Access::Call, false, Some((PayloadKind::Args, args.0))),
        RequestKind::MultiCall { .. } => (Access::Call, true, None),
        RequestKind::Write { data } => (Access::Write, false, Some((PayloadKind::Value, data.0))),
        RequestKind::SinkWrite { data, .. } | RequestKind::SinkWriteUnits { data, .. } => {
            (Access::Write, false, Some((PayloadKind::Item, data.0)))
        }
        RequestKind::MultiWrite { .. } => (Access::Write, true, None),
        RequestKind::Read => (Access::Read, false, None),
        RequestKind::MultiRead { .. } => (Access::Read, true, None),
        RequestKind::StreamOpen { args, .. } => {
            (Access::Stream, false, Some((PayloadKind::Args, args.0)))
        }
        RequestKind::StreamSideband { .. } => (Access::Stream, false, None),
        RequestKind::Observe { .. } => (Access::Observe, false, None),
        // writes whatever was staged at or under the path
        RequestKind::Commit => (Access::Write, true, None),
        // a hold decides what is written at or under its level; what the level does is only a question
        RequestKind::Extended { op } => match op.read().map_err(|_| Unplaced::Unreadable)? {
            ExtendedKind::Hold {
                op: HoldOp::Describe,
            } => (Access::Read, true, None),
            ExtendedKind::Hold { .. } => (Access::Write, true, None),
            // a kind of a newer version: nobody here knows what it reaches; `done` leaves no wrapper but the one of a
            // load without its slot, which every slot refuses
            ExtendedKind::InMount { .. }
            | ExtendedKind::InLoad { .. }
            | ExtendedKind::Unknown(_) => {
                return Err(Unplaced::NoResource);
            }
        },
        RequestKind::Introspect => (Access::Introspect, false, None),
        // an `At` in an `At` or in an `InMount` is refused by every server
        RequestKind::Cancel { .. } | RequestKind::At { .. } | RequestKind::Unknown(_) => {
            return Err(Unplaced::NoResource);
        }
    };
    let ids = |p: &RefVec<'_, ResourceIndex>| {
        p.iter()
            .map(|n| n.map(|n| n.get().0))
            .collect::<Result<Vec<u32>, _>>()
            .map_err(|_| Unplaced::Unreadable)
    };
    let place = match &req.path_kind {
        PathKind::Absolute { path } => Place::Absolute(ids(path)?),
        PathKind::GlobalCompact {
            gid,
            path_from_trait,
        } => Place::Trait(TraitRef::Compact(gid.gid.id.0), ids(path_from_trait)?),
        PathKind::GlobalFull {
            gid,
            trait_name,
            path_from_trait,
        } => Place::Trait(
            TraitRef::Full {
                crate_id: gid.crate_id.to_string(),
                trait_name: trait_name.to_string(),
            },
            ids(path_from_trait)?,
        ),
    };
    Ok(Target {
        access,
        place,
        multi,
        payload,
    })
}

/// The resource indices of the properties the `Observe` in `request` asks for in its level, each once; empty for a
/// request of another kind. A property it turns `Off` isn't one.
///
/// # Errors
///
/// [Unplaced::Unreadable] when the request doesn't decode with this build.
pub fn observed(request: &[u8]) -> Result<Vec<u32>, Unplaced> {
    let req = Request::from_ww_bytes(request).map_err(|_| Unplaced::Unreadable)?;
    let RequestKind::Observe { cfg } = done(&req.kind)? else {
        return Ok(Vec::new());
    };
    let cfg = cfg.read().map_err(|_| Unplaced::Unreadable)?;
    let mut indices = std::collections::BTreeSet::new();
    for entry in cfg.entries.iter() {
        let entry = entry.map_err(|_| Unplaced::Unreadable)?;
        if entry.mode != ObserveMode::Off {
            indices.insert(entry.index.get().0);
        }
    }
    Ok(indices.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use wire_weaver::shrink_wrap::{SerializeShrinkWrapOwned, UNib32, UVlq32, UVlq32Backfill};

    use super::*;
    use crate::{PathKindOwned, RequestKindOwned, RequestOwned};

    fn request(path: &[u32], kind: RequestKindOwned) -> std::vec::Vec<u8> {
        RequestOwned {
            seq: UVlq32Backfill(5),
            priority: wire_weaver::Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKindOwned::Absolute {
                path: path
                    .iter()
                    .map(|n| ResourceIndex::new(UNib32(*n)))
                    .collect(),
            },
            kind,
        }
        .to_ww_bytes_owned()
        .unwrap()
    }

    #[test]
    fn kinds_have_their_access() {
        let at = |kind, access, payload: Option<(PayloadKind, &[u8])>| {
            assert_eq!(
                target(&request(&[2, 1], kind)),
                Ok(Target {
                    access,
                    place: Place::Absolute(vec![2, 1]),
                    multi: false,
                    payload,
                })
            );
        };
        let bytes = |b: &[u8]| wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(b.to_vec());
        at(RequestKindOwned::Read, Access::Read, None);
        at(RequestKindOwned::Introspect, Access::Introspect, None);
        at(
            RequestKindOwned::Call {
                args: bytes(&[7, 8]),
            },
            Access::Call,
            Some((PayloadKind::Args, &[7, 8])),
        );
        at(
            RequestKindOwned::Write { data: bytes(&[9]) },
            Access::Write,
            Some((PayloadKind::Value, &[9])),
        );
        at(
            RequestKindOwned::SinkWrite {
                pos: UVlq32(4),
                data: bytes(&[5, 6]),
            },
            Access::Write,
            Some((PayloadKind::Item, &[5, 6])),
        );
    }

    /// Who decides on a request sees what a timed one does, not that it is timed.
    #[test]
    fn a_timed_request_is_placed_as_its_kind() {
        let timed = |kind| RequestKindOwned::At {
            t: crate::timed::AT_ONCE,
            kind: Box::new(kind),
        };
        let write = || RequestKindOwned::Write {
            data: wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(vec![9]),
        };
        let plain = request(&[2, 1], write());
        let at = request(&[2, 1], timed(write()));
        assert_eq!(target(&at), target(&plain));
        assert_eq!(
            target(&request(&[2], timed(RequestKindOwned::Commit))).map(|t| (t.access, t.multi)),
            Ok((Access::Write, true))
        );
        assert_eq!(
            target(&request(&[2], timed(timed(write())))),
            Err(Unplaced::NoResource)
        );
    }

    /// Who decides on a request sees what one into a mount slot does there, through every layer.
    #[test]
    fn a_request_into_a_slot_is_placed_as_its_kind() {
        use crate::hold::HoldOpOwned;
        use crate::mount::{ApiTag, MOUNT_LAYERS_MAX};
        use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned};
        let tag = ApiTag::of_owned(&ApiHashPairOwned {
            no_docs: ApiHashOwned {
                hash: vec![1, 2, 3, 4, 5],
            },
            with_docs: ApiHashOwned { hash: vec![] },
        })
        .unwrap();
        let at = |kind| RequestKindOwned::At {
            t: crate::timed::AT_ONCE,
            kind: Box::new(kind),
        };
        let bytes = |b: &[u8]| wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned(b.to_vec());
        for kind in [
            RequestKindOwned::Read,
            RequestKindOwned::Commit,
            RequestKindOwned::Call { args: bytes(&[7]) },
            RequestKindOwned::Write { data: bytes(&[9]) },
            RequestKindOwned::from_hold(HoldOpOwned::Describe),
        ] {
            let plain = request(&[2, 1, 4], kind.clone());
            let one = request(&[2, 1, 4], kind.clone().in_mount(tag));
            let two = request(&[2, 1, 4], kind.clone().in_mount(tag).in_mount(tag));
            let timed = request(&[2, 1, 4], at(kind.clone().in_mount(tag)));
            for wrapped in [one, two, timed] {
                assert!(target(&plain).is_ok());
                assert_eq!(target(&wrapped), target(&plain), "{kind:?}");
            }
        }
        let read = || RequestKindOwned::Read;
        assert_eq!(
            target(&request(&[2], at(read()).in_mount(tag))),
            Err(Unplaced::NoResource)
        );
        let deep = (0..=MOUNT_LAYERS_MAX).fold(read(), |kind, _| kind.in_mount(tag));
        assert_eq!(target(&request(&[2], deep)), Err(Unplaced::Unreadable));
    }

    #[test]
    fn a_hold_is_a_write_under_its_level() {
        use crate::hold::{HoldOpOwned, HoldToken};
        let hold = |op| request(&[2], RequestKindOwned::from_hold(op));
        let feed = HoldOpOwned::Feed {
            token: HoldToken::from_random(1),
        };
        assert_eq!(
            target(&hold(feed)).map(|t| (t.access, t.multi)),
            Ok((Access::Write, true))
        );
        assert_eq!(
            target(&hold(HoldOpOwned::Describe)).map(|t| (t.access, t.multi)),
            Ok((Access::Read, true))
        );
    }

    #[test]
    fn an_observe_names_its_properties() {
        use crate::observe::{ObserveEntry, ObserveRequestOwned};
        let entry = |index, mode| ObserveEntry {
            index: ResourceIndex::new(UNib32(index)),
            mode,
        };
        let on = ObserveMode::OnChange {
            min: ww_si::Micros::new(UNib32(0)),
        };
        let observe = || RequestKindOwned::Observe {
            cfg: Box::new(ObserveRequestOwned {
                entries: vec![
                    entry(4, on),
                    entry(9, ObserveMode::Off),
                    entry(2, on),
                    entry(4, on),
                ],
                patch: true,
                budget: None,
            }),
        };
        assert_eq!(observed(&request(&[1], observe())), Ok(vec![2, 4]));
        let timed = RequestKindOwned::At {
            t: crate::timed::AT_ONCE,
            kind: Box::new(observe()),
        };
        assert_eq!(observed(&request(&[1], timed)), Ok(vec![2, 4]));
        let hash = wire_weaver::ww_version::ApiHashOwned {
            hash: vec![1, 2, 3, 4],
        };
        let tag = crate::mount::ApiTag::of_owned(&wire_weaver::ww_version::ApiHashPairOwned {
            no_docs: hash.clone(),
            with_docs: hash,
        });
        let in_slot = observe().in_mount(tag.unwrap());
        assert_eq!(observed(&request(&[1], in_slot)), Ok(vec![2, 4]));
        assert_eq!(observed(&request(&[1], RequestKindOwned::Read)), Ok(vec![]));
        assert_eq!(observed(&[0xff; 3]), Err(Unplaced::Unreadable));
    }

    #[test]
    fn requests_without_a_resource_are_not_placed() {
        assert_eq!(
            target(&request(&[], RequestKindOwned::Cancel { seq: UVlq32(3) })),
            Err(Unplaced::NoResource)
        );
        assert_eq!(target(&[0xff; 3]), Err(Unplaced::Unreadable));
        assert_eq!(target(&[]), Err(Unplaced::Unreadable));
    }

    #[test]
    fn trait_refs_match_by_name_or_compact_id() {
        let full = TraitRef::Full {
            crate_id: "ww_gpio".into(),
            trait_name: "Bank".into(),
        };
        assert!(full.matches(Some("ww_gpio"), "Bank", Some(4)));
        assert!(!full.matches(Some("ww_gpio"), "Pin", None));
        assert!(!full.matches(None, "Bank", None));
        assert!(TraitRef::Compact(4).matches(None, "Bank", Some(4)));
        assert!(!TraitRef::Compact(4).matches(Some("ww_gpio"), "Bank", None));
    }
}
