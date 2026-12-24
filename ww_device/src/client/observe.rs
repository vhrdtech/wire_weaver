//! Observed properties of a board: each has a cell in a `static` that holds its newest value.
//!
//! ```ignore
//! static ANGLE: Observed<Angle> = Observed::new();
//! static CURRENT: Samples<Current, 512> = Samples::new();
//! static ROUTES: [&dyn Route; 2] = [&ANGLE, &CURRENT];
//!
//! let mut angle = motor.observe_angle(&ANGLE, ObserveMode::OnChange { min: Micros::new(UNib32(1000)) })?;
//! let now = angle.changed().await?;
//! ```
//!
//! The board sends the properties of a level together, each value in the slot of its index. A route takes its own slot
//! of the update, with the level's [SlotReader] to pass the ones in front, and asks for its own property alone: the
//! `ObserveRequest` of one route leaves the settings of the others as they are (`patch`).

use core::cell::{Cell, RefCell};
use core::marker::PhantomData;

use critical_section::Mutex;
use wire_weaver::shrink_wrap::nib32::UNib32;
use wire_weaver::shrink_wrap::option_any_vec::OptionAnyVecIter;
use wire_weaver::shrink_wrap::{self, DeserializeShrinkWrap, SerializeShrinkWrap};
use ww_client_server::ResourceIndex;
use ww_client_server::observe::{ObserveMode, ObserveRefusal};
use ww_client_server::util::Routed;
use ww_client_server::ww_si::{Micros, Second};
use ww_link::WireVersion;

use super::ring::{Reader, RecordRing};
use super::route::{Door, RouteEnd, RouteMessage, Ticket, sealed};
use super::{Caller, Route, RouteError};

/// Passes the slots of a level's update in front of the one with this index. The generator makes one per level: it
/// knows the types.
///
/// # Errors
///
/// When a slot isn't of its type.
pub type SlotReader = fn(&mut OptionAnyVecIter<'_>, until: u32) -> Result<(), shrink_wrap::Error>;

/// An observed property of an API, as a generated method names it.
#[derive(Copy, Clone)]
pub struct Property {
    /// Its index in the level.
    pub index: u32,
    /// Whether its slot holds samples, `Batched<T>`: a property declared `+batched`.
    pub is_batched: bool,
    /// Of its level.
    pub slots: SlotReader,
}

/// What a route asks the board for, while it is open.
#[derive(Copy, Clone)]
struct Asked {
    property: Property,
    mode: ObserveMode,
}

/// A property that is observed, for a `static`. It keeps the newest value: a slow task sees that one, never old ones.
///
/// - Its loop has it in its list: [PeerLink::with_routes](super::PeerLink::with_routes).
/// - The generated method opens it, for one task at a time. Dropping the [Watch] stops it.
///
/// After a lost link the loop asks for it again, and the board sends its value then.
pub struct Observed<T> {
    door: Door,
    asked: Mutex<Cell<Option<Asked>>>,
    value: Mutex<RefCell<Newest<T>>>,
}

/// The value of an [Observed].
struct Newest<T> {
    value: Option<T>,
    /// Whether the task saw it.
    is_seen: bool,
}

impl<T> Observed<T> {
    /// A property that isn't observed.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self {
            door: Door::new(),
            asked: Mutex::new(Cell::new(None)),
            value: Mutex::new(RefCell::new(Newest {
                value: None,
                is_seen: false,
            })),
        }
    }
}

/// A type an observed property can have: a value that borrows nothing.
pub trait Observable:
    Clone + Send + SerializeShrinkWrap + for<'i> DeserializeShrinkWrap<'i>
{
}

impl<T> Observable for T where
    T: Clone + Send + SerializeShrinkWrap + for<'i> DeserializeShrinkWrap<'i>
{
}

impl<T> sealed::Sealed for Observed<T> {}

impl<T: Observable> Route for Observed<T> {
    fn door(&self) -> &Door {
        &self.door
    }

