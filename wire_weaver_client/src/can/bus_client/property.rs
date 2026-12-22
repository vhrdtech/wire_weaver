//! A property of a role on every node of a target: read, write, and a value for each node in one message.

use std::fmt::Debug;
use std::marker::PhantomData;
use std::sync::Arc;

use wire_weaver::shrink_wrap::prelude::*;
use ww_chorus::ChorusErrorOwned;
use ww_version::WireVersion;

use super::budget::ReplyLen;
use super::request::{How, Op, Payload};
use super::session::{SessionCall, trait_item};
use super::{BusRequest, BusScope, Collected, resource_path};
use crate::{Error, OutcomeError};

/// The access of a property that can be read only.
pub struct ReadOnly;
/// The access of a property that can be read and written.
pub struct ReadWrite;
/// The access of a property that can be written only.
pub struct WriteOnly;

/// The access of a [BusProperty] that can be read.
pub trait Readable {}
/// The access of a [BusProperty] that can be written.
pub trait Writable {}

impl Readable for ReadOnly {}
impl Readable for ReadWrite {}
impl Writable for ReadWrite {}
impl Writable for WriteOnly {}

/// The types of a [BusProperty], which holds no value of them.
type Types<T, A, E> = fn() -> (T, A, E);

/// A property of type `T` of a role, on the nodes of a target. `A` is its access ([ReadOnly], [ReadWrite],
/// [WriteOnly]), `E` the error of a write: [Error], or [CallError](crate::CallError) for one with an error type.
pub struct BusProperty<T, A = ReadWrite, E = Error> {
    scope: BusScope,
    path: Arc<[u32]>,
    resource: &'static str,
    _types: PhantomData<Types<T, A, E>>,
}

impl<T, A, E> BusProperty<T, A, E> {
    pub(super) fn new(scope: BusScope, path: Arc<[u32]>, resource: &'static str) -> Self {
        BusProperty {
            scope,
            path,
            resource,
            _types: PhantomData,
        }
    }

    /// The property is in the bus API since this wire version, see [BusRequest::since].
    pub fn since(mut self, since: WireVersion) -> Self {
        self.scope = self.scope.since(since);
        self
    }

    fn request<R, F>(
        self,
        op: Op,
        data: Result<Vec<u8>, Error>,
        how: How<R, F>,
    ) -> BusRequest<R, F> {
        let path = self.path;
        let payload = data.map(|data| Payload::Item { op, path, data });
        BusRequest::new(&self.scope, payload, how)
    }
}

impl<T, A, E> BusProperty<T, A, E>
where
    T: DeserializeShrinkWrapOwned + Debug + Send + 'static,
    A: Readable,
{
    /// A read of the property from every node.
    pub fn read(self) -> BusRequest<T, Error> {
        let (role, path) = (self.scope.role, self.path.clone());
        let session: SessionCall<T, Error> = Box::new(move |node, terms, _| {
            let path = resource_path(&path);
            let mut read = node
                .commander()
                .prepare_read::<T>(trait_item(role, &path))
                .priority(terms.priority)
                .with_timeout(terms.timeout);
            if let Some(t) = terms.at {
                read = read.at(t);
            }
            Ok(Box::pin(read.read()))
        });
        let how = How {
            decode: |bytes, _| Ok(T::from_ww_bytes_owned(bytes)?),
            session,
            resource: self.resource,
            reply_len: ReplyLen::of(<T as DeserializeShrinkWrapOwned>::ELEMENT_SIZE),
        };
        self.request(Op::Read, Ok(Vec::new()), how)
    }

    /// Reads the property from every node: [Self::read] and [BusRequest::collect].
    ///
    /// # Errors
    ///
    /// See [BusRequest::collect].
    pub async fn collect(self) -> Result<Collected<T, Error>, Error> {
        self.read().collect().await
    }
}

