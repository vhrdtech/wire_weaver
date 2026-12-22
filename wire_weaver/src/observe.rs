//! Observing properties by path (CLT-111): what a [PathOp::Observe](crate::by_path::PathOp::Observe) asks for and
//! what its answer yields, whatever serves the API (a client of a device, a local implementation, a mount).
//!
//! A request names a trait level by its path and properties of it by their resource indices, each with an
//! [ObserveMode]. The answer is an [Observation]: what was granted, what was refused and why, and the updates, one
//! [Observed] per value. [observable](crate::by_path::observable) lists the properties of a level that can be
//! observed.

use core::fmt;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::boxed::Box;
use std::vec::Vec;

use exact_units::Micros;
use shrink_wrap::SerializeShrinkWrapOwned;
use ww_self::TypeOwned;

use crate::call::{Error, ItemStream};
use crate::stream::Second;

/// How a property is observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObserveMode {
    /// Sent when the value changes.
    OnChange {
        /// The shortest time between two values.
        min: Micros<u32>,
    },
    /// Sent changed or not.
    Periodic {
        /// The time between two values.
        every: Micros<u32>,
    },
    /// Sent when the value changes, and from time to time when it doesn't.
    OnChangeOrBeat {
        /// The shortest time between two values.
        min: Micros<u32>,
        /// The longest time between two values.
        max: Micros<u32>,
    },
    /// Every sample the device takes: only properties declared `+batched` take it.
    Samples {
        /// The first sample in each `every`; 0: each one.
        every: Micros<u32>,
        /// How old a sample may get before it is sent.
        max_age: Micros<u32>,
    },
}

/// A property to observe and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserveProperty {
    /// The property's resource index in its level.
    pub index: u32,
    /// How it is observed.
    pub mode: ObserveMode,
}

/// Why a property of a request isn't observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObserveRefusal {
    /// The level has no resource with this index.
    NoSuchIndex,
    /// The resource isn't a property, or one without `+observe`, or an array of properties.
    NotObservable,
    /// The mode isn't supported for this property, by this device or implementation.
    ModeNotSupported,
    /// The index was listed before: the first entry counts.
    Duplicate,
}

/// A property of a request that isn't observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserveRefused {
    /// The index as asked.
    pub index: u32,
    /// Why it isn't observed.
    pub reason: ObserveRefusal,
}

/// Why an observation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ObserveEnd {
    /// The level is gone: its element of an array was removed, or the backend of a mount slot it was reached
    /// through went.
    LevelGone,
    /// The device is gone, and the connection isn't kept for its return.
    DeviceGone,
}

/// One item of an [Observation].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Observed {
    /// A value of a property. The samples of a `+batched` property come one by one, oldest first.
    Value {
        /// The property's resource index in its level.
        index: u32,
        /// When the device took it, on its clock, if it says so.
        t: Option<Second>,
        /// Its bytes, as a [PathOp::Read](crate::by_path::PathOp::Read) answers them.
        value: Vec<u8>,
    },
    /// Updates of the level were lost: they didn't fit the device's budget, or the queue on this side was full.
    Missed {
        /// How many.
        updates: u64,
    },
    /// The link went down: [Observed::Resumed] follows when the connection is kept, [Observed::Ended] otherwise.
    Disconnected,
    /// The link is back and the properties are observed again.
    Resumed,
    /// The observation ended: the last item.
    Ended(ObserveEnd),
}

/// Properties being observed. Dropping [Self::updates] ends it.
pub struct Observation {
    /// The properties observed, as applied: at least as often as asked, as a level's observers share one setting.
    pub granted: Vec<ObserveProperty>,
    /// The properties that aren't.
    pub refused: Vec<ObserveRefused>,
    /// Each granted property's value now, then its updates. A value may come again unchanged, as when another
    /// observer joins the level. An error is the last item. With nothing granted it is empty.
    pub updates: ItemStream<Observed>,
}

impl fmt::Debug for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observation")
            .field("granted", &self.granted)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

/// A property of a level that can be observed, see [observable](crate::by_path::observable).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observable<'a> {
    /// Its resource index in the level.
    pub index: u32,
    /// Its name.
    pub ident: &'a str,
    /// Its type.
    pub ty: &'a TypeOwned,
    /// Declared `+batched`: [ObserveMode::Samples] observes each of its samples.
    pub batched: bool,
}

/// The properties of a local implementation being observed, as the generated `<Root>ByPath` puts them together: a
/// stream of changes per property.
#[derive(Default)]
pub struct LocalObservation {
    seen: Vec<u32>,
    granted: Vec<ObserveProperty>,
    refused: Vec<ObserveRefused>,
    streams: Vec<ItemStream<Observed>>,
}

impl fmt::Debug for LocalObservation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalObservation")
            .field("granted", &self.granted)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

impl LocalObservation {
    /// Nothing observed yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `index` is asked for the first time; refused otherwise.
    pub fn is_first(&mut self, index: u32) -> bool {
        let first = !self.seen.contains(&index);
        if first {
            self.seen.push(index);
        } else {
            self.refuse(index, ObserveRefusal::Duplicate);
        }
        first
    }