    /// `StreamKind::Observe` to the level, with an `ObserveRequest` of one entry, `patch` and no budget.
    /// Written in place (`RequestWriter::to_stream`, then `data().write(&request)`): `write_stream` copies its bytes as
    /// they are and would lose the lengths of the request's lists.
    fn write_open(
        &self,
        _seq: u32,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-128")
    }

    /// `value` is an `ObserveGranted`: a refusal of this index ends the route.
    fn opened(&self, _now: u64, _value: &[u8]) -> Result<(), RouteEnd> {
        todo!("CLT-128")
    }

    /// As the open, with `ObserveMode::Off`.
    fn write_close(
        &self,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-128")
    }

    /// The value stays: [Watch::is_open] says that it can be old.
    fn lost(&self, _is_kept: bool) {
        todo!("CLT-128")
    }

    /// Takes the slot out of a `PropertyUpdate`; of a batched one the last sample. An update without it is fine.
    fn receive(&self, _now: u64, _event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        todo!("CLT-128")
    }

    fn has_work(&self) -> bool {
        false
    }

    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        None
    }

    fn poll_timeout(&self) -> Option<u64> {
        None
    }
}

/// Why an observed property gives no value.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ObserveError {
    /// The board doesn't send this property that way.
    Refused(ObserveRefused),
    /// It isn't observed anymore.
    Ended(RouteError),
}

/// Why the board doesn't observe a property.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum ObserveRefused {
    /// It has no such property, or one that can't be observed: an older board.
    NotObservable,
    /// Not in this mode.
    Mode,
    /// For a reason this client doesn't know.
    Other,
}

impl From<ObserveRefusal> for ObserveRefused {
    fn from(refusal: ObserveRefusal) -> Self {
        match refusal {
            ObserveRefusal::NoSuchIndex | ObserveRefusal::NotObservable => Self::NotObservable,
            ObserveRefusal::ModeNotSupported => Self::Mode,
            _ => Self::Other,
        }
    }
}

/// The task's side of an [Observed] property. Dropping it stops the board from sending it.
pub struct Watch<'p, T> {
    observed: &'p Observed<T>,
    ticket: Ticket<'p>,
}

impl<T: Observable> Watch<'_, T> {
    /// Waits for a value that wasn't returned yet, and returns the newest one.
    ///
    /// The board sends the value once when it is observed, also after a reconnect: that one can be the same again.
    /// The future can be dropped at any time.
    ///
    /// # Errors
    ///
    /// See [ObserveError]; every further call returns the same.
    pub async fn changed(&mut self) -> Result<T, ObserveError> {
        todo!("CLT-128")
    }

    /// The newest value, `None` before the first one. It can be old while [is_open](Self::is_open) is `false`.
    pub fn latest(&self) -> Option<T> {
        critical_section::with(|cs| self.observed.value.borrow_ref(cs).value.clone())
    }

    /// Whether the board sends the property: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }
}

/// Every sample of a property declared `+batched`, for a `static`: they wait in `BYTES` bytes for the task. A full
/// ring drops the newest batch and counts its samples.
///
/// Used as an [Observed], with [ObserveMode::Samples].
pub struct Samples<T, const BYTES: usize> {
    door: Door,
    asked: Mutex<Cell<Option<Asked>>>,
    /// A record per sample: its time and value, or how many are missing here.
    records: RecordRing<[u8; BYTES]>,
    /// Samples dropped since the last record.
    missed: Mutex<Cell<u32>>,
    sample: PhantomData<fn() -> T>,
}

impl<T, const BYTES: usize> Samples<T, BYTES> {
    /// A property that isn't observed.
    #[expect(
        clippy::new_without_default,
        reason = "a static is made by a const fn, which a `Default` can't be"
    )]
    pub const fn new() -> Self {
        Self {
            door: Door::new(),
            asked: Mutex::new(Cell::new(None)),
            records: RecordRing::new(),
            missed: Mutex::new(Cell::new(0)),
            sample: PhantomData,
        }
    }
}

