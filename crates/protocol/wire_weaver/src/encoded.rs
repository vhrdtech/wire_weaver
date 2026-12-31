//! [`Encoded`]: an answer whose bytes were made when the firmware was built (SRV-121).

use core::marker::PhantomData;
use shrink_wrap::RawUnsized;
use shrink_wrap::wire_hash::WireHash;

/// A constant `T` as the bytes the ordinary encoder made of it on the build machine.
///
/// A handler returns it in place of `T`: `RpcResult<Encoded<T>>` of a method, `GetResult<Encoded<T>, E>` of a property,
/// and a `const` item with `const_model = "NAME=encoded"`. The bytes on the wire are those of `T`, and the firmware
/// links neither the value nor the encoder of its type.
///
/// Only the file a build script writes with `wire_weaver_core::answers` makes one: there the value was checked to be
/// a `T`, and read back from its bytes. The hash of `T`'s wire format goes with the bytes, and a firmware whose `T` has
/// another one (a feature that adds a variant, another version) does not compile.
pub struct Encoded<T> {
    bytes: RawUnsized<'static>,
    _type: PhantomData<fn() -> T>,
}

impl<T> Encoded<T> {
    /// The bytes of the value, as `T::to_ww_bytes` gives them.
    pub const fn as_bytes(&self) -> &'static [u8] {
        self.bytes.0
    }

    /// The bytes as a value to write, for the dispatcher.
    #[doc(hidden)]
    pub const fn raw(&self) -> &RawUnsized<'static> {
        &self.bytes
    }
}

impl<T: WireHash> Encoded<T> {
    /// What a build script's file calls, not to be called by hand: nothing here can check that `bytes` are a `T`.
    /// `built` is the wire hash of `T` in the build script.
    ///
    /// # Panics
    ///
    /// At compile time, when `T` is another type here than it was in the build script.
    #[doc(hidden)]
    pub const fn from_build_script(bytes: &'static [u8], built: u64) -> Self {
        let same = match T::WIRE_HASH {
            Some(here) => here == built,
            None => false,
        };
        assert!(
            same,
            "this type is another one in the build script: give its crate the same version and features under \
             [build-dependencies] as under [dependencies]"
        );
        Encoded {
            bytes: RawUnsized(bytes),
            _type: PhantomData,
        }
    }
}

// not derived: a derive would ask for `T: Copy`
impl<T> Clone for Encoded<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Encoded<T> {}

impl<T> core::fmt::Debug for Encoded<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&self.bytes, f)
    }
}