    /// Whether a local implementation can serve `property`'s mode; refused otherwise. It gives every change as it
    /// comes, which serves all but [ObserveMode::Samples].
    pub fn takes(&mut self, property: ObserveProperty) -> bool {
        let takes = !matches!(property.mode, ObserveMode::Samples { .. });
        if !takes {
            self.refuse(property.index, ObserveRefusal::ModeNotSupported);
        }
        takes
    }

    /// The property at `index` isn't observed.
    pub fn refuse(&mut self, index: u32, reason: ObserveRefusal) {
        self.refused.push(ObserveRefused { index, reason });
    }

    /// The property at `index` is observed through `values`: its value now, then each change.
    pub fn add<T>(&mut self, index: u32, values: ItemStream<T>)
    where
        T: SerializeShrinkWrapOwned + Send + 'static,
    {
        self.granted.push(ObserveProperty {
            index,
            mode: ObserveMode::OnChange {
                min: Micros::new(0),
            },
        });
        self.streams.push(Box::pin(Values { index, values }));
    }

    /// The observation. It ends with [ObserveEnd::LevelGone] once the values of every property ended.
    pub fn finish(self) -> Observation {
        Observation {
            granted: self.granted,
            refused: self.refused,
            updates: Box::pin(Merged {
                done: self.streams.is_empty(),
                streams: self.streams,
                next: 0,
            }),
        }
    }
}

/// The values of one property of a local implementation as [Observed::Value]s.
struct Values<T> {
    index: u32,
    values: ItemStream<T>,
}

impl<T: SerializeShrinkWrapOwned> futures_core::Stream for Values<T> {
    type Item = Result<Observed, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let index = self.index;
        self.values.as_mut().poll_next(cx).map(|item| {
            item.map(|value| {
                Ok(Observed::Value {
                    index,
                    t: None,
                    value: crate::by_path::encode(&value?)?,
                })
            })
        })
    }
}

/// The items of several properties as they come, each property's turn in a circle.
struct Merged {
    streams: Vec<ItemStream<Observed>>,
    /// The stream asked first next time.
    next: usize,
    /// Gave its last item.
    done: bool,
}

impl futures_core::Stream for Merged {
    type Item = Result<Observed, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if this.done {
            return Poll::Ready(None);
        }
        let mut left = this.streams.len();
        while left > 0 {
            left -= 1;
            if this.next >= this.streams.len() {
                this.next = 0;
            }
            match this.streams[this.next].as_mut().poll_next(cx) {
                Poll::Ready(Some(item)) => {
                    this.next += 1;
                    if item.is_err() {
                        this.done = true;
                        this.streams.clear();
                    }
                    return Poll::Ready(Some(item));
                }
                Poll::Ready(None) => drop(this.streams.remove(this.next)),
                Poll::Pending => this.next += 1,
            }
        }
        if this.streams.is_empty() {
            this.done = true;
            return Poll::Ready(Some(Ok(Observed::Ended(ObserveEnd::LevelGone))));
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::{StreamExt, future::block_on, stream};
    use std::vec;

    const CHANGES: ObserveMode = ObserveMode::OnChange {
        min: Micros::new(0),
    };

    fn values(values: Vec<Result<u8, Error>>) -> ItemStream<u8> {
        Box::pin(stream::iter(values))
    }

    fn value(index: u32, value: u8) -> Observed {
        Observed::Value {
            index,
            t: None,
            value: vec![value],
        }
    }

    #[test]
    fn local_properties_take_turns_and_end_together() {
        let mut local = LocalObservation::new();
        local.add(3, values(vec![Ok(1), Ok(2)]));
        local.add(5, values(vec![Ok(7)]));
        let observation = local.finish();
        let granted: Vec<_> = observation.granted.iter().map(|p| p.index).collect();
        assert_eq!(granted, [3, 5]);
        let items: Vec<_> = block_on(observation.updates.map(Result::unwrap).collect());
        assert_eq!(
            items,
            [
                value(3, 1),
                value(5, 7),
                value(3, 2),
                Observed::Ended(ObserveEnd::LevelGone)
            ]
        );
    }

    #[test]
    fn an_error_is_the_last_item() {
        let mut local = LocalObservation::new();
        local.add(3, values(vec![Err(Error::internal("broken")), Ok(2)]));
        let items: Vec<_> = block_on(local.finish().updates.collect());
        assert_eq!(items.len(), 1);
        assert!(items[0].is_err());
    }

    #[test]
    fn refusals_are_listed_and_nothing_granted_is_empty() {
        let mut local = LocalObservation::new();
        assert!(local.is_first(3));
        assert!(!local.is_first(3));
        let samples = ObserveMode::Samples {
            every: Micros::new(0),
            max_age: Micros::new(0),
        };
        let property = |mode| ObserveProperty { index: 4, mode };
        assert!(local.takes(property(CHANGES)));
        assert!(!local.takes(property(samples)));
        let observation = local.finish();
        let refused = |index, reason| ObserveRefused { index, reason };
        assert_eq!(
            observation.refused,
            [
                refused(3, ObserveRefusal::Duplicate),
                refused(4, ObserveRefusal::ModeNotSupported)
            ]
        );
        let items: Vec<_> = block_on(observation.updates.collect());
        assert!(items.is_empty());
    }
}