impl<T, A, E> BusProperty<T, A, E>
where
    T: SerializeShrinkWrapOwned,
    A: Writable,
    E: OutcomeError + Send + 'static,
{
    /// A write of `value` to every node.
    pub fn write(self, value: T) -> BusRequest<(), E> {
        let data = value.to_ww_bytes_owned().map_err(Error::from);
        let how = self.write_how(|_, data| Ok(data));
        self.request(Op::Write, data, how)
    }

    /// A write of a value to each node, all in one message: the first one to the node with rank 0. For
    /// [BusTarget::All](super::BusTarget::All) the rank is the node's among all nodes with the role. A node whose rank
    /// has no value refuses with [ChorusErrorOwned::NoSlot], as does one asked alone, which has no rank.
    ///
    /// Sending it fails when `T` has no fixed size on the wire, or when there are more values than members.
    pub fn write_each(self, values: impl IntoIterator<Item = T>) -> BusRequest<(), E> {
        let each = serialize_each(self.resource, values, self.scope.members);
        let (data, size) = match each {
            Ok((data, size)) => (Ok(data), size),
            Err(e) => (Err(e), 0),
        };
        let how = self.write_how(move |rank, data| {
            let value = rank.and_then(|rank| data.get(rank * size..(rank + 1) * size));
            value.ok_or(ChorusErrorOwned::NoSlot)
        });
        self.request(Op::WriteEach, data, how)
    }

    /// How a write reaches a node, `pick` taking from the data what is for the node's rank.
    fn write_how<P>(&self, pick: P) -> How<(), E>
    where
        P: Fn(Option<usize>, &[u8]) -> Result<&[u8], ChorusErrorOwned> + Send + Sync + 'static,
    {
        let (role, target) = (self.scope.role, self.scope.target);
        let (path, resource) = (self.path.clone(), self.resource);
        let session: SessionCall<(), E> = Box::new(move |node, terms, data| {
            let value = pick(node.rank(target, role.gid), data)?;
            let path = resource_path(&path);
            let mut write = node
                .commander()
                .prepare_write::<E>(trait_item(role, &path), Ok(value.to_vec()), resource)
                .priority(terms.priority)
                .with_timeout(terms.timeout);
            if let Some(t) = terms.at {
                write = write.at(t);
            }
            Ok(Box::pin(write.write()))
        });
        How {
            decode: |_, _| Ok(()),
            session,
            resource,
            reply_len: ReplyLen::of(<() as DeserializeShrinkWrapOwned>::ELEMENT_SIZE),
        }
    }
}

/// The values one after another, and the bytes of each: a node finds its own at rank × size.
fn serialize_each<T: SerializeShrinkWrapOwned>(
    resource: &str,
    values: impl IntoIterator<Item = T>,
    members: Option<u8>,
) -> Result<(Vec<u8>, usize), Error> {
    let ElementSize::Sized { size_bits } = <T as SerializeShrinkWrapOwned>::ELEMENT_SIZE else {
        return Err(Error::Other(format!(
            "write_each of {resource}: its type has no fixed size on the wire"
        )));
    };
    let size = size_bits.div_ceil(8);
    let mut data = Vec::new();
    let mut count = 0;
    for value in values {
        let bytes = value.to_ww_bytes_owned()?;
        if bytes.len() != size {
            return Err(Error::Other(format!(
                "write_each of {resource}: a value takes {} bytes instead of {size}, its fields are padded",
                bytes.len()
            )));
        }
        data.extend(bytes);
        count += 1;
    }
    match members {
        Some(members) if count > usize::from(members) => Err(Error::Other(format!(
            "write_each of {resource}: {count} values for {members} members"
        ))),
        _ => Ok((data, size)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_of_one_size_follow_each_other() {
        let (data, size) = serialize_each("torque", [1i16, 2, 3], Some(3)).unwrap();
        assert_eq!((data, size), (vec![1, 0, 2, 0, 3, 0], 2));
    }

    #[test]
    fn too_many_values_and_values_without_a_size_are_refused() {
        let many = serialize_each("torque", [1i16, 2, 3], Some(2)).unwrap_err();
        assert!(
            many.to_string().contains("3 values for 2 members"),
            "{many}"
        );
        let text = serialize_each("name", ["knee".to_owned()], None).unwrap_err();
        assert!(text.to_string().contains("no fixed size"), "{text}");
    }
}
