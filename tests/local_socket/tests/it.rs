//! The scope's local trait [Scope] through the generated client, the scope in another process (CLT-57): the same
//! function runs against [Bench] in this process too.

use futures_lite::{StreamExt, stream};
use local_socket::client::Client;
use local_socket::{Ambient, Bench, LEVEL_MAX, SHOTS};
use local_socket_api::{Channel, Edge, NoteOwned, Sample, Scope, ScopeError, Shot, Trigger};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use wire_weaver::CallContext;
use wire_weaver::call::{CallError, ErrorKind, ItemStream, item_source};
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
use wire_weaver::stream::{Cursor, Positioned};
use ww_si::Fixed;

/// The server process, killed when dropped, its socket in a folder of its own.
struct Process {
    child: Child,
    socket: PathBuf,
    dir: PathBuf,
}

impl Process {
    /// A server for the test `name`.
    fn start(name: &str) -> Self {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("ww-local-socket-{id}-{name}"));
        std::fs::create_dir_all(&dir).expect("a folder");
        let socket = dir.join("scope.sock");
        let mut child = Command::new(env!("CARGO_BIN_EXE_local_socket_server"))
            .arg(&socket)
            .stdout(Stdio::piped())
            .spawn()
            .expect("the server starts");
        let mut line = String::new();
        BufReader::new(child.stdout.take().expect("piped"))
            .read_line(&mut line)
            .expect("the server writes");
        assert_eq!(line, "listening\n");
        Process { child, socket, dir }
    }

    fn kill(&mut self) {
        self.child.kill().expect("the server runs");
        self.child.wait().expect("the server ends");
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // it may be dead already
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn connect(socket: &Path) -> Client {
    let path = socket.to_str().expect("UTF-8").to_owned();
    Client::config(|c| c.ipc_path(path.clone()))
        .connect()
        .await
        .expect("connects")
}

/// The next item, which must come.
async fn next<T>(items: &mut ItemStream<T>) -> T {
    items
        .next()
        .await
        .expect("the stream goes on")
        .expect("an item")
}

/// The values of `items`, which must be `count` items from position `from` on after a session.
async fn values<T, Tf>(
    items: &mut ItemStream<Positioned<T, Tf>>,
    from: u64,
    count: usize,
) -> (Cursor, Vec<T>) {
    let Positioned::Session(session) = next(items).await else {
        panic!("a session comes first");
    };
    let mut values = Vec::new();
    while values.len() < count {
        if let Positioned::Item { pos, value, .. } = next(items).await {
            assert_eq!(pos, from + values.len() as u64);
            values.push(value);
        }
    }
    let cursor = Cursor {
        session: session.session,
        pos: from + 1,
    };
    (cursor, values)
}

/// Every kind of item of `scope`.
async fn exercise(scope: &impl Scope) {
    let cx = &CallContext::local();
    let shots = |n: std::ops::Range<u32>| n.map(Shot).collect::<Vec<_>>();
    // methods
    let three = scope.amplify(cx, Fixed::new(1500), 2).await;
    assert_eq!(three.expect("amplifies"), Fixed::new(3000));
    assert_eq!(scope.arm(cx, LEVEL_MAX).await.expect("arms"), Shot(1));
    match scope.arm(cx, Fixed::new(5001)).await {
        Err(CallError::Api(e)) => assert_eq!(e, ScopeError::OverRange { max: LEVEL_MAX }),
        other => panic!("above the range: {other:?}"),
    }
    // properties, one per input and in levels
    let timebase = ww_si::Fixed::try_new(20).expect("in range");
    scope.write_timebase(cx, timebase).await.expect("writes");
    assert_eq!(scope.read_timebase(cx).await.expect("reads"), timebase);
    let frost = Ambient::from_raw(-5);
    scope.write_ambient(cx, frost).await.expect("writes");
    assert_eq!(scope.read_ambient(cx).await.expect("reads"), frost);
    let input = Fixed::new(7);
    scope.write_input(cx, 1, input).await.expect("writes");
    assert_eq!(scope.read_input(cx, 1).await.expect("reads"), input);
    let channel = scope.channel(1).expect("channel 1");
    assert_eq!(channel.number(cx).await.expect("answers"), Shot(1));
    let refused = channel.write_scale(cx, Fixed::new(6000)).await;
    assert!(matches!(
        refused,
        Err(CallError::Api(ScopeError::OverRange { .. }))
    ));
    // observing, of the root and of a level
    let mut levels = scope.observe_level(cx).await.expect("observes");
    assert_eq!(next(&mut levels).await, Fixed::new(0));
    let level = Fixed::new(250);
    scope.write_level(cx, level).await.expect("writes");
    assert_eq!(next(&mut levels).await, level);
    let trigger = scope.trigger();
    let mut edges = trigger.observe_edge(cx).await.expect("observes");
    assert_eq!(next(&mut edges).await, Edge::Rising);
    trigger.write_edge(cx, Edge::Falling).await.expect("writes");
    assert_eq!(next(&mut edges).await, Edge::Falling);
    // plain streams: open for good, with a result, refused
    let mut plain = scope.shots(cx).await.expect("opens");
    for n in 0..SHOTS {
        assert_eq!(next(&mut plain).await, Shot(n));
    }
    let burst = scope.burst(cx, Fixed::new(4)).await.expect("opens");
    let (count, items) = burst.expect("not refused");
    assert_eq!(count, Shot(4));
    let items: Vec<_> = items.map(|i| i.expect("an item")).collect().await;
    assert_eq!(items, shots(0..4));
    let refused = scope.burst(cx, Fixed::new(0)).await.expect("answers");
    assert_eq!(refused.err(), Some(ScopeError::Nothing));
    // opens that answer a plain value
    let (first, items) = scope.sweep(cx, Fixed::new(2)).await.expect("opens");
    assert_eq!(first, Shot(0));
    let items: Vec<_> = items.map(|i| i.expect("an item")).collect().await;
    assert_eq!(items, shots(0..2));
    let (first, mut replay) = scope.replay(cx, Fixed::new(3)).await.expect("opens");
    assert_eq!(first, Shot(0));
    let (cursor, items) = values(&mut replay, 0, 3).await;
    assert_eq!(items, shots(0..3));
    let mut replay = scope.replay_resume(cx, cursor).await.expect("resumes");
    assert_eq!(values(&mut replay, 1, 2).await.1, shots(1..3));
    // counted, reliable and batched streams
    let mut history = scope.history(cx).await.expect("opens");
    let (cursor, items) = values(&mut history, 0, 3).await;
    assert_eq!(items, shots(0..3));
    drop(history);
    let mut history = scope.history_resume(cx, cursor).await.expect("resumes");
    assert_eq!(values(&mut history, 1, 2).await.1, shots(1..3));
    let record = scope.record(cx, Fixed::new(3)).await.expect("opens");
    let ((), mut record) = record.expect("not refused");
    assert_eq!(values(&mut record, 0, 3).await.1, shots(0..3));
    let mut samples = scope.samples(cx).await.expect("opens");
    let levels = [0, 1, 2].map(|raw| Sample {
        level: Fixed::new(raw),
    });
    assert_eq!(values(&mut samples, 0, 3).await.1, levels);
    // sinks
    let note = NoteOwned {
        text: "hello".into(),
        shot: Some(Shot(3)),
    };
    let bytes = TailBytesOwned(vec![0; 100]);
    scope
        .waveform(cx, item_source(stream::iter([bytes])))
        .await
        .expect("sends");
    scope
        .notes(cx, item_source(stream::iter([note.clone()])))
        .await
        .expect("sends");
    // a plain sink's items are on their way when the call returns
    let mut log = Vec::new();
    while log.len() < 2 {
        log = scope.read_log(cx).await.expect("reads");
    }
    let waveform = NoteOwned {
        text: "100 bytes".into(),
        shot: None,
    };
    assert!(log.contains(&note) && log.contains(&waveform), "{log:?}");
}

#[tokio::test]
async fn in_this_process() {
    exercise(&Bench::default()).await;
}

#[tokio::test]
async fn over_a_local_socket() {
    let server = Process::start("exercise");
    exercise(&connect(&server.socket).await).await;
}

/// A server that dies ends the call that waits, the streams and every later call.
#[tokio::test]
async fn the_server_dies() {
    let mut server = Process::start("dies");
    let client = connect(&server.socket).await;
    let cx = &CallContext::local();
    let mut shots = Scope::shots(&client, cx).await.expect("opens");
    for n in 0..SHOTS {
        assert_eq!(next(&mut shots).await, Shot(n));
    }
    let hang = Scope::hang(&client, cx);
    let kill = async {
        while Scope::read_hanging(&client, cx)
            .await
            .expect("answers")
            .get()
            == 0
        {}
        server.kill();
    };
    let (hung, ()) = tokio::join!(hang, kill);
    assert_eq!(hung.expect_err("dead").kind(), ErrorKind::Unavailable);
    let ended = shots.next().await;
    assert!(!matches!(ended, Some(Ok(_))), "{ended:?}");
    let later = Scope::read_log(&client, cx).await.expect_err("dead");
    assert_eq!(later.kind(), ErrorKind::Unavailable);
}
