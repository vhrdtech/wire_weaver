//! An API's introspection data written into a fixed buffer, item by item: for a device that puts its API together at
//! run time, with neither a heap nor every item in memory at once.
//!
//! [write_bundle] writes what [ApiBundle](crate::ApiBundle)'s own serializer writes for the same data, field by field:
//! no [Type](crate::Type) is ever built, which is large to hold and brings the code of every kind of type along. A
//! [BundleSource] hands it one item and one type at a time in the small forms of [parts].

use core::marker::PhantomData;

pub mod parts;

use shrink_wrap::RefVecBuilder;
use shrink_wrap::buf_writer::UnsizedBuilder;
use shrink_wrap::prelude::*;
use ww_version::{FullVersion, WireVersion};

use crate::{ApiItem, ApiLevel, ApiLevelLocation, MAGIC, Meta, TypeLocation, VERSION};

/// What [write_bundle] writes besides the items and types.
#[derive(Debug, Clone, Copy)]
pub struct BundleHead<'a> {
    /// The name of the root trait.
    pub trait_name: &'a str,
    /// The docs of the root trait, a line each.
    pub docs: &'a [&'a str],
    /// The crates `crate_idx` counts, the root's first.
    pub crates: &'a [FullVersion<'a>],
    /// The wire version of the root's crate.
    pub wire: Option<WireVersion>,
}

/// The items and types of a bundle, asked for in the order of the bytes.
pub trait BundleSource {
    /// Push every item of the root.
    ///
    /// # Errors
    ///
    /// Those of the list's own calls.
    fn items(&self, list: &mut ItemList<'_, '_>) -> Result<(), ShrinkWrapError>;

    /// Push every type the items name by index, in the order of the indices.
    ///
    /// # Errors
    ///
    /// Those of the list's own calls.
    fn types(&self, list: &mut TypeList<'_, '_>) -> Result<(), ShrinkWrapError>;
}

/// A list of a bundle while it is written.
pub struct ListWriter<'w, 'b, T> {
    wr: &'w mut BufWriter<'b>,
    list: RefVecBuilder<T>,
    _element: PhantomData<fn(&T)>,
}

/// The items of the root trait.
pub type ItemList<'w, 'b> = ListWriter<'w, 'b, ApiItem<'static>>;

/// The types of a bundle.
pub type TypeList<'w, 'b> = ListWriter<'w, 'b, TypeLocation<'static>>;

/// Write the bundle of `head` and `source` into `buf`.
///
/// # Errors
///
/// When it doesn't fit `buf`, or a source's own error.
pub fn write_bundle<'b>(
    buf: &'b mut [u8],
    head: &BundleHead<'_>,
    source: &dyn BundleSource,
) -> Result<&'b [u8], ShrinkWrapError> {
    let mut wr = BufWriter::new(buf);
    wr.write(&MAGIC)?;
    wr.write(&VERSION)?;

    // `ApiLevel`, field by field; an unsized value of a struct has its length around it
    const {
        assert!(
            matches!(
                <ApiLevel<'static> as SerializeShrinkWrap>::ELEMENT_SIZE,
                ElementSize::Unsized
            ),
            "a level is written with its length"
        )
    };
    let level = UnsizedBuilder::new(&mut wr)?;
    wr.write(&RefVec::Slice { slice: head.docs })?;
    wr.write(&UNib32(0))?;
    wr.write(&head.trait_name)?;
    let mut items = ListWriter {
        list: RefVecBuilder::new(&mut wr)?,
        wr: &mut wr,
        _element: PhantomData,
    };
    source.items(&mut items)?;
    let ListWriter { list, .. } = items;
    list.finish(&mut wr)?;
    wr.write(&None::<UNib32>)?;
    wr.write(&None::<Meta<'_>>)?;
    level.finish(&mut wr)?;

    let mut types = ListWriter {
        list: RefVecBuilder::new(&mut wr)?,
        wr: &mut wr,
        _element: PhantomData,
    };
    source.types(&mut types)?;
    let ListWriter { list, .. } = types;
    list.finish(&mut wr)?;
    wr.write(&RefVec::<ApiLevelLocation<'_>>::Slice { slice: &[] })?;
    wr.write(&RefVec::Slice { slice: head.crates })?;
    // the fields from here on are left out from the last one that isn't its default (`elide_defaults`)
    if head.wire.is_some() {
        wr.write(&None::<RefVec<'_, UNib32>>)?;
        wr.write(&head.wire)?;
    }
    wr.finish_and_take()
}

#[cfg(all(test, feature = "std"))]
mod tests;
