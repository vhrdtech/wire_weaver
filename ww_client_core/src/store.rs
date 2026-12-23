//! Where a request table keeps its entries.

use crate::requests::Waiting;
use crate::time::Time;

/// Values by sequence number, which is never zero.
pub trait SeqMap<V> {
    /// Keeps `value` for `seq` and gives back the one it replaces.
    ///
    /// # Errors
    /// There is no room, or `seq` is zero: `value` comes back.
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
///
/// The numbers are apart from the values: the search is one function for every array, and an entry is written and taken
/// where it lies.
#[derive(Clone, Debug)]
pub struct SeqArray<V, const N: usize> {
    /// Zero is a free place: no request that gets an answer has it.
    seqs: [u32; N],
    values: [Option<V>; N],
}

impl<V, const N: usize> SeqArray<V, N> {
    /// An empty one.
    pub const fn new() -> Self {
        Self {
            seqs: [0; N],
            values: [const { None }; N],
        }
    }
}

/// Where `seq` is, or the first free place for zero.
#[inline(never)]
fn place(seqs: &[u32], seq: u32) -> Option<usize> {
    seqs.iter().position(|at| *at == seq)
}

impl<V, const N: usize> Default for SeqArray<V, N> {
    fn default() -> Self {
        Self::new()
    }
}

// inlined, so that a value goes into its place field by field and not through copies on the stack
impl<V, const N: usize> SeqMap<V> for SeqArray<V, N> {
    #[inline(always)]
    fn insert(&mut self, seq: u32, value: V) -> Result<Option<V>, V> {
        if seq == 0 {
            return Err(value);
        }
        let Some(at) = place(&self.seqs, seq).or_else(|| place(&self.seqs, 0)) else {
            return Err(value);
        };
        match (self.seqs.get_mut(at), self.values.get_mut(at)) {
            (Some(place), Some(entry)) => {
                *place = seq;
                Ok(entry.replace(value))
            }
            _ => Err(value),
        }
    }

    #[inline(always)]
    fn get(&self, seq: u32) -> Option<&V> {
        self.values.get(place(&self.seqs, seq)?)?.as_ref()
    }

    #[inline(always)]
    fn get_mut(&mut self, seq: u32) -> Option<&mut V> {
        self.values.get_mut(place(&self.seqs, seq)?)?.as_mut()
    }

    #[inline(always)]
    fn remove(&mut self, seq: u32) -> Option<V> {
        let at = place(&self.seqs, seq)?;
        *self.seqs.get_mut(at)? = 0;
        self.values.get_mut(at)?.take()
    }

    #[inline(always)]
    fn iter<'s>(&'s self) -> impl Iterator<Item = (u32, &'s V)>
    where
        V: 's,
    {
        let entries = self.seqs.iter().zip(&self.values);
        entries.filter_map(|(seq, value)| Some((*seq, value.as_ref()?)))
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
