//! Where a request table keeps its entries.

use crate::requests::Waiting;
use crate::time::Time;

/// Values by sequence number.
pub trait SeqMap<V> {
    /// Keeps `value` for `seq` and gives back the one it replaces.
    ///
    /// # Errors
    /// There is no room: `value` comes back.
    fn insert(&mut self, seq: u32, value: V) -> Result<Option<V>, V>;
    /// The value of `seq`.
    fn get(&self, seq: u32) -> Option<&V>;
    /// The value of `seq`, to change.
    fn get_mut(&mut self, seq: u32) -> Option<&mut V>;
    /// Takes the value of `seq` out.
    fn remove(&mut self, seq: u32) -> Option<V>;
    /// Every value, in any order.
    fn iter<'s>(&'s self) -> impl Iterator<Item = (u32, &'s V)>
    where
        V: 's;
}

/// The two maps of a request table: a PC uses [Maps], firmware [Arrays].
pub trait Storage<T: Time, W> {
    /// Requests that wait for their answer.
    type Waiting: SeqMap<Waiting<T, W>>;
    /// Numbers held back for a late answer, each with the time it is free again.
    type Late: SeqMap<T>;
}

/// Fixed memory: at most `SLOTS` requests at a time, and `LATE` numbers held back.
#[derive(Copy, Clone, Debug)]
pub struct Arrays<const SLOTS: usize, const LATE: usize = 8>;

impl<T: Time, W, const SLOTS: usize, const LATE: usize> Storage<T, W> for Arrays<SLOTS, LATE> {
    type Waiting = SeqArray<Waiting<T, W>, SLOTS>;
    type Late = SeqArray<T, LATE>;
}

/// A [SeqMap] of `N` places.
#[derive(Clone, Debug)]
pub struct SeqArray<V, const N: usize> {
    entries: [Option<(u32, V)>; N],
}

impl<V, const N: usize> SeqArray<V, N> {
    /// An empty one.
    pub const fn new() -> Self {
        Self {
            entries: [const { None }; N],
        }
    }

    fn place(&self, seq: u32) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|(at, _)| *at == seq))
    }
}

impl<V, const N: usize> Default for SeqArray<V, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V, const N: usize> SeqMap<V> for SeqArray<V, N> {
    fn insert(&mut self, seq: u32, value: V) -> Result<Option<V>, V> {
        let place = self
            .place(seq)
            .or_else(|| self.entries.iter().position(Option::is_none));
        match place.and_then(|place| self.entries.get_mut(place)) {
            Some(entry) => Ok(entry.replace((seq, value)).map(|(_, old)| old)),
            None => Err(value),
        }
    }

    fn get(&self, seq: u32) -> Option<&V> {
        self.iter().find(|(at, _)| *at == seq).map(|(_, v)| v)
    }

    fn get_mut(&mut self, seq: u32) -> Option<&mut V> {
        self.entries
            .iter_mut()
            .flatten()
            .find(|(at, _)| *at == seq)
            .map(|(_, v)| v)
    }

    fn remove(&mut self, seq: u32) -> Option<V> {
        let place = self.place(seq)?;
        self.entries.get_mut(place)?.take().map(|(_, v)| v)
    }

    fn iter<'s>(&'s self) -> impl Iterator<Item = (u32, &'s V)>
    where
        V: 's,
    {
        self.entries.iter().flatten().map(|(seq, v)| (*seq, v))
    }
}

/// Maps that grow: no limit on requests in flight, and every late number is held back.
#[cfg(feature = "std")]
#[derive(Copy, Clone, Debug)]
pub struct Maps;

#[cfg(feature = "std")]
impl<T: Time, W> Storage<T, W> for Maps {
    type Waiting = std::collections::HashMap<u32, Waiting<T, W>>;
    type Late = std::collections::HashMap<u32, T>;
}

#[cfg(feature = "std")]
impl<V> SeqMap<V> for std::collections::HashMap<u32, V> {
    fn insert(&mut self, seq: u32, value: V) -> Result<Option<V>, V> {
        Ok(self.insert(seq, value))
    }

    fn get(&self, seq: u32) -> Option<&V> {
        self.get(&seq)
    }

    fn get_mut(&mut self, seq: u32) -> Option<&mut V> {
        self.get_mut(&seq)
    }

    fn remove(&mut self, seq: u32) -> Option<V> {
        self.remove(&seq)
    }

    fn iter<'s>(&'s self) -> impl Iterator<Item = (u32, &'s V)>
    where
        V: 's,
    {
        self.iter().map(|(seq, v)| (*seq, v))
    }
}
