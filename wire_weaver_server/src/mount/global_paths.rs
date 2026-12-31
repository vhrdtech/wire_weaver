//! Global trait paths into mount slots (SRV-77).
//!
//! A server knows nothing of what is mounted in its slots but what the backends tell it: their introspection data,
//! learned when a slot comes `Up`. A global path (`PathKind::GlobalFull`, `GlobalCompact`, API-20) to a trait the
//! server's own tree doesn't have is looked up in the mounted APIs, and the request goes on with the front's
//! absolute path into the slot, which the generated dispatch routes to the slot's handler like any other.
//!
//! Order: the server's own tree first, then the slots in path order (depth first, in id order, an element of
//! `mounts!` by its index). Mounting a backend never changes where a trait of the server's own resolves. Inside a
//! mounted API, a trait is found as the backend's own server would find it ([ApiBundleOwned::trait_path]): the first
//! one depth first, never under a resource array, in a protocol compatible version of its crate.

use std::collections::BTreeMap;
use std::sync::Arc;

use wire_weaver::authorize::Passed;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, RefBox, UNib32};
use wire_weaver::ww_api::mount::LoadCount;
use wire_weaver::ww_version::{FullVersionOwned, VersionOwned};
use ww_client_server::extended::ExtendedKind;
use ww_client_server::mount::{ApiTag, MOUNT_LAYERS_MAX, RewriteError, request_at};
use ww_client_server::{PathKind, Request, RequestKind, ResourceIndex};
use ww_self::{ApiBundleOwned, ApiLevelOwned};

/// The traits of the APIs mounted in a server's slots, for global paths into them.
#[derive(Debug, Clone)]
pub struct MountedTraits {
    /// The server's own API, whose traits come first.
    own: Arc<ApiBundleOwned>,
    /// The mounted APIs by the path of their slot's `api`: in path order, which is depth first in id order.
    slots: BTreeMap<Vec<u32>, Learned>,
}

/// A mounted API and the tag of requests built for it.
#[derive(Debug, Clone)]
struct Learned {
    /// `None` when the backend tells no introspection data, or too much.
    api: Option<Arc<ApiBundleOwned>>,
    tag: ApiTag,
    /// The load the slot's presence counts, `None` until the slot is up.
    load: Option<LoadCount>,
}

/// A request that goes into a slot of the server's own.
pub(super) struct Entered {
    /// The front's absolute path.
    pub path: Vec<u32>,
    /// The slot, and what is behind it.
    pub module: Passed,
    /// The APIs the request names, of the outermost slot first.
    pub tags: Vec<ApiTag>,
    /// It asks which API is there: the root of one is introspected.
    pub asks_which: bool,
}

impl Entered {
    /// Whether the slot's API isn't the one the request was built for, or the request doesn't say for which. An
    /// `Introspect` at the slot's `api` needn't say: it asks which API is there.
    pub fn is_for_other_api(&self) -> bool {
        let asks_here =
            self.asks_which && self.tags.is_empty() && self.path.len() == self.module.at;
        !asks_here && self.tags.first().copied() != self.module.tag
    }
}

impl MountedTraits {
    /// The traits of a server whose own API is `own`, with nothing mounted yet.
    pub fn new(own: Arc<ApiBundleOwned>) -> Self {
        Self {
            own,
            slots: BTreeMap::new(),
        }
    }

    /// A backend came up in the slot whose `api` is at `api_path` and serves `api`, its learned introspection data
    /// (with the types it left out put back): it replaces what was mounted there. `tag` is of the hash the slot's
    /// presence announces: what requests into the slot carry (SRV-129).
    pub fn mount(&mut self, api_path: &[ResourceIndex], api: Arc<ApiBundleOwned>, tag: ApiTag) {
        self.insert(api_path, Some(api), tag);
    }

    /// As [mount](Self::mount), for a backend whose API couldn't be learned: global paths don't reach into the slot,
    /// and requests into it still carry `tag`.
    pub(crate) fn mount_unlearned(&mut self, api_path: &[ResourceIndex], tag: ApiTag) {
        self.insert(api_path, None, tag);
    }

