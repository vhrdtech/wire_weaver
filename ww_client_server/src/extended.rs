//! Request kinds past the 16 a [RequestKind] has numbers for: [RequestKind::Extended] carries one.

use wire_weaver::prelude::derive_shrink_wrap;
#[cfg(feature = "std")]
use wire_weaver::shrink_wrap;
use wire_weaver::shrink_wrap::wire_hash::{WireHash, mix, named};

use crate::RequestKind;
#[cfg(feature = "std")]
use crate::RequestKindOwned;
#[cfg(feature = "lifecycle")]
use crate::hold::HoldOp;
#[cfg(feature = "std")]
use crate::hold::HoldOpOwned;
#[cfg(feature = "mounts")]
use crate::mount::ApiTag;

/// The wire discriminant of [RequestKind::Extended].
pub(crate) const EXTENDED_DISCRIMINANT: u32 = 15;

/// A request kind that has no number in [RequestKind], whose 16 are all taken. Every new kind goes in here.
///
/// A device answers one it doesn't know with [ErrorKind::OperationNotSupported](crate::ErrorKind), as it does an
/// unknown [RequestKind]. One of a feature this build leaves out reads as `Unknown` too.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), ww_repr = unib32, custom_wire_hash)]
pub enum ExtendedKind<'i> {
    /// Take, feed or end a hold on the trait level at the path, or ask what the level does without its host
    /// (SRV-118), see [hold](crate::hold). Answered with [EventKind::Value](crate::EventKind::Value) holding the type
    /// `op` names. A firmware that serves no holds answers
    /// [ErrorKind::OperationNotSupported](crate::ErrorKind::OperationNotSupported).
    #[cfg(feature = "lifecycle")]
    Hold { op: HoldOp<'i> } = 0,
    /// `kind`, built for the API with the tag `api` in the mount slot the path goes into (SRV-129). A slot inside a
    /// mounted API has a wrapper of its own, inside this one, the outermost slot first: at most
    /// [MOUNT_LAYERS_MAX](crate::mount::MOUNT_LAYERS_MAX). Answered as `kind` is, or with `ErrorKind::MountChanged`
    /// when another API is mounted there. A timed request is a [RequestKind::At] around it, never inside.
    ///
    /// `kind` is decoded when it is read, see [RequestKind::innermost].
    #[cfg(feature = "mounts")]
    InMount {
        /// The API the request was built for.
        api: ApiTag,
        /// What to do in the slot: the same bytes as a plain [RequestKind].
        kind: RefBox<'i, RequestKind<'i>>,
    } = 1,
}

/// Written by hand, as a request kind and an extended one contain each other: the derived hashes would never end. A
/// new variant, or a new field of one, goes in here.
impl<L> WireHash<L> for ExtendedKind<'_> {
    const WIRE_HASH: Option<u64> = {
        let hash = named("ExtendedKind(unib32)");
        #[cfg(feature = "lifecycle")]
        let hash = mix(
            mix(hash, named("Hold=0")),
            <HoldOp<'_> as WireHash<L>>::WIRE_HASH,
        );
        #[cfg(feature = "mounts")]
        let hash = mix(
            mix(hash, named("InMount=1(kind:RequestKind)")),
            <ApiTag as WireHash<L>>::WIRE_HASH,
        );
        hash
    };
}

#[cfg(feature = "lifecycle")]
impl<'i> RequestKind<'i> {
    /// What a request about a hold asks, `None` for any other request and for one that can't be read. A hold in a
    /// mounted API ([ExtendedKind::InMount]) is no hold of this API: `None` too.
    pub fn hold(&self) -> Option<HoldOp<'i>> {
        let RequestKind::Extended { op } = self else {
            return None;
        };
        match op.read() {
            Ok(ExtendedKind::Hold { op }) => Some(op),
            Ok(_) | Err(_) => None,
        }
    }
}

#[cfg(feature = "std")]
mod owned {
    use super::{ExtendedKind, ExtendedKindOwned, shrink_wrap};
    use crate::hold::HoldOpOwned;
    use crate::mount::ApiTag;
    use crate::{RequestKind, RequestKindOwned, timed};
    use std::boxed::Box;

