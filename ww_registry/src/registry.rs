//! The table of an API while it is put together.

use core::marker::PhantomData;
use core::ops::RangeInclusive;

use wire_weaver::ww_version::Version;

use crate::call::{Callee, Function, Handler, Trigger};
use crate::cell::{Cell, Source};
use crate::error::{SetupError, SetupErrorKind};
use crate::frozen::{Finished, Frozen, FrozenModule};
use crate::range::{Limits, Number};
use crate::stream::StreamSource;
use crate::value::Value;

/// Bytes of the longest name.
pub const NAME_LEN_MAX: usize = 32;

/// Bytes a storage's model buffer has at least: the model of a registry with an error fits.
const MODEL_LEN_MIN: usize = 256;

/// The memory of a [Registry], in a `static` of the firmware: room for `ITEMS` items and `MODEL` bytes of model.
///
/// A `static_cell::ConstStaticCell` hands it out: it is made at build time and takes no flash, while a value made at
/// start is built on the stack first.
///
/// The model takes about 70 bytes, 10 per item and its name and doc. The first number with a unit or a range adds 200
/// to 550 bytes, another unit about 170. [Frozen::model_len] is what an API took. A model that doesn't fit is a
/// [SetupErrorKind::ModelTooLong].
pub struct Storage<const ITEMS: usize, const MODEL: usize> {
    entries: [Slot; ITEMS],
    model: [u8; MODEL],
}

impl<const ITEMS: usize, const MODEL: usize> Storage<ITEMS, MODEL> {
    /// Empty storage.
    pub const fn new() -> Self {
        const {
            assert!(MODEL >= MODEL_LEN_MIN, "a model of 256 bytes at least");
        };
        Storage {
            entries: [const { Slot::FREE }; ITEMS],
            model: [0; MODEL],
        }
    }
}

impl<const ITEMS: usize, const MODEL: usize> Default for Storage<ITEMS, MODEL> {
    fn default() -> Self {
        Self::new()
    }
}

/// An item of the table; its id is its place.
#[derive(Clone, Copy)]
pub(crate) struct Entry {
    pub name: &'static str,
    pub doc: &'static str,
    pub kind: Kind,
}

/// What an [Entry] is.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Property {
        source: &'static dyn Source,
        limits: Limits,
        writable: bool,
    },
    Method {
        callee: &'static dyn Callee,
        arguments: &'static [&'static str],
    },
}

/// A place of the table.
///
/// Its tag is a byte of its own and 0 for a free one: a `static` table is zeros, which take no flash. An
/// `Option<Entry>` keeps its `None` in a niche whose value is not 0.
#[repr(u8)]
pub(crate) enum Place {
    Free = 0,
    Used(Entry),
}

impl Place {
    pub fn entry(&self) -> Option<&Entry> {
        match self {
            Place::Used(entry) => Some(entry),
            Place::Free => None,
        }
    }

    fn entry_mut(&mut self) -> Option<&mut Entry> {
        match self {
            Place::Used(entry) => Some(entry),
            Place::Free => None,
        }
    }
}

/// Room for one item, for memory that isn't a [Storage]: see [Registry::in_parts].
#[repr(transparent)]
pub struct Slot(pub(crate) Place);

impl Slot {
    /// Without an item.
    pub const FREE: Slot = Slot(Place::Free);

    pub(crate) fn entry(&self) -> Option<&Entry> {
        self.0.entry()
    }
}

/// The items by id.
pub(crate) type Table = [Slot];

/// An API while it is put together, see the [crate docs](crate).
///
/// Every call checks its item. The first mistake stays ([error](Self::error)) and later calls do nothing, so a
/// firmware needs no error handling of its own: [freeze](Self::freeze) gives a device that tells it.
pub struct Registry {
    entries: &'static mut Table,
    model: &'static mut [u8],
    len: usize,
    name: &'static str,
    doc: &'static str,
    version: Version<'static>,
    error: Option<SetupError>,
}

impl Registry {
    /// An API without items named `name`, by the rules of [SetupErrorKind::BadName]: clients see it as the name of
    /// the API's crate.
    pub fn new<const ITEMS: usize, const MODEL: usize>(
        storage: &'static mut Storage<ITEMS, MODEL>,
        name: &'static str,
    ) -> Self {
        Self::in_parts(&mut storage.entries, &mut storage.model, name)
    }

