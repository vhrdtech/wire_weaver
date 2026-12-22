//! What waits to be sent, by priority (CLT-52): the highest goes first, one priority in the order it came.

use std::collections::VecDeque;

use wire_weaver::Priority;
use wire_weaver::shrink_wrap::UVlq32Backfill;

const LEVELS: usize = Priority::HIGHEST.level() as usize + 1;

/// Items sent ahead of the oldest one before it goes: no priority starves.
pub(super) const OVERTAKES_MAX: u8 = 16;

/// Items ordered by priority, and within one by age.
pub(super) struct SendQueue<T> {
    /// By priority level, each the oldest first with its place among all items
    levels: [VecDeque<(u64, T)>; LEVELS],
    next_number: u64,
    /// Items sent ahead of the oldest one
    overtakes: u8,
}

impl<T> Default for SendQueue<T> {
    fn default() -> Self {
        SendQueue {
            levels: std::array::from_fn(|_| VecDeque::new()),
            next_number: 0,
            overtakes: 0,
        }
    }
}

impl<T> SendQueue<T> {
    pub(super) fn push(&mut self, priority: Priority, item: T) {
        let number = self.take_number();
        self.levels[usize::from(priority.level())].push_back((number, item));
    }

    /// The place in line of something kept outside the queue.
    pub(super) fn take_number(&mut self) -> u64 {
        let number = self.next_number;
        self.next_number += 1;
        number
    }

    /// The number of the oldest item.
    pub(super) fn oldest_number(&self) -> Option<u64> {
        let first = |level: &VecDeque<(u64, T)>| level.front().map(|(number, _)| *number);
        self.levels.iter().filter_map(first).min()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.levels.iter().all(VecDeque::is_empty)
    }

    pub(super) fn len(&self) -> usize {
        self.levels.iter().map(VecDeque::len).sum()
    }

    /// The next item: the first of the highest priority, or the oldest one once [OVERTAKES_MAX] went ahead of it.
    pub(super) fn pop(&mut self) -> Option<T> {
        let (level, overtakes) = self.next_level()?;
        self.overtakes = overtakes;
        self.levels[level].pop_front().map(|(_, item)| item)
    }

    /// What [Self::pop] gives next.
    pub(super) fn peek(&self) -> Option<&T> {
        let (level, _) = self.next_level()?;
        self.levels[level].front().map(|(_, item)| item)
    }

    /// [Self::peek], to change the item in its place.
    pub(super) fn peek_mut(&mut self) -> Option<&mut T> {
        let (level, _) = self.next_level()?;
        self.levels[level].front_mut().map(|(_, item)| item)
    }

    /// All items, in no particular order.
    pub(super) fn iter(&self) -> impl Iterator<Item = &T> {
        self.levels.iter().flatten().map(|(_, item)| item)
    }

    /// Takes the items out that `gone` picks, the others keep their places.
    pub(super) fn extract(&mut self, gone: impl Fn(&T) -> bool) -> Vec<T> {
        let mut taken = vec![];
        if !self.iter().any(&gone) {
            return taken;
        }
        let oldest = self.oldest_number();
        for level in &mut self.levels {
            for (number, item) in std::mem::take(level) {
                if gone(&item) {
                    taken.push(item);
                } else {
                    level.push_back((number, item));
                }
            }
        }
        if self.oldest_number() != oldest {
            self.overtakes = 0;
        }
        taken
    }

    /// The level the next item comes from, and the overtakes once it is taken.
    fn next_level(&self) -> Option<(usize, u8)> {
        let oldest = self.oldest_number()?;
        let highest = self.levels.iter().rposition(|level| !level.is_empty())?;
        let is_oldest =
            |level: &VecDeque<(u64, T)>| level.front().is_some_and(|(number, _)| *number == oldest);
        if is_oldest(&self.levels[highest]) {
            Some((highest, 0))
        } else if self.overtakes >= OVERTAKES_MAX {
            Some((self.levels.iter().position(is_oldest)?, 0))
        } else {
            Some((highest, self.overtakes + 1))
        }
    }
}