    fn insert(
        &mut self,
        api_path: &[ResourceIndex],
        api: Option<Arc<ApiBundleOwned>>,
        tag: ApiTag,
    ) {
        let load = None;
        self.slots.insert(ids(api_path), Learned { api, tag, load });
    }

    /// The slot whose `api` is at `api_path` counts `load` for the backend in it.
    pub(crate) fn set_load(&mut self, api_path: &[ResourceIndex], load: LoadCount) {
        if let Some(learned) = self.slots.get_mut(&ids(api_path)) {
            learned.load = Some(load);
        }
    }

    /// The slot whose `api` is at `api_path` has nothing mounted any more.
    pub fn unmount(&mut self, api_path: &[ResourceIndex]) {
        self.slots.remove(&ids(api_path));
    }

    /// Whether a backend is mounted at the slot whose `api` is at `path`.
    pub(super) fn has_slot(&self, path: &[u32]) -> bool {
        self.slots.contains_key(path)
    }

    /// The slot that `request` goes into, by its absolute path, or by a global one of a trait of the server's own that
    /// has the slot. `None` for any other request, and for one that doesn't decode, which others answer.
    pub(super) fn entered(&self, request: &[u8]) -> Option<Entered> {
        let request = Request::from_ww_bytes(request).ok()?;
        let path = self.path_in_own_tree(&request.path_kind)?;
        let (slot, learned) = self.slots.iter().find(|(slot, _)| path.starts_with(slot))?;
        Some(Entered {
            module: Passed {
                at: slot.len(),
                api: learned.api.clone(),
                tag: Some(learned.tag),
                load: learned.load,
            },
            path,
            tags: tags_of(&request.kind),
            asks_which: matches!(request.kind.innermost(), Ok(RequestKind::Introspect)),
        })
    }

    /// Whether `request` goes into a slot whose API here isn't the one the request was built for ([Entered]).
    #[cfg(test)]
    pub(crate) fn is_for_other_api(&self, request: &[u8]) -> bool {
        self.entered(request)
            .is_some_and(|entered| entered.is_for_other_api())
    }

    /// The front's absolute path of `path`: a global one is of a trait the server's own tree has, else `None`.
    fn path_in_own_tree(&self, path: &PathKind<'_>) -> Option<Vec<u32>> {
        let (mut front, below) = match (path, Wanted::of(path)) {
            (PathKind::Absolute { path }, _) => (Vec::new(), *path),
            (_, Some((wanted, from_trait))) => {
                let found = self
                    .own
                    .trait_path(|level, api| wanted.matches(level, api))?;
                (found, from_trait)
            }
            (_, None) => return None,
        };
        for id in below.iter() {
            front.push(id.ok()?.get().0);
        }
        Some(front)
    }

    /// The front's absolute path of the global path `path`, when it reaches into a mounted API: the slot's `api`,
    /// the trait's path in the backend, then the path from the trait. `None` for an absolute path, for a trait the
    /// server's own tree has (its dispatch or the client resolves it, as without mounts), and for one no mounted
    /// API has.
    pub fn resolve(&self, path: &PathKind<'_>) -> Option<Vec<ResourceIndex>> {
        self.resolve_tagged(path).map(|(path, _)| path)
    }

    /// [resolve](Self::resolve), with the tag of the API the path goes into.
    fn resolve_tagged(&self, path: &PathKind<'_>) -> Option<(Vec<ResourceIndex>, ApiTag)> {
        let (wanted, from_trait) = Wanted::of(path)?;
        if self
            .own
            .trait_path(|level, api| wanted.matches(level, api))
            .is_some()
        {
            return None;
        }
        let (slot, tag, found) = self.slots.iter().find_map(|(slot, learned)| {
            learned
                .api
                .as_ref()?
                .trait_path(|level, api| wanted.matches(level, api))
                .map(|found| (slot, learned.tag, found))
        })?;
        let mut front: Vec<ResourceIndex> = slot
            .iter()
            .chain(found.iter())
            .map(|id| ResourceIndex::new(UNib32(*id)))
            .collect();
        for id in from_trait.iter() {
            front.push(id.ok()?);
        }
        Some((front, tag))
    }