    /// [new](Self::new) in memory whose size is known only at start, as the C interface gets it: a slot for each item,
    /// and the buffer of the model, 256 bytes at least. In a shorter one the device can't even tell a mistake.
    pub fn in_parts(
        slots: &'static mut [Slot],
        model: &'static mut [u8],
        name: &'static str,
    ) -> Self {
        let mut registry = Registry {
            entries: slots,
            model,
            len: 0,
            name,
            doc: "",
            version: Version::new(0, 1, 0),
            error: None,
        };
        if !is_name(name) {
            registry.name = "registry";
            registry.fail(SetupErrorKind::BadName, name);
        }
        registry
    }

    /// The version clients are shown, 0.1.0 without this call.
    pub fn version(&mut self, major: u32, minor: u32, patch: u32) -> &mut Self {
        self.version = Version::new(major, minor, patch);
        self
    }

    /// One line about the whole API.
    pub fn doc(&mut self, doc: &'static str) -> &mut Self {
        self.doc = doc;
        self
    }

    /// A property clients read and write, its value in `cell`.
    pub fn property<T: Value>(
        &mut self,
        name: &'static str,
        cell: &'static Cell<T>,
    ) -> Property<'_, T> {
        Property {
            item: self.source(name, cell),
            _value: PhantomData,
        }
    }

    /// A method that runs `function`: a function or a closure without captures, of up to four arguments, see
    /// [Handler]. It runs where the server is polled, so it never waits.
    ///
    /// ```
    /// # use ww_registry::{Registry, Storage};
    /// # let storage: &'static mut Storage<8, 1024> = Box::leak(Box::new(Storage::new()));
    /// # let mut app = Registry::new(storage, "oven");
    /// app.method("add", |a: u8, b: u8| u16::from(a) + u16::from(b)).arguments(&["a", "b"]);
    /// # assert_eq!(app.error(), None);
    /// ```
    pub fn method<F: Handler<S>, S: 'static>(
        &mut self,
        name: &'static str,
        function: F,
    ) -> Method<'_> {
        self.callee(name, Function::<F, S>::of(function))
    }

    /// A method without arguments that pulls `trigger`, for work the main loop does.
    pub fn trigger(&mut self, name: &'static str, trigger: &'static Trigger) -> Method<'_> {
        self.callee(name, trigger)
    }

    /// A stream clients open, its items pushed into `stream`. Not served yet: [SetupErrorKind::Unsupported]
    /// (SRV-124).
    pub fn stream(&mut self, name: &'static str, stream: &'static dyn StreamSource) -> &mut Self {
        _ = stream;
        self.fail(SetupErrorKind::Unsupported, name);
        self
    }

    /// [property](Self::property) for a value known without its type.
    pub fn source(&mut self, name: &'static str, source: &'static dyn Source) -> Item<'_> {
        let limits = source.limits();
        let kind = Kind::Property {
            source,
            limits,
            writable: true,
        };
        let mut item = self.add(name, kind);
        if !limits.is_valid() {
            item.fail(SetupErrorKind::BadRange);
        }
        item
    }

    /// [method](Self::method) for a function known without its types.
    pub fn callee(&mut self, name: &'static str, callee: &'static dyn Callee) -> Method<'_> {
        let kind = Kind::Method {
            callee,
            arguments: &[],
        };
        Method {
            item: self.add(name, kind),
        }
    }

    /// The item registered last, to say more about it in a later call. After a mistake its calls do nothing.
    pub fn last_item(&mut self) -> Item<'_> {
        let index = match self.error {
            Some(_) => None,
            None => self.len.checked_sub(1),
        };
        Item {
            registry: self,
            index,
        }
    }

    /// The first mistake so far. The length of the model shows only at [freeze](Self::freeze).
    pub fn error(&self) -> Option<SetupError> {
        self.error
    }

    /// Fix the API and write its model, to serve it as the whole device. After a mistake the result serves the
    /// property `setup_error` alone, never a part of the API.
    pub fn freeze(self) -> Frozen {
        Frozen::new(self.finish())
    }

    /// [freeze](Self::freeze) for a mount slot of a device with an API of its own.
    ///
    /// When an item has a doc the model takes twice the room: the slot reads the one without docs too.
    pub fn freeze_module(self) -> FrozenModule {
        FrozenModule::new(self.finish())
    }

    fn finish(self) -> Finished {
        let entries: &'static Table = self.entries;
        Finished {
            entries: entries.get(..self.len).unwrap_or_default(),
            model: self.model,
            name: self.name,
            doc: self.doc,
            version: self.version,
            error: self.error,
        }
    }

    fn add(&mut self, name: &'static str, kind: Kind) -> Item<'_> {
        let mut index = None;
        let used = self.entries.get(..self.len).unwrap_or_default();
        if !is_name(name) {
            self.fail(SetupErrorKind::BadName, name);
        } else if used
            .iter()
            .filter_map(Slot::entry)
            .any(|entry| entry.name == name)
        {
            self.fail(SetupErrorKind::DuplicateName, name);
        } else if let Some(entry) = self.entries.get_mut(self.len) {
            *entry = Slot(Place::Used(Entry {
                name,
                doc: "",
                kind,
            }));
            index = Some(self.len);
            self.len += 1;
        } else {
            self.fail(SetupErrorKind::TableFull, name);
        }
        Item {
            registry: self,
            index,
        }
    }

    pub(crate) fn fail(&mut self, kind: SetupErrorKind, item: &'static str) {
        self.error.get_or_insert(SetupError { kind, item });
    }
}