    impl ExtendedKind<'_> {
        /// Its owned form.
        ///
        /// # Errors
        ///
        /// When a part that is decoded on reading doesn't decode.
        pub fn make_owned(&self) -> Result<ExtendedKindOwned, shrink_wrap::Error> {
            Ok(match self {
                ExtendedKind::Hold { op } => ExtendedKindOwned::Hold {
                    op: op.make_owned()?,
                },
                ExtendedKind::InMount { api, kind } => ExtendedKindOwned::InMount {
                    api: *api,
                    kind: Box::new(match kind.read()? {
                        // never valid, and not followed: a message could nest as deep as it is long
                        RequestKind::At { .. } => RequestKindOwned::Unknown(timed::AT_DISCRIMINANT),
                        kind => kind.make_owned()?,
                    }),
                },
                ExtendedKind::Unknown(d) => ExtendedKindOwned::Unknown(*d),
            })
        }
    }

    impl RequestKindOwned {
        /// A request about a hold.
        pub fn from_hold(op: HoldOpOwned) -> Self {
            RequestKindOwned::Extended {
                op: Box::new(ExtendedKindOwned::Hold { op }),
            }
        }

        /// This request, built for the API `api` in the mount slot its path goes into. For a slot inside a mounted
        /// API the inner slot's tag goes on first.
        pub fn in_mount(self, api: ApiTag) -> Self {
            RequestKindOwned::Extended {
                op: Box::new(ExtendedKindOwned::InMount {
                    api,
                    kind: Box::new(self),
                }),
            }
        }

        /// What a request about a hold asks, `None` for any other request.
        pub fn hold(&self) -> Option<&HoldOpOwned> {
            match self {
                RequestKindOwned::Extended { op } => match &**op {
                    ExtendedKindOwned::Hold { op } => Some(op),
                    ExtendedKindOwned::InMount { .. } | ExtendedKindOwned::Unknown(_) => None,
                },
                _ => None,
            }
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
    use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, Error, SerializeShrinkWrapOwned};
    use wire_weaver::ww_version::{ApiHash, ApiHashPair};

    use super::*;
    use crate::hold::HoldOpOwned;
    use crate::mount::MOUNT_LAYERS_MAX;
    use crate::timed;

    fn tag(first: u8) -> ApiTag {
        let hash = [first, 2, 3, 4, 5, 6, 7, 8];
        let hash = ApiHashPair {
            no_docs: ApiHash {
                hash: shrink_wrap::RefVec::Slice { slice: &hash },
            },
            with_docs: ApiHash::new(&[]),
        };
        ApiTag::of(&hash).unwrap()
    }

    fn write() -> RequestKindOwned {
        RequestKindOwned::Write {
            data: TailBytesOwned(vec![7, 8]),
        }
    }

    fn layers(n: usize, kind: RequestKindOwned) -> Vec<u8> {
        let kind = (0..n).fold(kind, |kind, i| kind.in_mount(tag(i as u8)));
        kind.to_ww_bytes_owned().unwrap()
    }

    #[test]
    fn the_innermost_kind_is_found_through_eight_layers() {
        for n in 0..=MOUNT_LAYERS_MAX {
            let bytes = layers(n, write());
            let kind = RequestKind::from_ww_bytes(&bytes).unwrap();
            let RequestKind::Write { data } = kind.innermost().unwrap() else {
                panic!("{n} layers: not the write");
            };
            assert_eq!(data.0, [7, 8], "{n} layers");
            assert_eq!(
                kind.make_owned().unwrap().to_ww_bytes_owned().unwrap(),
                bytes,
                "{n} layers"
            );
        }
        for n in [MOUNT_LAYERS_MAX + 1, 30] {
            let bytes = layers(n, write());
            let kind = RequestKind::from_ww_bytes(&bytes).unwrap();
            assert!(matches!(kind.innermost(), Err(Error::NestingTooDeep)));
            assert!(matches!(kind.make_owned(), Err(Error::NestingTooDeep)));
            assert!(!kind.can_wait());
        }
    }

    /// What a tag adds to a whole request, as the plan of a small CAN frame needs it.
    #[test]
    fn a_tag_costs_a_few_bytes() {
        use crate::{PathKindOwned, RequestOwned, ResourceIndex};
        use wire_weaver::shrink_wrap::{UNib32, UVlq32Backfill};
        let len = |path: &[u32], kind| {
            let path = path.iter().map(|id| ResourceIndex::new(UNib32(*id)));
            let request = RequestOwned {
                seq: UVlq32Backfill(1),
                priority: crate::Priority::NORMAL.to_wire(),
                context: None,
                path_kind: PathKindOwned::Absolute {
                    path: path.collect(),
                },
                kind,
            };
            request.to_ww_bytes_owned().unwrap().len()
        };
        let call = || RequestKindOwned::Call {
            args: TailBytesOwned(vec![]),
        };
        // without tags, then with one for each slot
        for (kind, one_slot, two_slots) in
            [(call(), (9, 16), (10, 26)), (write(), (11, 19), (12, 28))]
        {
            let one = [3, 1, 2];
            let two = [3, 1, 2, 1, 4];
            let tagged = kind.clone().in_mount(tag(1));
            let twice = tagged.clone().in_mount(tag(2));
            assert_eq!((len(&one, kind.clone()), len(&one, tagged)), one_slot);
            assert_eq!((len(&two, kind), len(&two, twice)), two_slots);
        }
    }

    #[test]
    fn a_tag_is_the_start_of_the_hash_without_docs() {
        use wire_weaver::ww_version::{ApiHashOwned, ApiHashPairOwned};
        let pair = |hash: &[u8]| ApiHashPairOwned {
            no_docs: ApiHashOwned {
                hash: hash.to_vec(),
            },
            with_docs: ApiHashOwned { hash: vec![9; 8] },
        };
        assert_eq!(
            ApiTag::of_owned(&pair(&[1, 2, 3, 4, 5, 6, 7, 8])),
            Some(tag(1))
        );
        assert_eq!(tag(1).to_ww_bytes_owned().unwrap(), [1, 2, 3, 4]);
        assert_eq!(std::format!("{:?}", tag(1)), "ApiTag(01020304)");
        assert_eq!(ApiTag::of_owned(&pair(&[1, 2, 3])), None);
        let short = ApiHashPair {
            no_docs: ApiHash::new(&[1, 2, 3]),
            with_docs: ApiHash::new(&[9; 8]),
        };
        assert_eq!(ApiTag::of(&short), None);
    }

    /// It compiles: the hash of a request kind doesn't go round in circles.
    #[test]
    fn a_request_has_a_wire_hash() {
        const REQUEST_KIND: Option<u64> = <RequestKind<'_> as WireHash>::WIRE_HASH;
        const EXTENDED_KIND: Option<u64> = <ExtendedKind<'_> as WireHash>::WIRE_HASH;
        assert_ne!(REQUEST_KIND, named("RequestKind"));
        assert!(EXTENDED_KIND.is_some());
    }

    #[test]
    fn a_kind_cut_off_in_a_layer_is_an_error() {
        let bytes = layers(2, write());
        // the number of the outer kinds and a part of the tag
        let kind = RequestKind::from_ww_bytes(&bytes[..3]).unwrap();
        assert!(kind.innermost().is_err());
        assert!(!kind.can_wait());
    }

    #[test]
    fn a_hold_in_a_mounted_api_is_none_of_this_one() {
        let hold = RequestKindOwned::from_hold(HoldOpOwned::Describe);
        assert!(hold.hold().is_some());
        let inside = hold.in_mount(tag(1));
        assert!(inside.hold().is_none());
        let bytes = inside.to_ww_bytes_owned().unwrap();
        let kind = RequestKind::from_ww_bytes(&bytes).unwrap();
        assert!(kind.hold().is_none());
        assert!(kind.innermost().unwrap().hold().is_some());
        // neither runs later than it arrives
        assert!(!kind.can_wait());
    }

    /// The time is around the wrapper; inside it is refused, not followed.
    #[test]
    fn a_time_goes_around_the_wrapper() {
        let at = |kind| RequestKindOwned::At {
            t: timed::AT_ONCE,
            kind: Box::new(kind),
        };
        let bytes = write().in_mount(tag(1)).to_ww_bytes_owned().unwrap();
        assert!(RequestKind::from_ww_bytes(&bytes).unwrap().can_wait());
        let bytes = at(write()).in_mount(tag(1)).to_ww_bytes_owned().unwrap();
        let kind = RequestKind::from_ww_bytes(&bytes).unwrap();
        assert!(!kind.can_wait());
        let RequestKindOwned::Extended { op } = kind.make_owned().unwrap() else {
            panic!("an extended request");
        };
        let ExtendedKindOwned::InMount { kind, .. } = *op else {
            panic!("a request into a slot");
        };
        assert!(matches!(
            *kind,
            RequestKindOwned::Unknown(timed::AT_DISCRIMINANT)
        ));
    }

    /// `kind` as a dispatcher of an API with mount slots gets it.
    fn served(kind: RequestKindOwned) -> (RequestKindOwned, Option<ApiTag>) {
        let request = crate::RequestOwned {
            seq: wire_weaver::shrink_wrap::UVlq32Backfill(1),
            priority: wire_weaver::Priority::NORMAL.to_wire(),
            context: None,
            path_kind: crate::PathKindOwned::Absolute { path: vec![] },
            kind,
        };
        let bytes = request.to_ww_bytes_owned().unwrap();
        let request = crate::Request::from_ww_bytes(&bytes).unwrap();
        let plain = request.clone().at_once().unwrap();
        let (opened, api) = request.at_once_in_mount().unwrap();
        let is_refused = matches!(plain.kind, RequestKind::Unknown(EXTENDED_DISCRIMINANT));
        assert!(
            api.is_none() || is_refused,
            "a server without slots takes no tag"
        );
        (opened.kind.make_owned().unwrap(), api)
    }

    #[test]
    fn a_dispatcher_with_slots_takes_off_one_layer() {
        assert!(matches!(
            served(write()),
            (RequestKindOwned::Write { .. }, None)
        ));
        let (kind, api) = served(write().in_mount(tag(1)));
        assert!(matches!(kind, RequestKindOwned::Write { .. }));
        assert_eq!(api, Some(tag(1)));
        // the inner slot's wrapper stays on
        let (kind, api) = served(write().in_mount(tag(2)).in_mount(tag(1)));
        assert_eq!(api, Some(tag(1)));
        let (kind, api) = served(kind);
        assert!(matches!(kind, RequestKindOwned::Write { .. }));
        assert_eq!(api, Some(tag(2)));
    }

    #[test]
    fn a_dispatcher_with_slots_opens_a_timed_request_that_is_due() {
        let at = |t, kind| RequestKindOwned::At {
            t: ww_si::origins::UnixMicros::from_raw(t),
            kind: Box::new(kind),
        };
        let twice = || write().in_mount(tag(2)).in_mount(tag(1));
        let (kind, api) = served(at(0, twice()));
        assert_eq!(api, Some(tag(1)));
        assert!(matches!(
            served(kind),
            (RequestKindOwned::Write { .. }, Some(inner)) if inner == tag(2)
        ));
        // not due, not to be kept, and a time inside of a wrapper
        for kind in [
            at(1, twice()),
            at(0, RequestKindOwned::Introspect.in_mount(tag(1))),
        ] {
            assert!(matches!(
                served(kind),
                (RequestKindOwned::Unknown(timed::AT_DISCRIMINANT), None)
            ));
        }
        assert!(matches!(
            served(at(0, write()).in_mount(tag(1))),
            (RequestKindOwned::Unknown(timed::AT_DISCRIMINANT), Some(_))
        ));
    }

    #[test]
    fn a_dispatcher_with_slots_takes_no_hold() {
        let hold = || RequestKindOwned::from_hold(HoldOpOwned::Describe);
        assert!(matches!(
            served(hold()),
            (RequestKindOwned::Unknown(EXTENDED_DISCRIMINANT), None)
        ));
        assert!(matches!(
            served(hold().in_mount(tag(1))),
            (RequestKindOwned::Unknown(EXTENDED_DISCRIMINANT), Some(_))
        ));
    }
}
