//! What a request carries to its item (SRV-93): the arguments of a call, the value of a write, the item of a sink, as
//! [Resource::payload](super::Resource::payload) gives them to the hook.

use std::borrow::Cow;
use std::fmt;
use std::vec::Vec;

use shrink_wrap::SerializeShrinkWrapOwned;

/// What the bytes of a [Payload] are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PayloadKind {
    /// The arguments of a method, a stream function or a keyed array's `index_of`, as one evolvable struct.
    Args,
    /// The value of a write: a property's, or an item of a plain sink (a `Write` request names both; the model's
    /// item tells them apart).
    Value,
    /// An item written to a credit sink (`SinkWrite`).
    Item,
}

/// The values a request carries to its item: borrowed from the request a server received, or the values of a call
/// in the same process, encoded only when the hook asks for their [bytes](Self::bytes).
#[derive(Clone, Copy)]
pub struct Payload<'a> {
    kind: PayloadKind,
    source: Source<'a>,
}

#[derive(Clone, Copy)]
enum Source<'a> {
    /// The bytes of a request, as received.
    Wire(&'a [u8]),
    /// The values of a call in the same process.
    Local(&'a (dyn Encode + Sync)),
}

/// Values that encode as the bytes a client would send for them.
trait Encode {
    fn encode(&self) -> Result<Vec<u8>, shrink_wrap::Error>;
}

impl<T: SerializeShrinkWrapOwned> Encode for T {
    fn encode(&self) -> Result<Vec<u8>, shrink_wrap::Error> {
        self.to_ww_bytes_owned()
    }
}

impl<'a> Payload<'a> {
    /// The payload of kind `kind` in `bytes`, as a request carries it.
    pub fn wire(kind: PayloadKind, bytes: &'a [u8]) -> Self {
        Payload {
            kind,
            source: Source::Wire(bytes),
        }
    }

    /// The payload of kind `kind` of a call in the same process: `value` is what a client would serialize for the
    /// request (the arguments' struct, the property's value), encoded when the hook asks for it.
    pub fn local<T: SerializeShrinkWrapOwned + Sync>(kind: PayloadKind, value: &'a T) -> Self {
        Payload {
            kind,
            source: Source::Local(value),
        }
    }

    /// What the bytes are.
    pub fn kind(&self) -> PayloadKind {
        self.kind
    }

    /// The bytes a request carries: borrowed from a received request, encoded now for a call in the same process.
    ///
    /// # Errors
    ///
    /// The encoder's error for a value of a call in the same process that doesn't serialize (a string longer than
    /// its bound).
    pub fn bytes(&self) -> Result<Cow<'a, [u8]>, shrink_wrap::Error> {
        match self.source {
            Source::Wire(bytes) => Ok(Cow::Borrowed(bytes)),
            Source::Local(value) => value.encode().map(Cow::Owned),
        }
    }
}

impl fmt::Debug for Payload<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("Payload");
        s.field("kind", &self.kind);
        match self.source {
            Source::Wire(bytes) => s.field("bytes", &bytes.len()),
            Source::Local(_) => s.field("bytes", &"local"),
        };
        s.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_bytes_are_borrowed_and_local_values_encoded() {
        let request = [1u8, 2, 3];
        let wire = Payload::wire(PayloadKind::Value, &request);
        assert!(matches!(wire.bytes(), Ok(Cow::Borrowed(b)) if b == request));
        let value = 0x1234u16;
        let local = Payload::local(PayloadKind::Value, &value);
        assert_eq!(
            local.bytes().expect("a u16 encodes").as_ref(),
            value.to_ww_bytes_owned().expect("a u16 encodes")
        );
        assert_eq!(local.kind(), PayloadKind::Value);
    }
}