/// Whether `name` can name an item: it is an identifier of Rust, Python and C, and of a trait printed from it.
fn is_name(name: &str) -> bool {
    name.len() <= NAME_LEN_MAX
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// An item just registered, to say more about it. After a mistake its calls do nothing.
pub struct Item<'r> {
    registry: &'r mut Registry,
    index: Option<usize>,
}

impl Item<'_> {
    /// One line about it, shown by clients.
    pub fn doc(mut self, doc: &'static str) -> Self {
        if let Some(entry) = self.entry() {
            entry.doc = doc;
        }
        self
    }

    /// Clients read it and can't write it. Nothing for a method.
    pub fn read_only(mut self) -> Self {
        if let Some(Entry {
            kind: Kind::Property { writable, .. },
            ..
        }) = self.entry()
        {
            *writable = false;
        }
        self
    }

    /// The values clients may write. Nothing for a method.
    pub fn limits(mut self, range: Limits) -> Self {
        let Some(Entry {
            kind: Kind::Property { limits, .. },
            ..
        }) = self.entry()
        else {
            return self;
        };
        if range.is_valid() && limits.contains(&range) {
            *limits = range;
        } else {
            self.fail(SetupErrorKind::BadRange);
        }
        self
    }

    /// The registry's first mistake: the C interface returns it from each call.
    pub fn error(&self) -> Option<SetupError> {
        self.registry.error
    }

    /// Record a mistake about this item.
    pub fn fail(&mut self, kind: SetupErrorKind) {
        let name = self.entry().map_or("", |entry| entry.name);
        self.registry.fail(kind, name);
    }

    fn entry(&mut self) -> Option<&mut Entry> {
        self.registry.entries.get_mut(self.index?)?.0.entry_mut()
    }
}

/// A property just registered, to say more about it.
pub struct Property<'r, T> {
    item: Item<'r>,
    _value: PhantomData<fn() -> T>,
}

impl<T: Value> Property<'_, T> {
    /// One line about it, shown by clients.
    pub fn doc(mut self, doc: &'static str) -> Self {
        self.item = self.item.doc(doc);
        self
    }

    /// Clients read it and can't write it.
    pub fn read_only(mut self) -> Self {
        self.item = self.item.read_only();
        self
    }

    /// The values clients may write, in the unit of the property. The device refuses others, and so do clients
    /// before they send. Within the type's own range; the ends of a float have at most nine decimals.
    pub fn range(mut self, range: RangeInclusive<T::Raw>) -> Self
    where
        T::Raw: Number,
    {
        let (min, max) = range.into_inner();
        self.item = self.item.limits(T::Raw::range(min, max));
        self
    }
}

/// A method just registered, to say more about it.
pub struct Method<'r> {
    item: Item<'r>,
}

impl Method<'_> {
    /// One line about it, shown by clients.
    pub fn doc(mut self, doc: &'static str) -> Self {
        self.item = self.item.doc(doc);
        self
    }

    /// The names of the arguments, in order; `arg0`, `arg1`, .. without this call.
    pub fn arguments(mut self, names: &'static [&'static str]) -> Self {
        let Some(Entry {
            kind: Kind::Method { callee, arguments },
            ..
        }) = self.item.entry()
        else {
            return self;
        };
        let is_each_named = callee.argument(names.len()).is_none()
            && (names.is_empty() || callee.argument(names.len() - 1).is_some());
        let is_distinct = names
            .iter()
            .enumerate()
            .all(|(at, name)| is_name(name) && !names.iter().take(at).any(|other| other == name));
        if is_each_named && is_distinct {
            *arguments = names;
        } else {
            self.item.fail(SetupErrorKind::BadArguments);
        }
        self
    }

    /// The registry's first mistake.
    pub fn error(&self) -> Option<SetupError> {
        self.item.error()
    }
}
