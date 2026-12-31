//! [Verbatim]: a value kept as the bytes it was written with, decoded on demand.

use core::fmt::{Debug, Formatter};
use core::hash::{Hash, Hasher};
use core::marker::PhantomData;

use shrink_wrap::{
    BufReader, BufWriter, DeserializeShrinkWrap, ElementSize, Error, RawUnsized,
    SerializeShrinkWrap,
};
#[cfg(feature = "std")]
use shrink_wrap::{
    BufWriterOwned, DeserializeShrinkWrapOwned, RawUnsizedOwned, SerializeShrinkWrapOwned,
};

/// `Unsized`, or a compile error: the bytes of any other value can't be cut out of its parent.
const fn evolvable(size: ElementSize) -> ElementSize {
    assert!(
        matches!(size, ElementSize::Unsized),
        "Verbatim holds only an evolvable (Unsized) value"
    );
    size
}

/// The bytes of a `T` as its writer wrote them, decoded by [read](Self::read) on demand (EVO-104).
///
/// For a record that is hashed or signed: a reader whose `T` is of another version decodes it to a value that
/// encodes to other bytes, so the hash is checked over [bytes](Self::bytes), and the record is stored and passed on
/// as them. Writing a `Verbatim` writes these bytes and never encodes a `T` again.
///
/// On the wire and in the API model it is a `T`: replacing a field's `T` by `Verbatim<T>`, or back, changes no byte,
/// and the evolution checker compares `T`. `T` must be evolvable (`Unsized`); another type doesn't compile.
///
/// It goes into a field of a struct or enum. A `T` with a lifetime is named through a pair of aliases, since the
/// owned type of a field `Name<'i>` is `NameOwned`:
///
/// ```
/// use ww_api::{Verbatim, VerbatimOwned, prelude::*};
///
/// #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
/// pub struct Change<'i> {
///     pub what: &'i str,
/// }
///
/// pub type ChangeBytes<'i> = Verbatim<'i, Change<'i>>;
/// pub type ChangeBytesOwned = VerbatimOwned<ChangeOwned>;
///
/// #[derive_shrink_wrap(owned, derive(Debug, Clone, PartialEq))]
/// pub struct Logged<'i> {
///     pub change: ChangeBytes<'i>,
///     pub hash: [u8; 32],
/// }
/// ```
///
/// A value without a size of its own is refused:
///
/// ```compile_fail
/// ww_api::VerbatimOwned::<u32>::encode(&5);
/// ```
pub struct Verbatim<'i, T> {
    bytes: &'i [u8],
    ty: PhantomData<fn() -> T>,
}

impl<'i, T> Verbatim<'i, T> {
    /// The value whose bytes are `bytes`. They are not checked: [read](Self::read) fails when they are not a `T`.
    pub const fn from_bytes(bytes: &'i [u8]) -> Self {
        Self {
            bytes,
            ty: PhantomData,
        }
    }

    /// The bytes as written: what a hash or a signature of the value covers.
    pub const fn bytes(&self) -> &'i [u8] {
        self.bytes
    }

    /// Decodes the value. A field appended since it was written reads as its default, one this `T` doesn't know is
    /// skipped.
    pub fn read(&self) -> Result<T, Error>
    where
        T: DeserializeShrinkWrap<'i>,
    {
        const { evolvable(T::ELEMENT_SIZE) };
        T::from_ww_bytes(self.bytes)
    }

    /// `value` in the bytes this build writes, put into `buf`: for the value's writer only.
    pub fn encode(value: &T, buf: &'i mut [u8]) -> Result<Self, Error>
    where
        T: SerializeShrinkWrap,
    {
        const { evolvable(T::ELEMENT_SIZE) };
        value.to_ww_bytes(buf).map(|bytes| Self::from_bytes(bytes))
    }
}

impl<T: SerializeShrinkWrap> SerializeShrinkWrap for Verbatim<'_, T> {
    const ELEMENT_SIZE: ElementSize = evolvable(T::ELEMENT_SIZE);
    const PUSHES_LEN: bool = false;

    fn ser_shrink_wrap(&self, wr: &mut BufWriter) -> Result<(), Error> {
        RawUnsized(self.bytes).ser_shrink_wrap(wr)
    }
}

