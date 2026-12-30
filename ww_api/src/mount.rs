//! Types of mount slots (SRV-76): `mount!(hub)` declares one slot whose API is known only at run time,
//! `mounts!(ext)` an array of them keyed by name.
//!
//! A slot is a fixed level of two items: `presence` (id 0), a read-only observed [MountPresence], and `api` (id 1),
//! the root of whatever API is mounted there. A request under `api` reaches the mounted backend with the slot's path
//! taken off. The parent's API hash covers only the declaration, never the mounted API: that one has its own
//! introspection, hash and version, in [MountPresence::Up].

use shrink_wrap::prelude::*;
use ww_version::{ApiHashPair, FullVersion, WireVersion};
#[cfg(feature = "std")]
use ww_version::{ApiHashPairOwned, FullVersionOwned};

/// Which load of a mount slot is there, counted by the slot. It wraps, so only a difference says something.
// a type of its own, not a `Seq`: an API with a slot describes it to clients in 90 bytes less
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    transparent
)]
pub struct LoadCount(pub u8);

impl LoadCount {
    /// The count after one more load.
    #[must_use]
    pub const fn next(self) -> Self {
        LoadCount(self.0.wrapping_add(1))
    }
}

/// Which API a request into a mount slot was built for (SRV-129): the first 4 bytes of the mounted API's hash without
/// docs, as the slot's `presence` names it. [of](Self::of) and [of_owned](Self::of_owned) make it, nothing else does.
///
/// It tells a request that comes after the module was replaced from one built for the module there now. It guards
/// against that accident, not against a module that lies about its API.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, PartialEq, Eq, Hash),
    transparent
)]
pub struct ApiTag([u8; 4]);

impl ApiTag {
    /// The tag of the API with this hash, `None` for a hash of fewer than 4 bytes: such an API can't be told from
    /// another one.
    pub fn of(hash: &ApiHashPair<'_>) -> Option<Self> {
        let mut bytes = hash.no_docs.hash.iter();
        let mut tag = [0; 4];
        for byte in &mut tag {
            *byte = bytes.next()?.ok()?;
        }
        Some(ApiTag(tag))
    }

    /// [of](Self::of) for the owned form of a hash.
    #[cfg(feature = "std")]
    pub fn of_owned(hash: &ApiHashPairOwned) -> Option<Self> {
        hash.no_docs.hash.first_chunk().copied().map(ApiTag)
    }
}

impl core::fmt::Debug for ApiTag {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ApiTag({:08x})", u32::from_be_bytes(self.0))
    }
}

/// Whether a mount slot has a backend, and which API it serves.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug), ww_repr = nib)]
pub enum MountPresence<'i> {
    /// Nothing is mounted: a request under the slot's `api` fails at once with `Unavailable`.
    Absent,
    /// A backend is mounted and serves the API `api`.
    Up {
        /// Crate and version of the mounted API.
        api: FullVersion<'i>,
        /// Hashes of the mounted API's introspection data: a client relearns the slot's API only when they change.
        hash: ApiHashPair<'i>,
        /// Wire version of the mounted API crate, `None` when it declares none.
        wire: Option<WireVersion>,
        /// Which load of the slot this is, so a client sees that a backend with the same API replaced the one before.
        /// It wraps. `None`: the slot doesn't count its loads, and doesn't check which API a request was built for.
        #[default = None]
        load: Option<LoadCount>,
    },
}

/// Name of a slot of `mounts!(name)`, the key a client addresses the slot by: at most 64 bytes.
#[derive_shrink_wrap(
    owned(feature = "std"),
    derive(Clone, Debug, PartialEq, Eq),
    derive_borrowed(Copy)
)]
pub struct MountName<'i>(pub MaxLen<&'i str, 64>);