impl<T, const BYTES: usize> sealed::Sealed for Samples<T, BYTES> {}

/// The same messages as of an [Observed]; what they share is a function on `&Mutex<Cell<Option<Asked>>>`.
impl<T: Observable, const BYTES: usize> Route for Samples<T, BYTES> {
    fn door(&self) -> &Door {
        &self.door
    }

    fn write_open(
        &self,
        _seq: u32,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-128")
    }

    fn opened(&self, _now: u64, _value: &[u8]) -> Result<(), RouteEnd> {
        todo!("CLT-128")
    }

    fn write_close(
        &self,
        _path: &[ResourceIndex],
        _out: &mut [u8],
    ) -> Result<usize, shrink_wrap::Error> {
        todo!("CLT-128")
    }

    /// The samples in the ring stay for the task.
    fn lost(&self, _is_kept: bool) {
        todo!("CLT-128")
    }

    /// Splits a batch into samples with their times, from the update's `sample_times`; a batch with fewer times than
    /// samples is malformed. The board's `missed` counts too.
    fn receive(&self, _now: u64, _event: &mut Routed<'_>) -> Result<(), RouteEnd> {
        todo!("CLT-128")
    }

    fn has_work(&self) -> bool {
        false
    }

    fn next<'r>(
        &'r self,
        _now: u64,
        _path: &[ResourceIndex],
        _len_max: usize,
        _scratch: &mut [u8],
    ) -> Option<RouteMessage<'r>> {
        None
    }

    fn poll_timeout(&self) -> Option<u64> {
        None
    }
}

/// One sample of a property.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Sample<T> {
    /// What it was.
    pub value: T,
    /// When, on the board's clock; `None` when the board doesn't say.
    pub t: Option<Second>,
}

/// Why [SampleReader::next] has no sample.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum SampleError {
    /// This many samples are missing here, dropped by the full ring or by the board. The next call goes on after them.
    Missed(u32),
    /// There are no more samples.
    Ended(ObserveError),
}

/// The task's side of [Samples]. Dropping it stops the board from sending them.
pub struct SampleReader<'p, T> {
    /// In front of `ticket`: dropped first, so that the next reader finds the ring free.
    records: Reader<'p>,
    ticket: Ticket<'p>,
    sample: PhantomData<fn() -> T>,
}

impl<T: Observable> SampleReader<'_, T> {
    /// Waits for the next sample. The future can be dropped at any time: no sample is lost.
    ///
    /// # Errors
    ///
    /// See [SampleError].
    pub async fn next(&mut self) -> Result<Sample<T>, SampleError> {
        todo!("CLT-128")
    }

    /// Whether the board sends them: `false` before its answer, and while there is no link.
    pub fn is_open(&self) -> bool {
        self.ticket.is_open()
    }
}

impl<'p, C> Caller<'p, C> {
    /// Observes `property` of the level at `path`; generated methods call this. The loop asks the board, and again
    /// after a reconnect.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task watches it.
    pub fn observe<T: Observable, const N: usize>(
        self,
        _observed: &'p Observed<T>,
        _path: [ResourceIndex; N],
        _since: Option<WireVersion>,
        _property: Property,
        _mode: ObserveMode,
    ) -> Result<Watch<'p, T>, RouteError> {
        todo!("CLT-128")
    }

    /// Takes every sample of `property`, one per `every` (0 for all), at most `max_age` late.
    ///
    /// # Errors
    ///
    /// [RouteError::InUse] while another task takes them.
    pub fn sample<T: Observable, const N: usize, const BYTES: usize>(
        self,
        _samples: &'p Samples<T, BYTES>,
        _path: [ResourceIndex; N],
        _since: Option<WireVersion>,
        _property: Property,
        _every: Micros<UNib32>,
        _max_age: Micros<UNib32>,
    ) -> Result<SampleReader<'p, T>, RouteError> {
        todo!("CLT-128")
    }
}
