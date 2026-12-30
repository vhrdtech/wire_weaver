//! Requests of a client on the wire as requests by path in process (SRV-129): what the handler of a mount slot asks of
//! its [SlotView](wire_weaver::slot::SlotView) when a program fills the slot itself. [MountRequest::path_op] keeps the
//! APIs that the request names, [slot_failure_error] answers a refusal as the slot of a device does.

use std::vec::Vec;

use wire_weaver::by_path::PathOp;
use wire_weaver::observe::ObserveProperty;
use wire_weaver::shrink_wrap;
use wire_weaver::slot;

use crate::dispatch::{Failure, failure_error};
use crate::extended::ExtendedKind;
use crate::mount::{ApiTag, MOUNT_LAYERS_MAX, MountRequest};
use crate::observe::ObserveRequest;
use crate::{Error, ErrorKind, RequestKind};

impl RequestKind<'_> {
    /// What the request does, for a request by path: the API of each mount slot it names stays around it as
    /// [PathOp::InMount], the outermost slot's outside.
    ///
    /// `None` for a request that has no form by path: of several resources at once, an `Introspect`, a write to a credit
    /// sink, a stream's sideband (a plain sink's open and close too), a commit, a cancel, a hold, a timed request, an
    /// observe that stops one of its properties or names none, and a kind this version doesn't know.
    ///
    /// How a stream or an observe travels is not part of what it does, and stays with who answers: `max_age`, `raw`,
    /// `patch` and `budget` are not in the answer.
    ///
    /// # Errors
    ///
    /// `NestingTooDeep` for more than [MOUNT_LAYERS_MAX] slots, any other when a part of it doesn't decode.
    pub fn path_op(&self) -> Result<Option<PathOp>, shrink_wrap::Error> {
        let mut layers = Vec::new();
        let mut kind = self.clone();
        while let Some((api, inside)) = kind.first_layer()? {
            if layers.len() == MOUNT_LAYERS_MAX {
                return Err(shrink_wrap::Error::NestingTooDeep);
            }
            layers.push(api);
            kind = inside;
        }
        let Some(op) = kind.plain_op()? else {
            return Ok(None);
        };
        let named = layers.into_iter().rev().fold(op, PathOp::in_mount);
        Ok(Some(named))
    }

    /// The API of the outermost slot it names, and the request inside.
    fn first_layer(&self) -> Result<Option<(ApiTag, Self)>, shrink_wrap::Error> {
        let RequestKind::Extended { op } = self else {
            return Ok(None);
        };
        match op.read()? {
            ExtendedKind::InMount { api, kind } => Ok(Some((api, kind.read()?))),
            // only a commit is in a load, and a commit has no form by path
            ExtendedKind::Hold { .. } | ExtendedKind::InLoad { .. } | ExtendedKind::Unknown(_) => {
                Ok(None)
            }
        }
    }

    /// [Self::path_op] of a kind that is not inside a slot.
    fn plain_op(&self) -> Result<Option<PathOp>, shrink_wrap::Error> {
        Ok(match self {
            RequestKind::Call { args } => Some(PathOp::Call(args.to_vec())),
            RequestKind::Read => Some(PathOp::Read),
            RequestKind::Write { data } => Some(PathOp::Write(data.to_vec())),
            RequestKind::StreamOpen {
                resume: Some(cursor),
                ..
            } => Some(PathOp::Resume((*cursor).into())),
            RequestKind::StreamOpen {
                resume: None, args, ..
            } => Some(PathOp::Open(args.to_vec())),
            RequestKind::Observe { cfg } => properties(&cfg.read()?)?.map(PathOp::Observe),
            // each named: a new kind has to be decided here, not lost
            RequestKind::MultiCall { .. }
            | RequestKind::MultiRead { .. }
            | RequestKind::MultiWrite { .. }
            | RequestKind::StreamSideband { .. }
            | RequestKind::Introspect
            | RequestKind::SinkWrite { .. }
            | RequestKind::SinkWriteUnits { .. }
            | RequestKind::Cancel { .. }
            | RequestKind::Commit
            | RequestKind::At { .. }
            | RequestKind::Extended { .. }
            | RequestKind::Unknown(_) => None,
        })
    }
}

