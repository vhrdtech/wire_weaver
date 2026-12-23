//! The plant by path with bytes (CLT-90): `PlantByPath` of an `Authorized` [LocalPlant] answers every request with
//! the bytes a client gets by path from a served plant, and the values its typed calls give.

use crate::levels::{LIMIT_MAX, LocalPlant, channel_key, unit_tag};
use crate::levels_tests::{Recorder, api_model, served_plant};
use futures_lite::StreamExt;
use serve_trait_gauge_api::Reading;
use serve_trait_levels_api::{Desk, Level, Plant, PlantByPath, PlantError, Tag, Unit};
use std::sync::Arc;
use wire_weaver::authorize::{Access, Authorized, PayloadKind};
use wire_weaver::by_path::{ByPath, PathAnswer, PathOp, Written, write_error};
use wire_weaver::call::{ErrorKind, item_source};
use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
use wire_weaver::stream::Cursor;
use wire_weaver::{CallContext, ValidIndicesOwned};
use ww_self::{ApiBundleOwned, ApiItemKindOwned, ApiLevelOwned, ValueOwned};

/// The arguments of a function of one argument, as a caller builds them.
#[derive_shrink_wrap(owned)]
struct OneArgOwned<T> {
    arg: T,
}

#[track_caller]
fn args<T: SerializeShrinkWrapOwned>(arg: T) -> Vec<u8> {
    OneArgOwned { arg }.to_ww_bytes_owned().unwrap()
}

#[track_caller]
fn bytes<T: SerializeShrinkWrapOwned>(value: T) -> Vec<u8> {
    value.to_ww_bytes_owned().unwrap()
}

#[track_caller]
fn value<T: DeserializeShrinkWrapOwned>(bytes: &[u8]) -> T {
    T::from_ww_bytes_owned(bytes).unwrap()
}

/// The path of `at` in `api`: an item's name, `#n` the element `n` of the array before it, and the operations of a
/// `keyed!` companion by their names.
fn path(api: &ApiBundleOwned, at: &[&str]) -> Vec<u32> {
    let mut level: &ApiLevelOwned = &api.root;
    let mut out = vec![];
    for step in at {
        if let Some(index) = step.strip_prefix('#') {
            out.push(index.parse().unwrap());
            continue;
        }
        if let Some(id) = (0..3).find(|&id| ww_self::keys::item_name(id) == Some(*step))
            && level.items.iter().all(|item| item.ident != *step)
        {
            out.push(id);
            continue;
        }
        let item = level
            .items
            .iter()
            .find(|item| item.ident == *step)
            .unwrap_or_else(|| panic!("no item `{step}` in `{}`", level.trait_name));
        out.push(item.id.0);
        if let ApiItemKindOwned::Trait { .. } = item.kind {
            level = item.get_as_level(api).unwrap();
        }
    }
    out
}

/// A request by path, as the test describes it: [PathOp] with a sink's items as a list.
#[derive(Clone, Debug, PartialEq)]
enum Req {
    Call(Vec<u8>),
    Read,
    Write(Vec<u8>),
    Open(Vec<u8>),
    Sink(Vec<Vec<u8>>),
}

impl Req {
    fn op(&self) -> PathOp {
        match self.clone() {
            Req::Call(args) => PathOp::Call(args),
            Req::Read => PathOp::Read,
            Req::Write(value) => PathOp::Write(value),
            Req::Open(args) => PathOp::Open(args),
            Req::Sink(items) => PathOp::Sink(item_source(futures_lite::stream::iter(items))),
        }
    }
}

/// A plain answer of both, or the items of their streams.
#[derive(Debug, PartialEq)]
enum Got {
    Bytes(Vec<u8>),
    Stream(Vec<u8>, Vec<Vec<u8>>),
}

async fn got(answer: PathAnswer) -> Got {
    match answer {
        PathAnswer::Bytes(bytes) => Got::Bytes(bytes),
        PathAnswer::Stream { opened, items } => {
            Got::Stream(opened, items.map(Result::unwrap).collect().await)
        }
        // counted and reliable streams are in feed_tests
        answer => panic!("unexpected {answer:?}"),
    }
}

