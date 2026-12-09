//! An API whose types are all aliases of another crate (`alias_paths_api`), by path with bytes: its generated code
//! names the types by the aliases, so the API crate needs no dependency on `exact_units` or `standalone_units`, and
//! `SessionsByPath` answers with the bytes of the values the trait gives.

use alias_paths_api::{Sessions, SessionsByPath};
use alias_paths_types::limits::Timeout;
use alias_paths_types::{SessionTime, Stamp, Supply};
use futures_lite::{StreamExt, stream};
use std::sync::Mutex;
use wire_weaver::CallContext;
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp};
use wire_weaver::call::{Error, ItemStream, item_stream};
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};

/// A session ends `timeout` after it starts.
#[derive(Default)]
struct LocalSessions {
    last: Mutex<Option<Stamp<u32>>>,
}

impl Sessions for LocalSessions {
    async fn start(
        &self,
        _cx: &CallContext,
        at: SessionTime,
        timeout: Timeout,
    ) -> Result<SessionTime, Error> {
        Ok(SessionTime::from_raw(
            at.raw() + u64::from(timeout.get()) * 1000,
        ))
    }

    async fn read_supply(&self, _cx: &CallContext) -> Result<Supply, Error> {
        Ok(Supply::new(3300))
    }

    async fn read_last(&self, _cx: &CallContext) -> Result<Stamp<u32>, Error> {
        Ok(crate::locked(&self.last).unwrap_or(Stamp::from_raw(0)))
    }

    async fn write_last(&self, _cx: &CallContext, last: Stamp<u32>) -> Result<(), Error> {
        *crate::locked(&self.last) = Some(last);
        Ok(())
    }

    async fn ticks(
        &self,
        _cx: &CallContext,
        from: SessionTime,
        count: u8,
    ) -> Result<ItemStream<SessionTime>, Error> {
        let items =
            (0..u64::from(count)).map(move |n| Ok(SessionTime::from_raw(from.raw() + n * 1000)));
        Ok(item_stream(stream::iter(items)))
    }
}

/// The arguments of a function, as a caller builds them.
#[derive_shrink_wrap(owned)]
struct TwoArgsOwned<A, B> {
    a: A,
    b: B,
}

#[track_caller]
fn bytes<T: SerializeShrinkWrapOwned>(value: T) -> Vec<u8> {
    value.to_ww_bytes_owned().unwrap()
}

#[track_caller]
fn value<T: DeserializeShrinkWrapOwned>(bytes: &[u8]) -> T {
    T::from_ww_bytes_owned(bytes).unwrap()
}

#[track_caller]
fn answer_bytes(answer: PathAnswer) -> Vec<u8> {
    let PathAnswer::Bytes(bytes) = answer else {
        panic!("expected bytes, got {answer:?}");
    };
    bytes
}

/// Methods, property reads and writes and a stream by path, every type an alias whose crate the API crate doesn't
/// depend on.
#[tokio::test]
async fn aliased_types_by_path() {
    let sessions = SessionsByPath::new(LocalSessions::default());
    let cx = &CallContext::local();
    // the items in the order the trait declares them
    let (start, supply, last, ticks) = (0, 1, 2, 3);

    let at = SessionTime::from_raw(1_000_000);
    let args = bytes(TwoArgsOwned {
        a: at,
        b: Timeout::new(250),
    });
    let answer = sessions
        .request(cx, &[start], PathOp::Call(args))
        .await
        .unwrap();
    let ended: SessionTime = value(&answer_bytes(answer));
    assert_eq!(ended.raw(), 1_250_000);

    let answer = sessions.request(cx, &[supply], PathOp::Read).await.unwrap();
    let supply: Supply = value(&answer_bytes(answer));
    assert_eq!(supply.raw, 3300);

    let written = Stamp::<u32>::from_raw(42);
    let answer = sessions
        .request(cx, &[last], PathOp::Write(bytes(written)))
        .await
        .unwrap();
    assert!(answer_bytes(answer).is_empty(), "a write answers no bytes");
    let answer = sessions.request(cx, &[last], PathOp::Read).await.unwrap();
    assert_eq!(value::<Stamp<u32>>(&answer_bytes(answer)), written);

    let args = bytes(TwoArgsOwned { a: at, b: 3u8 });
    let answer = sessions
        .request(cx, &[ticks], PathOp::Open(args))
        .await
        .unwrap();
    let PathAnswer::Stream { items, .. } = answer else {
        panic!("expected a stream, got {answer:?}");
    };
    let items: Vec<u64> = items
        .map(|item| value::<SessionTime>(&item.unwrap()).raw())
        .collect()
        .await;
    assert_eq!(items, [1_000_000, 1_001_000, 1_002_000]);
}
