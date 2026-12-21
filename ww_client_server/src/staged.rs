//! Staged properties on the device (API-66): where a write waits for its commit, and the answer of a commit over
//! several handlers. The generated server of an API with `#[staged]` properties calls this; a firmware only keeps the
//! generated `StagedState`.
//!
//! Every type here is `const`-constructible and lives in the server's own state, a `static` on a firmware: nothing is
//! built on the stack and moved there.

use crate::dispatch::{Dispatch, WrAction, write_error_at};
use crate::{Error, ErrorKind, ResourceIndex, err_seq};
use wire_weaver::shrink_wrap::{BufWriter, buf_writer::BufWriterState};

/// Where a staged property is: the item ids on the way to it, `None` where an array's index goes.
pub type StagedAt = [Option<u32>];

/// Whether a commit of `path` reaches the property `at`: `path` is on the way to it, or names it.
pub fn covers(path: &[ResourceIndex], at: &StagedAt) -> bool {
    path.len() <= at.len()
        && path
            .iter()
            .zip(at)
            .all(|(index, id)| id.is_none_or(|id| id == index.get().0))
}

/// Every shadow holds the value of another element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ShadowsFull;

/// The staged values of one property: at most `K` elements of it at the same time, each found by its `D` array
/// indices. A property outside arrays has `D = 0` and `K = 1`, so it always has its shadow.
#[derive(Debug)]
pub struct Shadows<T, const D: usize, const K: usize> {
    slots: [Option<([ResourceIndex; D], T)>; K],
}

impl<T, const D: usize, const K: usize> Shadows<T, D, K> {
    /// Nothing staged.
    pub const fn new() -> Self {
        Shadows {
            slots: [const { None }; K],
        }
    }

    /// Keeps `value` for the next commit, in place of what was staged for the same element.
    pub fn stage(&mut self, element: [ResourceIndex; D], value: T) -> Result<(), ShadowsFull> {
        let held = |slot: &Option<([ResourceIndex; D], T)>| {
            slot.as_ref().is_some_and(|(held, _)| *held == element)
        };
        let at = self.slots.iter().position(held);
        let at = at.or_else(|| self.slots.iter().position(Option::is_none));
        let slot = at.and_then(|at| self.slots.get_mut(at));
        *slot.ok_or(ShadowsFull)? = Some((element, value));
        Ok(())
    }

    /// The staged value of the element with the lowest indices a commit of `path` reaches, `at` being where the
    /// property is. The caller checked that the path [covers] the property.
    pub fn take(
        &mut self,
        path: &[ResourceIndex],
        at: &StagedAt,
    ) -> Option<([ResourceIndex; D], T)> {
        let mut lowest: Option<(usize, [u32; D])> = None;
        for (slot, staged) in self.slots.iter().enumerate() {
            let Some((element, _)) = staged else { continue };
            let in_path = path
                .iter()
                .zip(at)
                .filter(|(_, id)| id.is_none())
                .zip(element)
                .all(|((asked, _), index)| asked == index);
            let element = element.map(|index| index.get().0);
            if in_path && lowest.is_none_or(|(_, other)| element < other) {
                lowest = Some((slot, element));
            }
        }
        self.slots.get_mut(lowest?.0)?.take()
    }

    /// How many elements have a value waiting.
    pub fn len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    /// Whether no value waits.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// Forgets every staged value: no handler runs.
    pub fn clear(&mut self) {
        self.slots = [const { None }; K];
    }
}

impl<T, const D: usize, const K: usize> Default for Shadows<T, D, K> {
    fn default() -> Self {
        Self::new()
    }
}

/// A commit being answered: whether it reached a staged property, and the first error of the handlers it ran.
pub struct Commit {
    /// Where the next handler answers: the reply's start, or behind the first error.
    at: BufWriterState,
    reached: bool,
    failed: Option<WrAction>,
}