/// The priority of a request that still has the placeholder of its seq; the default one if it can't be read.
pub(super) fn waiting_priority(request: &[u8]) -> Priority {
    // the placeholder's last byte is a whole seq 0 by itself, whether it is padded or all zeros
    request
        .get(UVlq32Backfill::LEN - 1..)
        .and_then(|bytes| ww_client_server::Request::peek_priority(bytes).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highest_priority_first_and_each_in_order() {
        let mut queue = SendQueue::default();
        let items = [
            (Priority::NORMAL, 1),
            (Priority::URGENT, 2),
            (Priority::LOWEST, 3),
            (Priority::URGENT, 4),
            (Priority::HIGHEST, 5),
            (Priority::NORMAL, 6),
        ];
        for (priority, item) in items {
            queue.push(priority, item);
        }
        assert_eq!(queue.len(), items.len());
        let sent: Vec<i32> = std::iter::from_fn(|| queue.pop()).collect();
        assert_eq!(sent, [5, 2, 4, 1, 6, 3]);
        assert!(queue.is_empty());
    }

    #[test]
    fn the_oldest_goes_after_enough_overtakes() {
        let mut queue = SendQueue::default();
        queue.push(Priority::LOWEST, 1000);
        queue.push(Priority::LOWEST, 1001);
        let mut sent = vec![];
        for n in 0..40 {
            queue.push(Priority::URGENT, n);
            let next = queue.peek().copied();
            assert_eq!(next, queue.pop());
            sent.extend(next);
        }
        let max = usize::from(OVERTAKES_MAX);
        assert_eq!(sent[max], 1000);
        assert_eq!(sent[2 * max + 1], 1001);
        assert_eq!(sent.iter().filter(|n| **n < 1000).count(), 38);
    }

    #[test]
    fn extracted_items_leave_the_order_of_the_rest() {
        let mut queue = SendQueue::default();
        for (priority, item) in [
            (Priority::NORMAL, 1),
            (Priority::URGENT, 2),
            (Priority::NORMAL, 3),
            (Priority::URGENT, 4),
            (Priority::NORMAL, 5),
        ] {
            queue.push(priority, item);
        }
        assert!(queue.extract(|_| false).is_empty());
        let mut taken = queue.extract(|item| *item == 1 || *item == 4);
        taken.sort_unstable();
        assert_eq!(taken, [1, 4]);
        let left: Vec<i32> = std::iter::from_fn(|| queue.pop()).collect();
        assert_eq!(left, [2, 3, 5]);
    }

    /// The overtakes were of the oldest item: the next oldest starts its own count.
    #[test]
    fn an_extracted_oldest_item_takes_its_overtakes_along() {
        let mut queue = SendQueue::default();
        queue.push(Priority::LOWEST, 1000);
        queue.push(Priority::LOWEST, 1001);
        for n in 0..i32::from(OVERTAKES_MAX) {
            queue.push(Priority::URGENT, n);
            assert_eq!(queue.pop(), Some(n));
        }
        assert_eq!(queue.extract(|item| *item == 1000), [1000]);
        queue.push(Priority::URGENT, 99);
        assert_eq!(queue.pop(), Some(99));
        assert_eq!(queue.pop(), Some(1001));
    }

    #[test]
    fn priority_behind_either_placeholder() {
        let urgent = Priority::URGENT.level() << 5;
        for placeholder in [[0u8; 5], [0x80, 0x80, 0x80, 0x80, 0]] {
            let mut request = placeholder.to_vec();
            request.push(urgent);
            assert_eq!(waiting_priority(&request), Priority::URGENT);
        }
        assert_eq!(waiting_priority(&[]), Priority::NORMAL);
    }
}