/// Every kind of item by path: the local plant and the served one answer the same bytes, and the values the typed
/// calls give; the hook is asked as for the typed calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn by_path_answers_what_the_wire_answers() {
    let recorder = Arc::new(Recorder::default());
    let local = PlantByPath::new(Authorized::new(LocalPlant::default(), recorder.clone()))
        .with_api(api_model());
    let (client, served, _stop) = served_plant("serve_trait/by_path", |server| server).await;
    let remote = &client.cmd;
    let api = api_model();
    let cx = &CallContext::local();

    // --8<-- [start:by_path]
    let ping = path(&api, &["desk", "ping"]);
    let answer = local.request(cx, &ping, PathOp::Call(args(Level(3)))).await;
    let four: Level = value(&answer.unwrap().into_bytes().unwrap());
    assert_eq!(four, Level(4));
    // --8<-- [end:by_path]

    let requests: Vec<(&[&str], Req)> = vec![
        (&["desk", "ping"], Req::Call(args(Level(3)))),
        (&["desk", "lamp"], Req::Write(bytes(Level(7)))),
        (&["desk", "lamp"], Req::Read),
        (&["unit"], Req::Read),
        (&["unit", "#1", "id"], Req::Call(vec![])),
        (&["unit", "#1", "level"], Req::Write(bytes(Level(5)))),
        (&["unit", "#1", "level"], Req::Read),
        (&["unit", "#1", "ticks"], Req::Open(args(Level(3)))),
        (&["unit", "#1", "ticks"], Req::Open(args(Level(0)))),
        (&["unit", "#1", "steps"], Req::Open(args(Level(2)))),
        (&["unit", "#1", "channel"], Req::Read),
        (
            &["unit", "#1", "channel", "#1", "gain"],
            Req::Call(args(Level(3))),
        ),
        (
            &["unit", "#0", "channel", "#0", "gain"],
            Req::Call(args(Level(0))),
        ),
        (&["unit_keys", "index_of"], Req::Call(args(unit_tag(1)))),
        (&["unit_keys", "index_of"], Req::Call(args(Tag(99)))),
        (&["unit_keys", "key", "#0"], Req::Read),
        (&["unit_keys", "keys"], Req::Open(vec![])),
        (
            &["unit", "#1", "channel_keys", "index_of"],
            Req::Call(args(channel_key(1))),
        ),
        (&["unit", "#1", "channel_keys", "key", "#0"], Req::Read),
        (&["unit", "#1", "channel_keys", "keys"], Req::Open(vec![])),
        (&["gauge", "zero"], Req::Write(bytes(Reading(40)))),
        (&["gauge", "zero"], Req::Read),
        (&["gauge", "reading"], Req::Call(vec![])),
        (&["gauge", "readings"], Req::Open(vec![])),
        (&["slot"], Req::Read),
        (&["slot", "#2"], Req::Write(bytes(Level(21)))),
        (&["slot", "#2"], Req::Read),
        (&["feed"], Req::Read),
        (&["feed", "#2"], Req::Open(vec![])),
        (
            &["intake", "#1"],
            Req::Sink(vec![bytes(Level(2)), bytes(Level(3))]),
        ),
        (
            &["unit", "#1", "log"],
            Req::Sink(vec![b"ab".to_vec(), b"c".to_vec()]),
        ),
    ];
    let mut answers = vec![];
    for (at, op) in requests {
        let at_path = path(&api, at);
        let mine = local.request(cx, &at_path, op.op()).await;
        let theirs = remote.request(cx, &at_path, op.op()).await;
        let (mine, theirs) = match (mine, theirs) {
            (Ok(mine), Ok(theirs)) => (got(mine).await, got(theirs).await),
            (mine, theirs) => panic!("{at:?}: {:?} and {:?}", mine.err(), theirs.err()),
        };
        assert_eq!(
            mine, theirs,
            "{at:?}: the local and the served plant differ"
        );
        answers.push((at, op, mine));
    }

    // the values the typed calls give
    let plant = local.inner().inner();
    let answer = |at: &[&str], op: Req| {
        let found = answers.iter().find(|(a, o, _)| *a == at && *o == op);
        found.map(|(_, _, got)| got).unwrap()
    };
    let Got::Bytes(id) = answer(&["unit", "#1", "id"], Req::Call(vec![])) else {
        panic!("a value")
    };
    assert_eq!(
        value::<Level>(id),
        plant.unit(1).unwrap().id(cx).await.unwrap()
    );
    let Got::Bytes(lamp) = answer(&["desk", "lamp"], Req::Read) else {
        panic!("a value")
    };
    assert_eq!(
        value::<Level>(lamp),
        plant.desk().read_lamp(cx).await.unwrap()
    );
    let Got::Bytes(gain) = answer(
        &["unit", "#0", "channel", "#0", "gain"],
        Req::Call(args(Level(0))),
    ) else {
        panic!("a value")
    };
    assert_eq!(
        value::<Result<Level, PlantError>>(gain),
        Err(PlantError::Refused)
    );
    let Got::Stream(opened, ticks) = answer(&["unit", "#1", "ticks"], Req::Open(args(Level(3))))
    else {
        panic!("a stream")
    };
    assert_eq!(value::<Result<Level, PlantError>>(opened), Ok(Level(3)));
    let ticks: Vec<Level> = ticks.iter().map(|t| value(t)).collect();
    assert_eq!(ticks, [Level(1), Level(2), Level(3)]);
    let Got::Bytes(units) = answer(&["unit"], Req::Read) else {
        panic!("a value")
    };
    assert_eq!(
        value::<ValidIndicesOwned>(units),
        plant.unit_valid_indices(cx).await.unwrap()
    );
    // the sinks' items reached both plants: a plain sink's call returns once its items are sent
    assert_eq!(plant.read_slot(cx, 1).await.unwrap(), Level(5));
    assert_eq!(plant.logged(1), b"abc|");
    while served.logged(1) != b"abc|" || served.read_slot(cx, 1).await.unwrap() != Level(5) {
        tokio::task::yield_now().await;
    }

    // the hook was asked for each call, with its path and the arguments' bytes
    let asked = recorder.0.lock().unwrap().clone();
    let gain = path(&api, &["unit", "#1", "channel", "#1", "gain"]);
    let gain_args = Some((PayloadKind::Args, args(Level(3))));
    assert!(
        asked.iter().any(|(access, at, _, payload)| {
            *access == Access::Call && *at == gain && *payload == gain_args
        }),
        "the gain call was asked: {asked:#?}"
    );
    // a sink's open as a stream's, then each item as a write carrying it: a credit sink's as an item, a plain
    // sink's as a value
    let intake = path(&api, &["intake", "#1"]);
    let log = path(&api, &["unit", "#1", "log"]);
    let asked_at = |access: Access, sink: &[u32]| {
        let at = asked
            .iter()
            .filter(|(a, at, ..)| *a == access && *at == sink);
        at.map(|(.., payload)| payload.clone()).collect::<Vec<_>>()
    };
    assert_eq!(asked_at(Access::Stream, &intake), [None]);
    let items = [Level(2), Level(3)].map(|l| Some((PayloadKind::Item, bytes(l))));
    assert_eq!(asked_at(Access::Write, &intake), items);
    let items = [&b"ab"[..], b"c"].map(|b| Some((PayloadKind::Value, b.to_vec())));
    assert_eq!(asked_at(Access::Write, &log), items);

    // what no item takes
    let refused = local.request(cx, &ping, PathOp::Read).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Unimplemented);
    // a plain stream has no positions to resume from
    let ticks = path(&api, &["unit", "#1", "ticks"]);
    let cursor = Cursor { session: 1, pos: 0 };
    let backends: [&dyn ByPath; 2] = [&local, remote];
    for backend in backends {
        let resumed = backend.request(cx, &ticks, PathOp::Resume(cursor)).await;
        assert_eq!(resumed.unwrap_err().kind(), ErrorKind::Unimplemented);
    }
    let beyond = local
        .request(cx, &path(&api, &["unit", "#9", "id"]), PathOp::Call(vec![]))
        .await;
    assert_eq!(beyond.unwrap_err().kind(), ErrorKind::BadIndex);
    // an item that doesn't decode ends the sink with the error, after the items before it
    let bad = Req::Sink(vec![bytes(Level(1)), vec![]]);
    let failed = local.request(cx, &intake, bad.op()).await.unwrap_err();
    assert_eq!(failed.kind(), ErrorKind::Internal);
    assert_eq!(plant.read_slot(cx, 1).await.unwrap(), Level(6));
}

