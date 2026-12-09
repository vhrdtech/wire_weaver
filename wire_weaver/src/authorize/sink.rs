//! The items of a sink called through [Authorized] (CLT-76): each asked of the hook with its payload before the
//! implementation reads it, as a server asks for every write.

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use futures_core::Stream;
use shrink_wrap::SerializeShrinkWrapOwned;

use super::{Access, Authorize, Authorized, Denied, Payload, PayloadKind, Step};
use crate::CallContext;
use crate::call::{Error, next_item};

/// The one item on its way from the checks to the implementation.
struct Handoff<I> {
    item: Option<I>,
    /// No more items: the caller's ended.
    ended: bool,
    reader: Option<Waker>,
    writer: Option<Waker>,
    /// The first item the hook denied.
    denied: Option<Denied>,
}

fn locked<I>(handoff: &Mutex<Handoff<I>>) -> MutexGuard<'_, Handoff<I>> {
    handoff
        .lock()
        .expect("no code panics while holding the handoff")
}

/// The items the hook allowed, as the implementation reads them: an [ItemSource](crate::call::ItemSource) once
/// boxed. Generated code wraps it.
#[doc(hidden)]
pub struct Checked<I>(Arc<Mutex<Handoff<I>>>);

impl<I> Stream for Checked<I> {
    type Item = I;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<I>> {
        let mut handoff = locked(&self.0);
        if let Some(item) = handoff.item.take() {
            if let Some(writer) = handoff.writer.take() {
                writer.wake();
            }
            return Poll::Ready(Some(item));
        }
        if handoff.ended {
            return Poll::Ready(None);
        }
        handoff.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl<T, A: Authorize> Authorized<T, A> {
    /// Run `call` on the items of `items` the hook allows, each asked as a [Write](Access::Write) to `steps`
    /// carrying the item as a payload of `kind`. A denied item is dropped, as a server drops a denied write; the
    /// first denial is the result once `call` returned `Ok`. Generated code calls it.
    #[doc(hidden)]
    pub async fn __check_items<I, S, F>(
        &self,
        cx: &CallContext,
        steps: &[Step<'static>],
        kind: PayloadKind,
        items: S,
        call: impl FnOnce(Checked<I>) -> F,
    ) -> Result<(), Error>
    where
        I: SerializeShrinkWrapOwned + Sync,
        S: Stream<Item = I> + Unpin,
        F: Future<Output = Result<(), Error>>,
    {
        let ask = |item: I| async move {
            let verdict = self.__check(cx, Access::Write, steps, Some(Payload::local(kind, &item)));
            let allowed = verdict.resolve().await.map(drop);
            (item, allowed)
        };
        check_items(ask, items, call).await
    }
}

/// Run `call` on the items of `items` that `ask` allows: `ask` takes each item and gives it back with its answer. A
/// denied item is dropped; the first denial is the result once `call` returned `Ok`. The call ending ends the
/// checks: an item still on its way then reaches nobody.
pub(crate) async fn check_items<I, S, R, F, Q, QF>(
    ask: Q,
    items: S,
    call: impl FnOnce(Checked<I>) -> F,
) -> Result<R, Error>
where
    S: Stream<Item = I> + Unpin,
    F: Future<Output = Result<R, Error>>,
    Q: Fn(I) -> QF,
    QF: Future<Output = (I, Result<(), Denied>)>,
{
    let handoff = Arc::new(Mutex::new(Handoff {
        item: None,
        ended: false,
        reader: None,
        writer: None,
        denied: None,
    }));
    let checks = {
        let handoff = handoff.clone();
        async move {
            let mut items = items;
            while let Some(item) = next_item(&mut items).await {
                match ask(item).await {
                    (item, Ok(())) => hand_over(&handoff, item).await,
                    (_, Err(refused)) => _ = locked(&handoff).denied.get_or_insert(refused),
                }
            }
            let mut handoff = locked(&handoff);
            handoff.ended = true;
            if let Some(reader) = handoff.reader.take() {
                reader.wake();
            }
        }
    };
    let call = call(Checked(handoff.clone()));
    let (mut checks, mut call) = (pin!(checks), pin!(call));
    let mut checked = false;
    let result = std::future::poll_fn(|task| {
        if let Poll::Ready(result) = call.as_mut().poll(task) {
            return Poll::Ready(result);
        }
        if !checked {
            checked = checks.as_mut().poll(task).is_ready();
        }
        Poll::Pending
    })
    .await;
    let denied = locked(&handoff).denied.take();
    match (result, denied) {
        (Ok(_), Some(refused)) => Err(Error::from(refused)),
        (result, _) => result,
    }
}

/// Wait until the implementation took the item before, then hand `item` over.
async fn hand_over<I>(handoff: &Mutex<Handoff<I>>, item: I) {
    let mut item = Some(item);
    std::future::poll_fn(|task| {
        let mut handoff = locked(handoff);
        if handoff.item.is_some() {
            handoff.writer = Some(task.waker().clone());
            return Poll::Pending;
        }
        handoff.item = item.take();
        if let Some(reader) = handoff.reader.take() {
            reader.wake();
        }
        Poll::Ready(())
    })
    .await;
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::authorize::{Resource, from_fn};
    use crate::call::ErrorKind;

    /// `items` one by one, as a stream.
    struct Items<I>(I);

    impl<I: Iterator<Item = u8> + Unpin> Stream for Items<I> {
        type Item = u8;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<u8>> {
            Poll::Ready(self.0.next())
        }
    }

    /// `future`'s output: nothing here waits on anything outside it, so polling it again and again finishes it.
    fn run<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..1000 {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
        }
        panic!("the call never finished");
    }

    /// A sink at `items` of a hook that denies the item 2, the items the implementation read, and the result.
    fn sink(items: &[u8], read_at_most: usize) -> (Vec<u8>, Result<(), Error>) {
        let hook = from_fn(|_: &CallContext, resource: &Resource<'_>| {
            let item = resource.payload.and_then(|p| p.bytes().ok());
            if item.as_deref() == Some(&[2][..]) {
                Err(Denied::because("not 2"))
            } else {
                Ok(())
            }
        });
        let root = Authorized::new((), hook);
        let cx = CallContext::local();
        let read = Mutex::new(Vec::new());
        let read_to = &read;
        let result = run(root.__check_items(
            &cx,
            &[],
            PayloadKind::Item,
            Items(items.iter().copied()),
            |mut items| async move {
                while read_to.lock().expect("not poisoned").len() < read_at_most {
                    let Some(item) = next_item(&mut items).await else {
                        break;
                    };
                    read_to.lock().expect("not poisoned").push(item);
                }
                Ok(())
            },
        ));
        (read.into_inner().expect("not poisoned"), result)
    }

    #[test]
    fn a_denied_item_is_dropped_and_ends_the_call_denied() {
        let (read, result) = sink(&[1, 2, 3], usize::MAX);
        assert_eq!(read, [1, 3]);
        let denied = result.expect_err("an item was denied");
        assert_eq!(denied.kind(), ErrorKind::Denied);
        assert_eq!(denied.deny_reason(), Some("not 2"));
        let (read, result) = sink(&[1, 3], usize::MAX);
        assert_eq!(read, [1, 3]);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn a_call_that_returns_early_ends_the_sink() {
        let (read, result) = sink(&[1, 3, 4], 1);
        assert_eq!(read, [1]);
        assert!(result.is_ok(), "{result:?}");
    }
}