    /// The request in `request` with the front's absolute path into a slot instead of its global path, written into
    /// `buf` ([MountedTraits::resolve]), built for the API there: its ids come from that one, so it carries its tag
    /// (SRV-129). `None` when it stays as it is.
    ///
    /// # Errors
    ///
    /// [RewriteError::Unreadable] when `request` isn't a request, [RewriteError::TooBig] when the rewritten one
    /// doesn't fit `buf`.
    pub fn request_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, RewriteError> {
        let decoded = Request::from_ww_bytes(request).map_err(RewriteError::Unreadable)?;
        match self.resolve_tagged(&decoded.path_kind) {
            Some((path, tag)) => tagged_at(&decoded, tag, &path, buf).map(Some),
            None => Ok(None),
        }
    }
}

/// The APIs `kind` says it was built for in the slots it goes into, the outermost first, also when it waits for a time.
fn tags_of(kind: &RequestKind<'_>) -> Vec<ApiTag> {
    let mut tags = Vec::new();
    let mut kind = match kind {
        RequestKind::At { kind, .. } => match kind.read() {
            Ok(kind) => kind,
            Err(_) => return tags,
        },
        kind => kind.clone(),
    };
    // a time in a time is never valid, and not followed
    while let RequestKind::Extended { op } = &kind {
        let Ok(ExtendedKind::InMount { api, kind: inside }) = op.read() else {
            break;
        };
        if tags.len() == MOUNT_LAYERS_MAX {
            break;
        }
        tags.push(api);
        let Ok(inside) = inside.read() else {
            break;
        };
        // a commit's load is right inside of its slot's tag
        kind = match inside.in_load() {
            Ok(Some((_, inside))) => inside,
            _ => inside,
        };
    }
    tags
}

/// `request` at `path`, built for the API `tag`, written into `buf`. The time of a timed request stays outside, where
/// the queue of the server that runs it reads it.
fn tagged_at<'b>(
    request: &Request<'_>,
    tag: ApiTag,
    path: &[ResourceIndex],
    buf: &'b mut [u8],
) -> Result<&'b [u8], RewriteError> {
    if let RequestKind::At { t, kind } = &request.kind {
        let kind = kind.read().map_err(RewriteError::Unreadable)?;
        let op = ExtendedKind::InMount {
            api: tag,
            kind: RefBox::new(&kind),
        };
        let kind = RequestKind::Extended {
            op: RefBox::new(&op),
        };
        let kind = RequestKind::At {
            t: *t,
            kind: RefBox::new(&kind),
        };
        return with_kind_at(request, kind, path, buf);
    }
    let op = ExtendedKind::InMount {
        api: tag,
        kind: RefBox::new(&request.kind),
    };
    let kind = RequestKind::Extended {
        op: RefBox::new(&op),
    };
    with_kind_at(request, kind, path, buf)
}

/// `request` with `kind` instead of its own, at `path`, written into `buf`.
fn with_kind_at<'b>(
    request: &Request<'_>,
    kind: RequestKind<'_>,
    path: &[ResourceIndex],
    buf: &'b mut [u8],
) -> Result<&'b [u8], RewriteError> {
    let mut request = request.clone();
    request.kind = kind;
    request_at(&request, path, buf)
}

fn ids(path: &[ResourceIndex]) -> Vec<u32> {
    path.iter().map(|id| id.get().0).collect()
}

/// The trait a global path asks for.
enum Wanted<'a> {
    /// By crate, version and trait name.
    Full {
        gid: FullVersionOwned,
        trait_name: &'a str,
    },
    /// By `ww_global` id and the version of its crate.
    Compact { id: u32, version: VersionOwned },
}

