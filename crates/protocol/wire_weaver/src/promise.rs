//! Calls of an API's local trait as [im_promise] promises, for immediate mode UIs: what the promise client that
//! `ww_codegen!(.., promise_client = "Name")` generates is built on (CLT-102).

pub use im_promise;

use crate::call::{CallError, Error, ItemStream};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use futures_core::Stream;

impl im_promise::Transient for Error {
    /// [ErrorKind::is_transient](crate::call::ErrorKind::is_transient) of its kind.
    fn is_transient(&self) -> bool {
        self.kind().is_transient()
    }
}

impl<E> im_promise::Transient for CallError<E> {
    /// The kind's, never the API's own error.
    fn is_transient(&self) -> bool {
        self.kind()
            .is_some_and(crate::call::ErrorKind::is_transient)
    }
}

/// The two sides of a local trait function's `Result`, so generated code names a promise's types from the output.
pub trait Answer {
    /// What the call gives.
    type Ok;
    /// How the call fails.
    type Err;
}

impl<T, E> Answer for Result<T, E> {
    type Ok = T;
    type Err = E;
}

/// What a stream-opening local trait function answers: how a `Follow` makes one stream of the open and the items.
pub trait Opens: Sized {
    /// One item, or the error that ends the stream.
    type Item;
    /// The open, then the opened stream's items.
    type Stream<F: Future<Output = Self>>: Stream<Item = Self::Item>;

    /// The stream `open` answers, as one stream: a failed open is its one item.
    fn opened<F: Future<Output = Self>>(open: F) -> Self::Stream<F>;
}

impl<T> Opens for Result<ItemStream<T>, Error> {
    type Item = Result<T, Error>;
    type Stream<F: Future<Output = Self>> = Opened<T, F>;

    fn opened<F: Future<Output = Self>>(open: F) -> Opened<T, F> {
        Opened::Opening(Box::pin(open))
    }
}

/// A stream whose open answers a value beside it, or the API's error: the value comes first, then the items.
impl<A, T, E> Opens for Result<Result<(A, ItemStream<T>), E>, Error> {
    type Item = Result<Streamed<A, T>, CallError<E>>;
    type Stream<F: Future<Output = Self>> = Answered<A, T, E, F>;

    fn opened<F: Future<Output = Self>>(open: F) -> Answered<A, T, E, F> {
        Answered::Opening(Box::pin(open))
    }
}

/// A stream whose open always answers a value beside it: the value comes first, then the items.
impl<A, T> Opens for Result<(A, ItemStream<T>), Error> {
    type Item = Result<Streamed<A, T>, Error>;
    type Stream<F: Future<Output = Self>> = Valued<A, T, F>;

    fn opened<F: Future<Output = Self>>(open: F) -> Valued<A, T, F> {
        Valued::Opening(Box::pin(open))
    }
}

/// An item of a stream whose open answers a value beside the stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Streamed<A, T> {
    /// What the open answered: the first item.
    Opened(A),
    /// An item of the stream.
    Item(T),
}

/// The stream of a plain stream's open: [Opens::opened] of `Result<ItemStream<T>, Error>`.
pub enum Opened<T, F> {
    /// Waiting for the open's answer.
    Opening(Pin<Box<F>>),
    /// Giving the opened stream's items.
    Open(ItemStream<T>),
    /// The open failed and said so, or the stream ended.
    Ended,
}

impl<T, F> Stream for Opened<T, F>
where
    F: Future<Output = Result<ItemStream<T>, Error>>,
{
    type Item = Result<T, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            match this {
                Opened::Opening(open) => match open.as_mut().poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Ok(stream)) => *this = Opened::Open(stream),
                    Poll::Ready(Err(e)) => {
                        *this = Opened::Ended;
                        return Poll::Ready(Some(Err(e)));
                    }
                },
                Opened::Open(stream) => {
                    let next = stream.as_mut().poll_next(cx);
                    if let Poll::Ready(None) = next {
                        *this = Opened::Ended;
                    }
                    return next;
                }
                Opened::Ended => return Poll::Ready(None),
            }
        }
    }
}

/// The stream of an open that answers a value: [Opens::opened] of `Result<Result<(A, ItemStream<T>), E>, Error>`.
pub enum Answered<A, T, E, F> {
    /// Waiting for the open's answer.
    Opening(Pin<Box<F>>),
    /// Giving the opened stream's items.
    Open(ItemStream<T>),
    /// The open failed and said so, or the stream ended.
    Ended(core::marker::PhantomData<fn() -> (A, E)>),
}

impl<A, T, E, F> Stream for Answered<A, T, E, F>
where
    F: Future<Output = Result<Result<(A, ItemStream<T>), E>, Error>>,
{
    type Item = Result<Streamed<A, T>, CallError<E>>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this {
            Answered::Opening(open) => {
                let Poll::Ready(answer) = open.as_mut().poll(cx) else {
                    return Poll::Pending;
                };
                let item = match answer {
                    Ok(Ok((value, stream))) => {
                        *this = Answered::Open(stream);
                        return Poll::Ready(Some(Ok(Streamed::Opened(value))));
                    }
                    Ok(Err(e)) => CallError::Api(e),
                    Err(e) => CallError::from(e),
                };
                *this = Answered::Ended(core::marker::PhantomData);
                Poll::Ready(Some(Err(item)))
            }
            Answered::Open(stream) => {
                let next = stream.as_mut().poll_next(cx);
                if let Poll::Ready(None) = next {
                    *this = Answered::Ended(core::marker::PhantomData);
                }
                next.map(|item| item.map(|item| item.map(Streamed::Item).map_err(CallError::from)))
            }
            Answered::Ended(_) => Poll::Ready(None),
        }
    }
}

/// The stream of an open that always answers a value: [Opens::opened] of `Result<(A, ItemStream<T>), Error>`.
pub enum Valued<A, T, F> {
    /// Waiting for the open's answer.
    Opening(Pin<Box<F>>),
    /// Giving the opened stream's items.
    Open(ItemStream<T>),
    /// The open failed and said so, or the stream ended.
    Ended(core::marker::PhantomData<fn() -> A>),
}

impl<A, T, F> Stream for Valued<A, T, F>
where
    F: Future<Output = Result<(A, ItemStream<T>), Error>>,
{
    type Item = Result<Streamed<A, T>, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this {
            Valued::Opening(open) => {
                let Poll::Ready(answer) = open.as_mut().poll(cx) else {
                    return Poll::Pending;
                };
                Poll::Ready(Some(match answer {
                    Ok((value, stream)) => {
                        *this = Valued::Open(stream);
                        Ok(Streamed::Opened(value))
                    }
                    Err(e) => {
                        *this = Valued::Ended(core::marker::PhantomData);
                        Err(e)
                    }
                }))
            }
            Valued::Open(stream) => {
                let next = stream.as_mut().poll_next(cx);
                if let Poll::Ready(None) = next {
                    *this = Valued::Ended(core::marker::PhantomData);
                }
                next.map(|item| item.map(|item| item.map(Streamed::Item)))
            }
            Valued::Ended(_) => Poll::Ready(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::ErrorKind;
    use im_promise::Transient;

    #[test]
    fn what_another_try_can_get_past_is_transient() {
        assert!(Error::new(ErrorKind::Unavailable, "gone").is_transient());
        assert!(Error::new(ErrorKind::DeadlineExceeded, "late").is_transient());
        assert!(!Error::new(ErrorKind::Denied, "no").is_transient());
        assert!(!CallError::Api(3_u8).is_transient());
        assert!(CallError::<u8>::Unavailable(None).is_transient());
    }
}