/// The limits written: one a unit takes, and one above what it stands.
const TAKEN: Level = Level(30);
const TOO_HIGH: Level = Level(51);

/// A write of a unit's limit through `plant` is done, refused with the bytes of the typed error, or an `Err` for
/// everything else (CLT-114).
async fn writes_a_limit(plant: &dyn ByPath) {
    let api = &api_model();
    let cx = &CallContext::local();
    let limit = &path(api, &["unit", "#1", "limit"]);
    let write = |level| PathOp::Write(bytes(level));

    let done = plant.request(cx, limit, write(TAKEN)).await.unwrap();
    let done = done.into_bytes().unwrap();
    assert_eq!(value::<Result<(), PlantError>>(&done), Ok(()));
    // --8<-- [start:refused_write]
    let answer = plant.request(cx, limit, write(TOO_HIGH)).await.unwrap();
    let written = answer.into_written().unwrap();
    let error = written.error(api, limit).unwrap().expect("refused");
    // --8<-- [end:refused_write]
    let Written::Refused(refused) = &written else {
        panic!("{written:?}")
    };
    let over = PlantError::OverLimit { max: LIMIT_MAX };
    assert_eq!(value::<Result<(), PlantError>>(refused), Err(over));
    let ty = write_error(api, limit).expect("the limit has an error type");
    let known =
        ValueOwned::des_shrink_wrap_dyn(&bytes(PlantError::OverLimit { max: LIMIT_MAX }), ty, api);
    assert_eq!(error, known.unwrap());
    let kept = plant.request(cx, limit, PathOp::Read).await.unwrap();
    assert_eq!(value::<Level>(&kept.into_bytes().unwrap()), TAKEN);

    // no unit 7: a common error is an `Err`
    let nowhere = &path(api, &["unit", "#7", "limit"]);
    let failed = plant.request(cx, nowhere, write(TAKEN)).await;
    assert!(failed.is_err(), "{failed:?}");

    // a property without an error type answers nothing
    let level = &path(api, &["unit", "#1", "level"]);
    assert!(write_error(api, level).is_none());
    let done = plant.request(cx, level, write(TAKEN)).await.unwrap();
    assert_eq!(done.into_bytes().unwrap(), Vec::<u8>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_plant_answers_a_refused_write() {
    let hook = Arc::new(Recorder::default());
    writes_a_limit(&PlantByPath::new(Authorized::new(
        LocalPlant::default(),
        hook,
    )))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_answers_a_refused_write() {
    let (client, _plant, stop) = served_plant("serve_trait/refused", |server| server).await;
    writes_a_limit(&client.cmd).await;

    // the device is gone: a transport error, never done or refused
    let limit = path(&api_model(), &["unit", "#1", "limit"]);
    client.cmd.disconnect().asynch().await.unwrap();
    drop(stop);
    let op = PathOp::Write(bytes(TOO_HIGH));
    let gone = client.cmd.request(&CallContext::local(), &limit, op).await;
    assert!(gone.is_err(), "{gone:?}");
}
