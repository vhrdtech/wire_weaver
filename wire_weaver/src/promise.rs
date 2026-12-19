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

/// The items of a stream a local trait function opens: what a `Follow` of it holds.
pub trait Opens {
    /// One item, or the error that ends the stream.
    type Item;
}

impl<T> Opens for Result<ItemStream<T>, Error> {
    type Item = Result<T, Error>;
}

/// The stream `open` answers, as one stream: a failed open is its one item.
pub fn opened<T, F>(open: F) -> Opened<T, F>
where
    F: Future<Output = Result<ItemStream<T>, Error>>,
{
    Opened::Opening(Box::pin(open))
}

/// The stream of [opened].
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