impl<'a> Wanted<'a> {
    /// The trait `path` asks for and the path from it; `None` for an absolute path.
    fn of(
        path: &PathKind<'a>,
    ) -> Option<(Self, wire_weaver::shrink_wrap::RefVec<'a, ResourceIndex>)> {
        match path {
            PathKind::Absolute { .. } => None,
            PathKind::GlobalCompact {
                gid,
                path_from_trait,
            } => Some((
                Wanted::Compact {
                    id: gid.gid.id.0,
                    version: VersionOwned::new(gid.major.0, gid.minor.0, gid.patch.0),
                },
                *path_from_trait,
            )),
            PathKind::GlobalFull {
                gid,
                trait_name,
                path_from_trait,
            } => Some((
                Wanted::Full {
                    gid: gid.make_owned(),
                    trait_name,
                },
                *path_from_trait,
            )),
        }
    }

    /// `level` of `api` is the trait asked for, in a protocol compatible version of its crate.
    fn matches(&self, level: &ApiLevelOwned, api: &ApiBundleOwned) -> bool {
        let Ok(have) = api.crate_version(level.crate_idx.0) else {
            return false;
        };
        match self {
            Wanted::Full { gid, trait_name } => {
                level.trait_name == *trait_name && have.is_protocol_compatible(gid)
            }
            Wanted::Compact { id, version } => {
                level.compact_id.map(|c| c.0) == Some(*id)
                    && have.is_protocol_compatible(&FullVersionOwned::new(
                        have.crate_id.clone(),
                        version.clone(),
                    ))
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use wire_weaver::shrink_wrap::{RefVec, SerializeShrinkWrapOwned, UVlq32Backfill};
    use wire_weaver::ww_version::{
        ApiHash, ApiHashPair, CompactVersion, FullVersion, GlobalTypeId, Version,
    };
    use ww_client_server::{PathKindOwned, RequestKindOwned, RequestOwned, resource_path};
    use ww_self::{ApiItemKindOwned, ApiItemOwned, Multiplicity, TypeOwned};

    use super::*;

    fn item(id: u32, ident: &str, kind: ApiItemKindOwned) -> ApiItemOwned {
        ApiItemOwned {
            id: UNib32(id),
            kind,
            multiplicity: Multiplicity::Flat,
            since: None,
            ident: ident.to_owned(),
            docs: vec![],
            optional: None,
            meta: None,
            identity: None,
        }
    }

    fn level(
        crate_idx: u32,
        name: &str,
        compact: Option<u32>,
        items: Vec<ApiItemOwned>,
    ) -> ApiLevelOwned {
        ApiLevelOwned {
            docs: vec![],
            crate_idx: UNib32(crate_idx),
            trait_name: name.to_owned(),
            items,
            compact_id: compact.map(UNib32),
            meta: None,
        }
    }

    fn trait_item(id: u32, ident: &str, trait_idx: u32) -> ApiItemOwned {
        item(
            id,
            ident,
            ApiItemKindOwned::Trait {
                trait_idx: UNib32(trait_idx),
                omitted: None,
            },
        )
    }

    fn bundle(
        root: ApiLevelOwned,
        traits: Vec<ApiLevelOwned>,
        crates: &[(&str, u32)],
    ) -> Arc<ApiBundleOwned> {
        Arc::new(ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: ww_self::VERSION,
            root,
            types: vec![],
            traits: traits
                .into_iter()
                .map(|level| ww_self::ApiLevelLocationOwned::InLine {
                    crate_idx: level.crate_idx,
                    level,
                })
                .collect(),
            ext_crates: crates
                .iter()
                .map(|(id, minor)| {
                    FullVersionOwned::new((*id).to_owned(), VersionOwned::new(0, *minor, 1))
                })
                .collect(),
            root_omitted: None,
            wire: None,
            ext_wire: None,
            settings: None,
            moved_types: None,
            detail: None,
            short_name: None,
            bus: None,
        })
    }

    fn mount() -> ApiItemKindOwned {
        ApiItemKindOwned::Mount {
            expects: None,
            presence_ty: TypeOwned::OutOfLine {
                type_idx: UNib32(0),
            },
        }
    }

    /// `Tv`: `mount!(hub)` at 0, `mounts!(ext)` at 1, `info: Info` at 2.
    pub(in crate::mount) fn tv() -> Arc<ApiBundleOwned> {
        bundle(
            level(
                0,
                "Tv",
                None,
                vec![
                    item(0, "hub", mount()),
                    item(1, "ext", mount()),
                    trait_item(2, "info", 0),
                ],
            ),
            vec![level(1, "Info", None, vec![])],
            &[("tv_api", 1), ("info_api", 2)],
        )
    }

    /// `Hub`: `player: Player` at 3 (compact id 77), `info: Info` at 4.
    fn hub() -> Arc<ApiBundleOwned> {
        bundle(
            level(
                0,
                "Hub",
                None,
                vec![trait_item(3, "player", 0), trait_item(4, "info", 1)],
            ),
            vec![
                level(1, "Player", Some(77), vec![]),
                level(2, "Info", None, vec![]),
            ],
            &[("hub_api", 1), ("player_api", 3), ("info_api", 2)],
        )
    }

    fn full<'a>(
        crate_id: &'a str,
        minor: u32,
        name: &'a str,
        from_trait: &'a [ResourceIndex],
    ) -> PathKind<'a> {
        PathKind::GlobalFull {
            gid: FullVersion::new(crate_id, Version::new(0, minor, 0)),
            trait_name: name,
            path_from_trait: RefVec::Slice { slice: from_trait },
        }
    }

