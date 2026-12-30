//! Which APIs a request into a mount slot was built for (SRV-129). The hub reads the tags and never makes one: what it
//! sends itself about a level, a stream or an observed level has those of the program it sends it for.

use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::{ApiTag, MOUNT_LAYERS_MAX};
use ww_client_server::{Priority, Request, RequestKind, RequestKindOwned};

use crate::envelope;

/// The tag of each slot on the way of a request, the outermost first. Empty for a request into no slot, or into one
/// that checks no tags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tags(Vec<ApiTag>);

impl From<Vec<ApiTag>> for Tags {
    /// `tags` with the outermost first.
    fn from(tags: Vec<ApiTag>) -> Self {
        Tags(tags)
    }
}

impl Tags {
    /// The tags around `kind`. Whatever else it does is [RequestKind::innermost], which refuses one with more layers.
    pub(crate) fn of(kind: &RequestKind<'_>) -> Self {
        let mut tags = vec![];
        let mut kind = kind.clone();
        for _ in 0..MOUNT_LAYERS_MAX {
            let RequestKind::Extended { op } = &kind else {
                break;
            };
            let Ok(ExtendedKind::InMount { api, kind: inner }) = op.read() else {
                break;
            };
            tags.push(api);
            let Ok(inner) = inner.read() else {
                break;
            };
            // the load a commit names is the slot's to compare; the hub sends no commit of its own
            kind = match inner.in_load() {
                Ok(Some((_, inside))) => inside,
                Ok(None) | Err(_) => inner,
            };
        }
        Tags(tags)
    }

    /// The tags of the request in `bytes`, a timed one's too.
    pub(crate) fn of_request(bytes: &[u8]) -> Self {
        let Ok(request) = Request::from_ww_bytes(bytes) else {
            return Tags::default();
        };
        match &request.kind {
            RequestKind::At { kind, .. } => kind.read().map(|kind| Self::of(&kind)),
            kind => Ok(Self::of(kind)),
        }
        .unwrap_or_default()
    }

    /// `kind` for the same slots.
    pub(crate) fn wrap(&self, kind: RequestKindOwned) -> RequestKindOwned {
        let inside_out = self.0.iter().rev();
        inside_out.fold(kind, |kind, tag| kind.in_mount(*tag))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether both can hold at once: the same APIs in every slot that is on the way of both.
    pub(crate) fn agrees(&self, other: &Tags) -> bool {
        self.0.iter().zip(&other.0).all(|(one, two)| one == two)
    }
}

/// A path, and the APIs its ids are of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    pub(crate) path: Vec<u32>,
    pub(crate) tags: Tags,
}

impl Spot {
    /// A request of the hub's own to it, see [envelope::request].
    pub(crate) fn request(&self, priority: Priority, kind: RequestKindOwned) -> Option<Vec<u8>> {
        envelope::request(&self.path, priority, self.tags.wrap(kind))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use wire_weaver::shrink_wrap::SerializeShrinkWrapOwned;
    use wire_weaver::shrink_wrap::{SerializeShrinkWrap, UVlq32};
    use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned};
    use ww_client_server::mount::LoadCount;
    use ww_client_server::{Error, ErrorKind, Event};

    use super::*;

    /// The tags of a slot for each of `apis`, which tells one API from another.
    pub(crate) fn tags(apis: &[u8]) -> Tags {
        let tag = |api: &u8| {
            let hash = |hash| ApiHashOwned { hash };
            let pair = ApiHashPairOwned {
                no_docs: hash(vec![*api; 8]),
                with_docs: hash(vec![]),
            };
            ApiTag::of_owned(&pair).unwrap()
        };
        Tags(apis.iter().map(tag).collect())
    }

    /// The tags as a handover lists them.
    pub(crate) fn listed(tags: Tags) -> Vec<ApiTag> {
        tags.0
    }

    /// `request` as a program sends it that built it for `tags`.
    pub(crate) fn tagged(request: &[u8], tags: &Tags) -> Vec<u8> {
        let request = Request::from_ww_bytes(request).unwrap();
        let mut request = request.make_owned().unwrap();
        let seq = request.seq.0;
        request.kind = tags.wrap(request.kind);
        let bytes = request.to_ww_bytes_owned().unwrap();
        let (_, rest) = envelope::split_seq(&bytes).unwrap();
        envelope::with_seq(seq, rest)
    }

    /// The device's answer to a request for an API that is not mounted any more.
    pub(crate) fn changed(seq: u32) -> Vec<u8> {
        let event = Event {
            seq: UVlq32(seq),
            result: Err(Error::new(1, ErrorKind::MountChanged)),
        };
        let mut buf = [0; 32];
        event.to_ww_bytes(&mut buf).unwrap().to_vec()
    }

    fn read(path: &[u32]) -> Vec<u8> {
        envelope::request(path, Priority::NORMAL, RequestKindOwned::Read).unwrap()
    }

    #[test]
    fn the_tags_of_a_request_are_the_ones_it_was_built_with() {
        for apis in [&[][..], &[1], &[1, 2], &[7; MOUNT_LAYERS_MAX]] {
            let tags = tags(apis);
            let request = tagged(&read(&[8, 1, 4]), &tags);
            assert_eq!(Tags::of_request(&request), tags, "{apis:?}");
            let request = Request::from_ww_bytes(&request).unwrap();
            let kind = request.kind.innermost().unwrap();
            assert!(matches!(kind, RequestKind::Read), "{apis:?}");
        }
        assert_eq!(Tags::of_request(&[0xff; 3]), Tags::default());
    }

    #[test]
    fn the_tags_of_a_timed_request_are_inside_its_time() {
        let tags = tags(&[1, 2]);
        let kind = RequestKindOwned::At {
            t: ww_client_server::timed::AT_ONCE,
            kind: Box::new(tags.wrap(RequestKindOwned::Read)),
        };
        let request = envelope::request(&[8, 1, 4], Priority::NORMAL, kind).unwrap();
        assert_eq!(Tags::of_request(&request), tags);
    }

    /// A commit names the load of its values in each slot: its tags are those of any other request, and it goes out as it
    /// came.
    #[test]
    fn the_tags_of_a_commit_are_around_its_loads() {
        let tags = tags(&[1, 2]);
        let inside_out = tags.0.iter().rev().zip([7, 5]);
        let commit = inside_out.fold(RequestKindOwned::Commit, |kind, (tag, load)| {
            kind.in_load(LoadCount(load)).in_mount(*tag)
        });
        let request = envelope::request(&[8, 1, 4, 1], Priority::NORMAL, commit).unwrap();
        assert_eq!(Tags::of_request(&request), tags);
        let read = Request::from_ww_bytes(&request).unwrap();
        assert!(matches!(read.kind.innermost(), Ok(RequestKind::Commit)));
        assert!(matches!(envelope::classify(&request), envelope::Op::Other));
    }

    #[test]
    fn tags_agree_as_far_as_both_go() {
        let (none, outer, both) = (tags(&[]), tags(&[1]), tags(&[1, 2]));
        assert!(none.agrees(&both) && both.agrees(&none));
        assert!(outer.agrees(&both) && both.agrees(&outer));
        assert!(!both.agrees(&tags(&[1, 3])));
        assert!(!tags(&[2]).agrees(&both));
    }
}
