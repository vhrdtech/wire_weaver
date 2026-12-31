//! What is mounted in a slot (CLT-84), reached by name as [`DynResource::walk_mounted`] does for the `ww` commands:
//! `dev.hub.lamp` and `dev.hub.api.lamp` are the lamp of the API mounted at `hub`, `dev.hub.presence` is the slot's own.
//!
//! Each look into a slot reads its presence first, so it finds the module that is there now. The resources it gives use
//! a [`Conn`] of their own, on the slot's [`MountView`]: calls, streams, observers and armings take it as any other.

use crate::locked::Locked;
use crate::tree::{Node, conn as connected, wrap};
use crate::{Conn, SlotChanged, SlotEmpty, WireWeaverError, client_err};
use pyo3::prelude::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wire_weaver_client::ww_client_server::ErrorKindOwned;
use wire_weaver_client::ww_self::{ApiItemKindOwned, mount as slot};
use wire_weaver_client::ww_version::{ApiHashOwned, FullVersionOwned};
use wire_weaver_client::{
    DeviceApiInfo, DynClient, DynResource, DynResourceKind, Error, MountPresenceOwned, MountView,
};

/// How many slots deep a mounted API is looked into: a device that mounts itself would never end.
const DEPTH_MAX: usize = 8;

/// The slots of one API, on its [`Conn`].
#[derive(Default)]
pub(crate) struct Mounts {
    /// The slot whose mounted API the [`Conn`] is for, `None` for the device's own.
    inside: Option<Inside>,
    /// The slots looked into so far, by path: one view each, which follows its slot.
    seen: Mutex<BTreeMap<String, Seen>>,
}

/// The mounted API a [`Conn`] is for.
struct Inside {
    view: MountView,
    hash: ApiHashOwned,
    depth: usize,
}

struct Seen {
    view: MountView,
    /// For the API found there last.
    conn: Option<Arc<Conn>>,
}

/// An API found in a slot.
pub(crate) struct Mounted {
    /// Its crate and version.
    pub(crate) api: FullVersionOwned,
    pub(crate) conn: Arc<Conn>,
    /// Its root, an error when it sends no introspection data.
    pub(crate) root: PyResult<DynResource>,
}

impl Mounts {
    /// Refuses `res`, a resource of the mounted API this is for, once another API is mounted there: its path and types
    /// would reach something else.
    pub(crate) fn check(&self, res: &DynResource) -> PyResult<()> {
        let Some(inside) = &self.inside else {
            return Ok(());
        };
        if api_hash(&inside.view.commander().device_api_info()) == &inside.hash {
            return Ok(());
        }
        Err(SlotChanged::new_err(format!(
            "'{}' belongs to an API that was replaced in its slot: take it from the device again",
            res.path()
        )))
    }

    /// The [`Mounts`] of the API with `hash` that `view` shows, in a slot of the API this is for.
    fn below(&self, view: MountView, hash: ApiHashOwned) -> Self {
        let depth = self.depth() + 1;
        Mounts {
            inside: Some(Inside { view, hash, depth }),
            seen: Mutex::default(),
        }
    }

    fn depth(&self) -> usize {
        self.inside.as_ref().map_or(0, |inside| inside.depth)
    }
}

fn api_hash(info: &DeviceApiInfo) -> &ApiHashOwned {
    &info.user_api_hash.no_docs
}

/// Whether the device answered that nothing is mounted where the request went.
pub(crate) fn is_empty(e: &Error) -> bool {
    matches!(e, Error::RemoteError(e) if matches!(e.kind, ErrorKindOwned::Unavailable))
}

/// Whether `res` is one slot: a `mount!`, or an element of a `mounts!`.
pub(crate) fn is_slot(res: &DynResource) -> bool {
    res.item()
        .is_some_and(|item| matches!(item.kind, ApiItemKindOwned::Mount { .. }))
        && matches!(res.kind(), Ok(DynResourceKind::Level(_)))
}