    fn resolved(traits: &MountedTraits, path: &PathKind<'_>) -> Option<Vec<u32>> {
        traits.resolve(path).map(|p| ids(&p))
    }

    const HUB: [ResourceIndex; 2] = resource_path([0, 1]);

    /// The tag of the hub's API, and of another one.
    pub(in crate::mount) fn tags() -> [ApiTag; 2] {
        let tag = |hash: &'static [u8]| {
            ApiTag::of(&ApiHashPair {
                no_docs: ApiHash::new(hash),
                with_docs: ApiHash::new(&[]),
            })
            .expect("4 bytes")
        };
        [tag(&[1, 2, 3, 4]), tag(&[5, 6, 7, 8])]
    }

    #[test]
    fn global_path_reaches_into_a_mount() {
        let from = resource_path([1]);
        let player = full("player_api", 3, "Player", &from);
        let mut traits = MountedTraits::new(tv());
        assert_eq!(resolved(&traits, &player), None, "nothing mounted");
        traits.mount(&HUB, hub(), tags()[0]);
        assert_eq!(resolved(&traits, &player), Some(vec![0, 1, 3, 1]));
        // another minor before 1.0 is another protocol
        assert_eq!(
            resolved(&traits, &full("player_api", 4, "Player", &from)),
            None
        );
        assert_eq!(
            resolved(&traits, &full("player_api", 3, "Missing", &from)),
            None
        );
        let compact = PathKind::GlobalCompact {
            gid: CompactVersion::new(GlobalTypeId { id: UNib32(77) }, 0, 3, 0),
            path_from_trait: RefVec::Slice { slice: &[] },
        };
        assert_eq!(resolved(&traits, &compact), Some(vec![0, 1, 3]));
        traits.unmount(&HUB);
        assert_eq!(resolved(&traits, &player), None, "unmounted");
        assert_eq!(resolved(&traits, &PathKind::absolute(&HUB)), None);
    }

    /// The server's own trait wins over a mounted one; among slots, the first in path order.
    #[test]
    fn own_tree_first_then_slots_in_path_order() {
        let mut traits = MountedTraits::new(tv());
        traits.mount(&resource_path([1, 2, 1]), hub(), tags()[1]);
        traits.mount(&HUB, hub(), tags()[0]);
        assert_eq!(resolved(&traits, &full("info_api", 2, "Info", &[])), None);
        assert_eq!(
            resolved(&traits, &full("player_api", 3, "Player", &[])),
            Some(vec![0, 1, 3])
        );
        traits.unmount(&HUB);
        assert_eq!(
            resolved(&traits, &full("player_api", 3, "Player", &[])),
            Some(vec![1, 2, 1, 3])
        );
    }

    fn request(path_kind: PathKindOwned, kind: RequestKindOwned) -> Vec<u8> {
        RequestOwned {
            seq: UVlq32Backfill(9),
            priority: wire_weaver::Priority::NORMAL.to_wire(),
            context: None,
            path_kind,
            kind,
        }
        .to_ww_bytes_owned()
        .expect("a request serializes")
    }

    #[test]
    fn request_gets_the_absolute_path_into_the_slot() {
        let request = |path_kind| request(path_kind, RequestKindOwned::Read);
        let mut traits = MountedTraits::new(tv());
        traits.mount(&HUB, hub(), tags()[0]);
        let global = request(PathKindOwned::GlobalFull {
            gid: FullVersionOwned::new("player_api".to_owned(), VersionOwned::new(0, 3, 0)),
            trait_name: "Player".to_owned(),
            path_from_trait: resource_path([2]).to_vec(),
        });
        let mut buf = [0u8; 64];
        let bytes = traits
            .request_into_mount(&global, &mut buf)
            .expect("rewritten")
            .expect("into the hub");
        let back = Request::from_ww_bytes(bytes).expect("a request");
        assert_eq!(back.seq.0, 9);
        let PathKind::Absolute { path } = &back.path_kind else {
            panic!("an absolute path");
        };
        assert_eq!(
            path.iter()
                .map(|id| id.unwrap().get().0)
                .collect::<Vec<_>>(),
            [0, 1, 3, 2]
        );
        let absolute = request(PathKindOwned::Absolute { path: HUB.to_vec() });
        assert_eq!(traits.request_into_mount(&absolute, &mut buf), Ok(None));
        assert!(traits.request_into_mount(&[0xff], &mut buf).is_err());
    }

    /// The ids of a global path come from the API mounted now, so the request is one built for it. A time stays
    /// outside, a tag for a slot further in stays inside.
    #[test]
    fn a_rerouted_request_carries_the_tag_of_its_slot() {
        let [hub_tag, inner_tag] = tags();
        let mut traits = MountedTraits::new(tv());
        traits.mount(&HUB, hub(), hub_tag);
        let at = |kind| RequestKindOwned::At {
            t: ww_client_server::timed::AT_ONCE,
            kind: Box::new(kind),
        };
        let read = || RequestKindOwned::Read;
        for (sent, expected) in [
            (read(), read().in_mount(hub_tag)),
            (at(read()), at(read().in_mount(hub_tag))),
            (
                read().in_mount(inner_tag),
                read().in_mount(inner_tag).in_mount(hub_tag),
            ),
        ] {
            let global = PathKindOwned::GlobalFull {
                gid: FullVersionOwned::new("player_api".to_owned(), VersionOwned::new(0, 3, 0)),
                trait_name: "Player".to_owned(),
                path_from_trait: vec![],
            };
            let mut buf = [0u8; 64];
            let bytes = traits
                .request_into_mount(&request(global, sent), &mut buf)
                .expect("rewritten")
                .expect("into the hub");
            let absolute = PathKindOwned::Absolute {
                path: resource_path([0, 1, 3]).to_vec(),
            };
            let mut expected = request(absolute, expected);
            // the rewritten request has its seq in the shortest form
            let expected = Request::set_seq(&mut expected, 9).expect("room for the seq");
            assert_eq!(bytes, expected);
            assert!(!traits.is_for_other_api(bytes));
        }
    }

    /// What goes into the slot says for which API; only the question which one is there needn't.
    #[test]
    fn requests_for_another_api_are_told_apart() {
        let [hub_tag, other_tag] = tags();
        let mut traits = MountedTraits::new(tv());
        let other = |traits: &MountedTraits, path: &[u32], kind| {
            let path = path.iter().map(|id| ResourceIndex::new(UNib32(*id)));
            let path_kind = PathKindOwned::Absolute {
                path: path.collect(),
            };
            traits.is_for_other_api(&request(path_kind, kind))
        };
        let read = || RequestKindOwned::Read;
        let at = |kind| RequestKindOwned::At {
            t: ww_client_server::timed::AT_ONCE,
            kind: Box::new(kind),
        };
        assert!(!other(&traits, &[0, 1, 4], read()), "nothing is learned");
        traits.mount(&HUB, hub(), hub_tag);
        for path in [&[0, 1][..], &[0, 1, 4]] {
            assert!(!other(&traits, path, read().in_mount(hub_tag)));
            assert!(!other(&traits, path, at(read().in_mount(hub_tag))));
            assert!(other(&traits, path, read()));
            assert!(other(&traits, path, at(read())));
            assert!(other(&traits, path, read().in_mount(other_tag)));
            // the outermost tag counts, not one for a slot inside the hub
            let nested = read().in_mount(hub_tag).in_mount(other_tag);
            assert!(other(&traits, path, nested));
        }
        assert!(!other(&traits, &[0, 1], RequestKindOwned::Introspect));
        assert!(other(&traits, &[0, 1, 4], RequestKindOwned::Introspect));
        // the slot's presence and the server's own items
        assert!(!other(&traits, &[0, 0], read()));
        assert!(!other(&traits, &[2], read()));
        assert!(!traits.is_for_other_api(&[0xff]));
    }

    /// A slot in a trait of the server's own is reached by that trait's global path too.
    #[test]
    fn a_global_path_of_the_servers_own_is_checked() {
        let [hub_tag, other_tag] = tags();
        let own = bundle(
            level(0, "Tv", None, vec![trait_item(5, "rack", 0)]),
            vec![level(1, "Rack", Some(78), vec![item(0, "hub", mount())])],
            &[("tv_api", 1), ("rack_api", 2)],
        );
        let mut traits = MountedTraits::new(own);
        traits.mount(&resource_path([5, 0, 1]), hub(), hub_tag);
        let full = |below: &[u32]| PathKindOwned::GlobalFull {
            gid: FullVersionOwned::new("rack_api".to_owned(), VersionOwned::new(0, 2, 0)),
            trait_name: "Rack".to_owned(),
            path_from_trait: below
                .iter()
                .map(|id| ResourceIndex::new(UNib32(*id)))
                .collect(),
        };
        let other = |below: &[u32], kind| traits.is_for_other_api(&request(full(below), kind));
        let read = || RequestKindOwned::Read;
        assert!(!other(&[0, 1, 4], read().in_mount(hub_tag)));
        assert!(other(&[0, 1, 4], read().in_mount(other_tag)));
        assert!(other(&[0, 1, 4], read()));
        assert!(!other(&[0, 1], RequestKindOwned::Introspect));
        assert!(!other(&[0, 0], read()), "the slot's presence");
    }

    /// A backend whose API isn't learned has a tag all the same.
    #[test]
    fn requests_into_an_unlearned_api_are_checked() {
        let [hub_tag, other_tag] = tags();
        let mut traits = MountedTraits::new(tv());
        traits.mount_unlearned(&HUB, hub_tag);
        let other = |kind| {
            let path_kind = PathKindOwned::Absolute {
                path: resource_path([0, 1, 4]).to_vec(),
            };
            traits.is_for_other_api(&request(path_kind, kind))
        };
        assert!(!other(RequestKindOwned::Read.in_mount(hub_tag)));
        assert!(other(RequestKindOwned::Read.in_mount(other_tag)));
        assert!(other(RequestKindOwned::Read));
        let path_kind = PathKindOwned::Absolute {
            path: resource_path([0, 1, 4]).to_vec(),
        };
        let entered = traits.entered(&request(path_kind, RequestKindOwned::Read));
        let module = entered.expect("into the slot").module;
        assert!(module.api.is_none(), "no items for the hook");
        assert_eq!(
            resolved(&traits, &full("player_api", 3, "Player", &[])),
            None
        );
    }
}