impl<'i, T: DeserializeShrinkWrap<'i>> DeserializeShrinkWrap<'i> for Verbatim<'i, T> {
    const ELEMENT_SIZE: ElementSize = evolvable(T::ELEMENT_SIZE);

    fn des_shrink_wrap<'di>(rd: &'di mut BufReader<'i>) -> Result<Self, Error> {
        RawUnsized::des_shrink_wrap(rd).map(|raw| Self::from_bytes(raw.0))
    }
}

impl<T> Clone for Verbatim<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Verbatim<'_, T> {}

/// Equal when the bytes are: two versions of one value may read the same and still differ.
impl<T> PartialEq for Verbatim<'_, T> {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

impl<T> Eq for Verbatim<'_, T> {}

impl<T> Hash for Verbatim<'_, T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bytes.hash(state);
    }
}

impl<T> Debug for Verbatim<'_, T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Debug::fmt(&RawUnsized(self.bytes), f)
    }
}

/// [Verbatim] that owns its bytes; `T` is the owned type.
#[cfg(feature = "std")]
pub struct VerbatimOwned<T> {
    bytes: Vec<u8>,
    ty: PhantomData<fn() -> T>,
}

#[cfg(feature = "std")]
impl<T> VerbatimOwned<T> {
    /// The value whose bytes are `bytes`, see [Verbatim::from_bytes].
    pub const fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            ty: PhantomData,
        }
    }

    /// The bytes as written: what a hash or a signature of the value covers.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The bytes as written, taken out.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Decodes the value, see [Verbatim::read].
    pub fn read(&self) -> Result<T, Error>
    where
        T: DeserializeShrinkWrapOwned,
    {
        const { evolvable(T::ELEMENT_SIZE) };
        T::from_ww_bytes_owned(&self.bytes)
    }

    /// `value` in the bytes this build writes: for the value's writer only.
    pub fn encode(value: &T) -> Result<Self, Error>
    where
        T: SerializeShrinkWrapOwned,
    {
        const { evolvable(T::ELEMENT_SIZE) };
        value.to_ww_bytes_owned().map(Self::from_bytes)
    }
}

#[cfg(feature = "std")]
impl<T: SerializeShrinkWrapOwned> SerializeShrinkWrapOwned for VerbatimOwned<T> {
    const ELEMENT_SIZE: ElementSize = evolvable(T::ELEMENT_SIZE);

    fn ser_shrink_wrap_owned(&self, wr: &mut BufWriterOwned) -> Result<(), Error> {
        RawUnsized(&self.bytes).ser_shrink_wrap_owned(wr)
    }
}

#[cfg(feature = "std")]
impl<T: DeserializeShrinkWrapOwned> DeserializeShrinkWrapOwned for VerbatimOwned<T> {
    const ELEMENT_SIZE: ElementSize = evolvable(T::ELEMENT_SIZE);

    fn des_shrink_wrap_owned(rd: &mut BufReader<'_>) -> Result<Self, Error> {
        RawUnsizedOwned::des_shrink_wrap_owned(rd).map(|raw| Self::from_bytes(raw.0))
    }
}

#[cfg(feature = "std")]
impl<T> Clone for VerbatimOwned<T> {
    fn clone(&self) -> Self {
        Self::from_bytes(self.bytes.clone())
    }
}

/// Equal when the bytes are, see [Verbatim].
#[cfg(feature = "std")]
impl<T> PartialEq for VerbatimOwned<T> {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

#[cfg(feature = "std")]
impl<T> Eq for VerbatimOwned<T> {}

#[cfg(feature = "std")]
impl<T> Hash for VerbatimOwned<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bytes.hash(state);
    }
}

#[cfg(feature = "std")]
impl<T> Debug for VerbatimOwned<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        Debug::fmt(&RawUnsized(&self.bytes), f)
    }
}