/// Looks into `slot`, a resource of `conn`'s API: what is mounted there now, `None` when nothing is.
pub(crate) fn enter(
    py: Python<'_>,
    slot: &DynResource,
    conn: &Arc<Conn>,
) -> PyResult<Option<Mounted>> {
    conn.mounts.check(slot)?;
    if conn.mounts.depth() >= DEPTH_MAX {
        return Err(WireWeaverError::new_err(format!(
            "'{}' is more than {DEPTH_MAX} mounted APIs deep",
            slot.path()
        )));
    }
    let known = conn
        .mounts
        .seen
        .locked(py)
        .get(slot.path())
        .map(|s| s.view.clone());
    let looked = py.detach(|| {
        // a view follows its slot on the runtime
        let _guard = conn.runtime.enter();
        match known {
            Some(view) => {
                let presence = view.learn_blocking()?;
                Ok((view, presence))
            }
            None => {
                let view = slot.mount_slot(conn.client.cmd())?.view_blocking()?;
                let presence = view.status().borrow().clone();
                Ok((view, presence))
            }
        }
    });
    let (view, presence) = match looked {
        Ok(looked) => looked,
        // it went while its API was read
        Err(e) if is_empty(&e) => return Ok(None),
        Err(e) => return Err(client_err(e)),
    };
    let mut seen = conn.mounts.seen.locked(py);
    // another thread that looked first has its view here: that one stays
    let seen = seen
        .entry(slot.path().to_owned())
        .or_insert_with(|| Seen { view, conn: None });
    let MountPresenceOwned::Up { api, hash, .. } = presence else {
        return Ok(None);
    };
    let same = |c: &&Arc<Conn>| {
        let inside = c.mounts.inside.as_ref();
        inside.is_some_and(|inside| inside.hash == hash.no_docs)
    };
    let inner = match seen.conn.as_ref().filter(same) {
        Some(inner) => inner.clone(),
        None => {
            let inner = Arc::new(Conn {
                client: DynClient::sharing(seen.view.commander()),
                runtime: conn.runtime,
                timeout: conn.timeout,
                mounts: conn.mounts.below(seen.view.clone(), hash.no_docs),
            });
            seen.conn = Some(inner.clone());
            inner
        }
    };
    Ok(Some(Mounted {
        api,
        root: slot.mounted_root(&seen.view).map_err(client_err),
        conn: inner,
    }))
}

/// The resource `name` of the API mounted in the slot `node`, or that API's root for `api`. `None` when `name` is to be
/// looked up in `node` itself: it is no slot, or `name` is the slot's own.
pub(crate) fn child(py: Python<'_>, node: &Node, name: &str) -> PyResult<Option<Py<PyAny>>> {
    let own = |name: &str| node.res.children().iter().any(|item| item.ident == name);
    // Python asks for names like `__deepcopy__` by itself: no reason to ask the device
    if !is_slot(&node.res) || own(name) || name.starts_with("__") {
        return Ok(None);
    }
    let conn = connected(&node.res, &node.conn)?;
    let Some(mounted) = enter(py, &node.res, conn)? else {
        return Err(SlotEmpty::new_err(format!(
            "nothing is mounted at '{}'",
            node.res.path()
        )));
    };
    let (root, conn) = (mounted.root?, Some(mounted.conn));
    if Some(name) == slot::item_name(slot::API) {
        return wrap(py, root, conn).map(Some);
    }
    Node { res: root, conn }.child(py, name).map(Some)
}

/// The API mounted in the slot `node`, with its root as a node: `None` when there is none to show.
fn shown(py: Python<'_>, node: &Node) -> Option<(FullVersionOwned, Node)> {
    if !is_slot(&node.res) {
        return None;
    }
    let mounted = enter(py, &node.res, node.conn.as_ref()?).ok()??;
    let root = Node {
        res: mounted.root.ok()?,
        conn: Some(mounted.conn),
    };
    Some((mounted.api, root))
}

/// The names `dir()` adds for the slot `node`: `api` and the mounted API's own.
pub(crate) fn names(py: Python<'_>, node: &Node) -> Vec<String> {
    let Some((_, root)) = shown(py, node) else {
        return vec![];
    };
    let mut names: Vec<_> = slot::item_name(slot::API)
        .map(str::to_owned)
        .into_iter()
        .collect();
    // the slot's own name wins
    let own = node.names();
    names.extend(root.names().into_iter().filter(|name| !own.contains(name)));
    names
}

/// What a level's tree says after a slot's signature: the crate and version mounted there, `(empty)`, or why it isn't
/// known. Nothing for another resource, offline, and for an array of slots.
pub(crate) fn note(py: Python<'_>, res: &DynResource, conn: Option<&Arc<Conn>>) -> String {
    let Some(conn) = conn.filter(|_| is_slot(res)) else {
        return String::new();
    };
    match enter(py, res, conn) {
        Ok(Some(mounted)) => format!(" (mounted: {:?})", mounted.api),
        Ok(None) => " (empty)".to_owned(),
        Err(e) => format!(" (not known: {})", e.value(py)),
    }
}

/// The mounted API's tree, indented, for the end of the slot `node`'s own.
pub(crate) fn tree(py: Python<'_>, node: &Node) -> String {
    let Some(conn) = node.conn.as_ref().filter(|_| is_slot(&node.res)) else {
        return String::new();
    };
    let root = match enter(py, &node.res, conn) {
        Ok(Some(Mounted {
            root: Ok(res),
            conn,
            ..
        })) => Node {
            res,
            conn: Some(conn),
        },
        Ok(Some(Mounted { root: Err(e), .. })) | Err(e) => {
            return format!("\n  api: not known: {}", e.value(py));
        }
        Ok(None) => return "\n  api: nothing is mounted".to_owned(),
    };
    let mut out = format!("\n  api: {}", root.res.bundle().root.trait_name);
    for line in root.tree(py).lines().skip(1) {
        out.push_str("\n  ");
        out.push_str(line);
    }
    out
}
