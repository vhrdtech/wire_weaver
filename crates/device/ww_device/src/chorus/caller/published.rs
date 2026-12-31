//! What other nodes publish (CLT-130): the newest value of each, in a `static` of the firmware.

use core::cell::RefCell;
use core::future::poll_fn;
use core::task::Poll;

use critical_section::Mutex;
use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use wire_weaver::ww_version::{GlobalTypeId, WireVersion};
use ww_chorus::caller;
use ww_chorus::ww_chorus_api::NodeId;

use super::sealed;
use crate::client::WakerCell;

/// A property of a role, by its place in the bus API: the generated `robot::joint::ANGLE`.
pub struct BusItem<T> {
    gid: GlobalTypeId,
    path: &'static [u32],
    needs: WireVersion,
    value: core::marker::PhantomData<fn() -> T>,
}

impl<T> BusItem<T> {
    /// The property at `path` of the trait `gid`, from nodes built for the line of `needs` and at least its revision.
    pub const fn new(gid: GlobalTypeId, path: &'static [u32], needs: WireVersion) -> Self {
        Self {
            gid,
            path,
            needs,
            value: core::marker::PhantomData,
        }
    }
}

/// Takes the publications a server's loop receives.
pub trait Listener: sealed::Sealed + Sync {
    /// A message from `node`; `wire` is the bus API version it was built for, as far as it is known.
    #[doc(hidden)]
    fn hear(&self, node: NodeId, wire: Option<WireVersion>, message: &[u8]);
}

struct Values<T, const NODES: usize> {
    of: [Option<(NodeId, T)>; NODES],
    /// The place of the newest one that no task took notice of yet.
    newest: Option<usize>,
    /// Values of nodes there is no place for, and malformed ones.
    dropped: u16,
}

/// The newest value of a property from each of `NODES` nodes that publish it, a `static` of the firmware given to
/// `with_caller`.
///
/// A node takes a place with its first publication and keeps it. A value replaces the one before, read or not. One
/// that can't be decoded is dropped, as is one of a node known to be built for a bus API without the item: a node tells
/// what it was built for when it is asked something.
pub struct Published<T: 'static, const NODES: usize> {
    item: BusItem<T>,
    values: Mutex<RefCell<Values<T, NODES>>>,
    waiting: WakerCell,
}

impl<T: Copy, const NODES: usize> Published<T, NODES> {
    /// Nothing yet of `item`.
    pub const fn new(item: BusItem<T>) -> Self {
        const { assert!(NODES > 0, "it keeps the value of one node at least") };
        Self {
            item,
            values: Mutex::new(RefCell::new(Values {
                of: [const { None }; NODES],
                newest: None,
                dropped: 0,
            })),
            waiting: WakerCell::new(),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Values<T, NODES>) -> R) -> R {
        critical_section::with(|cs| f(&mut self.values.borrow_ref_mut(cs)))
    }

    /// The newest value of `node`, `None` as long as it published none.
    pub fn get(&self, node: NodeId) -> Option<T> {
        self.with(|values| {
            let mut of = values.of.iter().flatten();
            of.find(|(from, _)| *from == node).map(|(_, value)| *value)
        })
    }

    /// Waits for a value that came after the last call, of any node. Several since then give the newest one.
    ///
    /// One task waits; of two the later one is woken. The future can be dropped at any time.
    pub async fn changed(&self) -> (NodeId, T) {
        poll_fn(|cx| {
            self.waiting.set(cx);
            let newest = self.with(|values| {
                let at = values.newest.take()?;
                *values.of.get(at)?
            });
            newest.map_or(Poll::Pending, Poll::Ready)
        })
        .await
    }

    /// How many values were dropped since the start: malformed ones, and those of nodes past `NODES`.
    pub fn dropped(&self) -> u16 {
        self.with(|values| values.dropped)
    }
}

impl<T, const NODES: usize> sealed::Sealed for Published<T, NODES> {}

impl<T, const NODES: usize> Listener for Published<T, NODES>
where
    T: Copy + Send + for<'i> DeserializeShrinkWrap<'i>,
{
    fn hear(&self, node: NodeId, wire: Option<WireVersion>, message: &[u8]) {
        let Some(data) = caller::published(message, self.item.gid, self.item.path) else {
            return;
        };
        let needs = self.item.needs;
        let is_other =
            |wire: WireVersion| wire.line.0 != needs.line.0 || wire.revision.0 < needs.revision.0;
        if wire.is_some_and(is_other) {
            return;
        }
        let value = T::from_ww_bytes(data).ok();
        self.with(|values| {
            let is_its = |place: &Option<(NodeId, T)>| place.is_some_and(|(from, _)| from == node);
            let place = values.of.iter().position(is_its);
            let place = place.or_else(|| values.of.iter().position(Option::is_none));
            match (place, value) {
                (Some(place), Some(value)) => {
                    values.of[place] = Some((node, value));
                    values.newest = Some(place);
                }
                _ => values.dropped = values.dropped.saturating_add(1),
            }
        });
        self.waiting.wake();
    }
}