impl Commit {
    /// Nothing reached yet; the first answer goes to the reply's start.
    pub fn new<const MULTI: bool>(d: &Dispatch<'_, MULTI>) -> Self {
        Commit {
            at: d.before,
            reached: false,
            failed: None,
        }
    }

    /// Whether the commit of `d` reaches the property `at`.
    pub fn reaches<const MULTI: bool>(&mut self, d: &Dispatch<'_, MULTI>, at: &StagedAt) -> bool {
        let reaches = covers(d.path, at);
        self.reached |= reaches;
        reaches
    }

    /// `d` for the next handler: its answer never overwrites the first error.
    pub fn dispatch<'d, const MULTI: bool>(&self, d: &Dispatch<'d, MULTI>) -> Dispatch<'d, MULTI> {
        Dispatch {
            before: self.at,
            ..*d
        }
    }

    /// Takes in what a handler answered into `wr`: the first error stays there, anything else is dropped.
    pub fn applied(&mut self, wr: &mut BufWriter<'_>, action: WrAction) {
        let is_error = matches!(action, WrAction::WrittenErr | WrAction::Failed(_));
        if is_error && self.failed.is_none() {
            self.failed = Some(action);
            self.at = wr.save_state();
        } else {
            wr.restore_state(self.at);
        }
    }

    /// The answer: the first error, or `Written`, also when nothing was staged. A path without a staged property at or
    /// under it is refused at [COMMIT_PATH](err_seq::COMMIT_PATH).
    pub fn finish<const MULTI: bool>(
        self,
        wr: &mut BufWriter<'_>,
        d: &Dispatch<'_, MULTI>,
    ) -> WrAction {
        if !self.reached {
            let error = Error::new(err_seq::COMMIT_PATH, ErrorKind::OperationNotSupported);
            return write_error_at(wr, &d.before, &error);
        }
        self.failed.unwrap_or(WrAction::Acknowledged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_path;

    const LEVEL: &StagedAt = &[Some(5), None, Some(0)];

    #[test]
    fn a_commit_covers_what_is_at_or_under_its_path() {
        for path in [&[][..], &[5], &[5, 7], &[5, 7, 0]] {
            let path: Vec<_> = path.iter().map(|id| resource_path([*id])[0]).collect();
            assert!(covers(&path, LEVEL), "{path:?}");
        }
        for path in [&[4][..], &[5, 7, 1], &[5, 7, 0, 0]] {
            let path: Vec<_> = path.iter().map(|id| resource_path([*id])[0]).collect();
            assert!(!covers(&path, LEVEL), "{path:?}");
        }
    }

    #[test]
    fn a_flat_property_keeps_its_last_value() {
        let mut shadow = Shadows::<u8, 0, 1>::new();
        assert_eq!(shadow.stage([], 1), Ok(()));
        assert_eq!(shadow.stage([], 2), Ok(()));
        assert_eq!(shadow.take(&[], &[Some(3)]), Some(([], 2)));
        assert_eq!(shadow.take(&[], &[Some(3)]), None);
    }

    #[test]
    fn elements_come_by_index_and_only_from_under_the_path() {
        let mut shadows = Shadows::<u8, 1, 3>::new();
        for (element, value) in [(9, 90), (2, 20), (4, 40)] {
            assert_eq!(shadows.stage(resource_path([element]), value), Ok(()));
        }
        assert_eq!(shadows.stage(resource_path([1]), 10), Err(ShadowsFull));
        // an element that already has a shadow takes no second one
        assert_eq!(shadows.stage(resource_path([2]), 21), Ok(()));

        let one = resource_path([5, 4]);
        assert_eq!(shadows.take(&one, LEVEL), Some((resource_path([4]), 40)));
        assert_eq!(shadows.take(&one, LEVEL), None);

        let array = resource_path([5]);
        assert_eq!(shadows.take(&array, LEVEL), Some((resource_path([2]), 21)));
        assert_eq!(shadows.take(&array, LEVEL), Some((resource_path([9]), 90)));
        assert!(shadows.is_empty());
    }
}