/// The properties `request` observes; `None` when it stops one, has a mode this version doesn't know or names none.
fn properties(
    request: &ObserveRequest<'_>,
) -> Result<Option<Vec<ObserveProperty>>, shrink_wrap::Error> {
    let mut properties = Vec::new();
    for entry in request.entries.iter() {
        let entry = entry?;
        let Ok(mode) = entry.mode.try_into() else {
            return Ok(None);
        };
        properties.push(ObserveProperty {
            index: entry.index.get().0,
            mode,
        });
    }
    Ok((!properties.is_empty()).then_some(properties))
}

impl MountRequest<'_, '_> {
    /// What the request does, for [SlotView::enter](wire_weaver::slot::SlotView::enter) with the ids of
    /// [path](Self::path): [RequestKind::path_op] with the API of this slot around it, when the request names one.
    ///
    /// # Errors
    ///
    /// As [RequestKind::path_op].
    pub fn path_op(&self) -> Result<Option<PathOp>, shrink_wrap::Error> {
        let op = self.request.kind.path_op()?;
        Ok(match self.api {
            // the dispatch took this slot's name off the request
            Some(api) => op.map(|op| op.in_mount(api)),
            None => op,
        })
    }
}

/// The error a client is answered at `err_seq` for a request into a slot that failed: `MountChanged` when the slot has
/// another API than the one the request was built for, so that the client learns the API again; else [failure_error]'s.
///
/// Only for the handler of a mount slot. A method that fails because a slot it uses itself changed answers
/// [failure_error]: its client's API is still the right one.
pub fn slot_failure_error(err_seq: u32, failure: &Failure) -> Error<'_> {
    if slot::MountChanged::of(failure.error()).is_some() {
        return Error::new(err_seq, ErrorKind::MountChanged);
    }
    failure_error(err_seq, failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{ObserveEntry, ObserveMode, ObserveRequestOwned};
    use crate::stream::StreamCursor;
    use crate::{Priority, Request, RequestKindOwned, ResourceIndex, resource_path};
    use std::boxed::Box;
    use std::vec;
    use wire_weaver::call;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
    use wire_weaver::shrink_wrap::{
        DeserializeShrinkWrap, SerializeShrinkWrapOwned, UNib32, UVlq32, UVlq32Backfill, UVlq64,
    };
    use wire_weaver::stream::Cursor;
    use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned};

    fn tag(api: u8) -> ApiTag {
        let hash = ApiHashOwned { hash: vec![api; 8] };
        ApiTag::of_owned(&ApiHashPairOwned {
            no_docs: hash.clone(),
            with_docs: hash,
        })
        .expect("8 bytes")
    }

    /// [RequestKind::path_op] of `kind` as it arrives.
    fn arrived(kind: &RequestKindOwned) -> Result<Option<PathOp>, shrink_wrap::Error> {
        let bytes = kind.to_ww_bytes_owned().expect("it serializes");
        RequestKind::from_ww_bytes(&bytes)
            .expect("it reads")
            .path_op()
    }

    fn write() -> RequestKindOwned {
        RequestKindOwned::Write {
            data: TailBytesOwned(vec![7, 8]),
        }
    }

    fn open(resume: Option<StreamCursor>) -> RequestKindOwned {
        RequestKindOwned::StreamOpen {
            resume,
            max_age: None,
            raw: false,
            args: TailBytesOwned(vec![3]),
        }
    }

    fn observe(modes: &[ObserveMode]) -> RequestKindOwned {
        let entries = modes.iter().enumerate().map(|(i, mode)| ObserveEntry {
            index: ResourceIndex::new(UNib32(i as u32)),
            mode: *mode,
        });
        RequestKindOwned::Observe {
            cfg: Box::new(ObserveRequestOwned {
                entries: entries.collect(),
                patch: true,
                budget: None,
            }),
        }
    }

    const ON_CHANGE: ObserveMode = ObserveMode::OnChange {
        min: ww_si::Micros::new(UNib32(5)),
    };

    #[test]
    fn each_request_is_what_it_does_by_path() {
        let is = |kind: RequestKindOwned, expected: fn(&PathOp) -> bool| {
            let op = arrived(&kind).unwrap().expect("it has a form by path");
            assert!(expected(&op), "{kind:?} as {op:?}");
        };
        let args = TailBytesOwned(vec![1]);
        is(
            RequestKindOwned::Call { args },
            |op| matches!(op, PathOp::Call(args) if *args == [1]),
        );
        is(RequestKindOwned::Read, |op| matches!(op, PathOp::Read));
        is(
            write(),
            |op| matches!(op, PathOp::Write(data) if *data == [7, 8]),
        );
        is(
            open(None),
            |op| matches!(op, PathOp::Open(args) if *args == [3]),
        );
        let cursor = StreamCursor {
            session: UVlq32(2),
            pos: UVlq64(9),
        };
        is(open(Some(cursor)), |op| {
            matches!(op, PathOp::Resume(Cursor { session: 2, pos: 9 }))
        });
        is(
            observe(&[ON_CHANGE, ON_CHANGE]),
            |op| matches!(op, PathOp::Observe(p) if p.len() == 2 && p[1].index == 1),
        );
    }

    /// Two slots, one in the other: both names are kept, in their order, around the write.
    #[test]
    fn the_slots_it_names_stay_around_it() {
        let op = arrived(&write().in_mount(tag(2)).in_mount(tag(1)))
            .unwrap()
            .expect("a write");
        let PathOp::InMount { api, op: inside } = &op else {
            panic!("the outer slot is named: {op:?}");
        };
        assert_eq!(*api, tag(1));
        assert!(matches!(&**inside, PathOp::InMount { api, .. } if *api == tag(2)));
        assert!(matches!(op.innermost(), PathOp::Write(data) if *data == [7, 8]));
    }

    #[test]
    fn as_many_slots_as_a_request_may_name() {
        let layers = |n| (0..n).fold(write(), |kind, _| kind.in_mount(tag(1)));
        assert!(arrived(&layers(MOUNT_LAYERS_MAX)).unwrap().is_some());
        assert!(matches!(
            arrived(&layers(MOUNT_LAYERS_MAX + 1)),
            Err(shrink_wrap::Error::NestingTooDeep)
        ));
    }

    #[test]
    fn what_has_no_form_by_path_is_told() {
        for kind in [
            RequestKindOwned::Introspect,
            RequestKindOwned::Commit,
            RequestKindOwned::Cancel { seq: UVlq32(1) },
            observe(&[]),
            observe(&[ON_CHANGE, ObserveMode::Off]),
        ] {
            assert!(arrived(&kind).unwrap().is_none(), "{kind:?}");
            let in_slot = kind.in_mount(tag(1));
            assert!(arrived(&in_slot).unwrap().is_none(), "{in_slot:?}");
        }
    }

    /// The dispatch took the slot's own name off and tells it beside the request.
    #[test]
    fn the_slots_own_name_goes_outside() {
        let bytes = write().in_mount(tag(2)).to_ww_bytes_owned().unwrap();
        let path = resource_path([4]);
        let request = Request {
            seq: UVlq32Backfill(1),
            priority: Priority::NORMAL.to_wire(),
            context: None,
            path_kind: crate::PathKind::Absolute {
                path: shrink_wrap::RefVec::Slice { slice: &path },
            },
            kind: RequestKind::from_ww_bytes(&bytes).unwrap(),
        };
        let mut request = MountRequest {
            request: &request,
            path: &path,
            api: Some(tag(1)),
        };
        let named = |request: &MountRequest<'_, '_>| {
            let mut op = request.path_op().unwrap().expect("a write");
            let mut named = vec![];
            while let PathOp::InMount { api, op: inside } = op {
                named.push(api);
                op = *inside;
            }
            assert!(matches!(op, PathOp::Write(_)));
            named
        };
        assert_eq!(named(&request), [tag(1), tag(2)]);
        request.api = None;
        assert_eq!(named(&request), [tag(2)]);
    }

    #[test]
    fn a_slots_refusal_tells_the_client_to_learn_again() {
        let changed = slot::MountChanged::new(Some(tag(1)), Some(tag(2)));
        let changed = Failure::from(call::Error::from(changed));
        let answer = slot_failure_error(3, &changed);
        assert!(matches!(answer.kind, ErrorKind::MountChanged));
        // outside a slot it says nothing of the client's API
        let answer = failure_error(3, &changed);
        assert!(matches!(answer.kind, ErrorKind::Unavailable));

        let gone = Failure::from(call::Error::unavailable("gone"));
        let answer = slot_failure_error(3, &gone);
        assert!(matches!(answer.kind, ErrorKind::Unavailable));
    }
}
