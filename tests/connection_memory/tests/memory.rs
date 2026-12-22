//! What connections hold in memory at a 16 MiB message limit (SRV-107): the server's side is one thread, the clients'
//! another, and the allocator below counts what each of them holds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::time::Duration;

use connection_memory_api::{STORE_FULL_GID, STORE_WIRE_VERSION, StoreErrorOwned};
use tokio::sync::oneshot;
use wire_weaver::DisconnectReason;
use wire_weaver::prelude::*;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_client::{CallError, Commander, Error, WwClient};
use wire_weaver_server::byte_stream::{PreambleFraming, TcpIncoming, listen};
use wire_weaver_server::{Connection, Limits, PumpId, Pumps, Server};
use ww_client_server::ErrorKindOwned;
use ww_device::Instant;
use ww_si::Bytes;

/// The message limit of both sides, as services with long documents set it.
const MESSAGE_LEN_MAX: usize = 16 * 1024 * 1024;
/// The limit of the tests that go over it.
const SHORT_MESSAGE_LEN_MAX: usize = 1024 * 1024;
/// The limit of the test of errors and stream openings: a stream's opening is an object of 64 KB at most.
const OPENING_LEN_MAX: usize = 48 * 1024;
/// Connections held open at once.
const CONNECTIONS: usize = 50;
/// What the server may hold for a connection that has made small calls.
const SERVER_BYTES_MAX: usize = 96 * 1024;
/// The same of a client (CLT-109).
const CLIENT_BYTES_MAX: usize = 256 * 1024;
/// How long a test waits before calling it a hang.
const SOON: Duration = Duration::from_secs(20);

/// Bytes one side holds now, and the most it held since the last [Side::watch].
struct Side {
    held: AtomicIsize,
    peak: AtomicIsize,
    /// Allocations of at least [LONG_LEN].
    long: AtomicUsize,
}

/// An allocation of this many bytes was made for a long message, not for bookkeeping.
const LONG_LEN: usize = 256 * 1024;

static SERVER: Side = Side::new();
static CLIENT: Side = Side::new();

thread_local! {
    /// This thread is the server's.
    static IS_SERVER: Cell<bool> = const { Cell::new(false) };
}

impl Side {
    const fn new() -> Self {
        Side {
            held: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
            long: AtomicUsize::new(0),
        }
    }

    fn of_thread() -> &'static Side {
        if IS_SERVER.try_with(Cell::get).unwrap_or(false) {
            &SERVER
        } else {
            &CLIENT
        }
    }

    fn add(&self, len: usize) {
        let len_signed = len.cast_signed();
        let held = self.held.fetch_add(len_signed, Ordering::Relaxed) + len_signed;
        self.peak.fetch_max(held, Ordering::Relaxed);
        if len >= LONG_LEN {
            self.long.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn remove(&self, len: usize) {
        self.held.fetch_sub(len.cast_signed(), Ordering::Relaxed);
    }

    fn held(&self) -> isize {
        self.held.load(Ordering::Relaxed)
    }

    /// Forget the peak and the long allocations so far.
    fn watch(&self) {
        self.peak.store(self.held(), Ordering::Relaxed);
        self.long.store(0, Ordering::Relaxed);
    }
}

struct Counting;

// SAFETY: every call goes to System as it came; the counts are bookkeeping only
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Side::of_thread().add(layout.size());
        // SAFETY: the caller's contract, passed on
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Side::of_thread().add(layout.size());
        // SAFETY: the caller's contract, passed on
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Side::of_thread().remove(layout.size());
        // SAFETY: the caller's contract, passed on
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let side = Side::of_thread();
        side.remove(layout.size());
        side.add(new_size);
        // SAFETY: the caller's contract, passed on
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// The pump of `items`.
const ITEMS: PumpId = PumpId::new(1);

/// One connection's server.
struct Store {
    pumps: Pumps,
    /// The length of the last `put`.
    put: usize,
}

fn len_of(data: &[u8]) -> Bytes<u32> {
    Bytes::new(u32::try_from(data.len()).expect("a message is shorter than 4 GiB"))
}

fn bytes(len: Bytes<u32>) -> Vec<u8> {
    vec![7; len.get() as usize]
}

/// An error of `len` bytes.
fn refused(len: usize) -> StoreErrorOwned {
    StoreErrorOwned::Refused("x".repeat(len))
}

impl Store {
    async fn echo(
        &self,
        _cx: &mut Context<'_, impl EventOut>,
        len: Bytes<u32>,
    ) -> RpcResult<Bytes<u32>> {
        Ready(len)
    }

    async fn put(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        data: Vec<u8>,
    ) -> RpcResult<Bytes<u32>> {
        self.put = data.len();
        Ready(len_of(&data))
    }

    async fn get(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        len: Bytes<u32>,
    ) -> RpcResult<Vec<u8>> {
        Ready(bytes(len))
    }

    async fn send(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        len: Bytes<u32>,
    ) -> RpcResult<Bytes<u32>> {
        api_impl::stream_data_ser()
            .items_send(&bytes(len), cx)
            .await
            .expect("the item is queued");
        Ready(len)
    }

    async fn pump(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        len: Bytes<u32>,
    ) -> RpcResult<Bytes<u32>> {
        self.pumps.add(
            ITEMS,
            futures_util::stream::iter([bytes(len)]),
            |item, buf| {
                api_impl::stream_data_ser()
                    .items(item, buf)
                    .map(<[u8]>::len)
            },
        );
        Ready(len)
    }

    async fn items(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
        Ready(())
    }

    async fn close_items(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn sideband_items(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        None
    }

    async fn refuse(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        len: Bytes<u32>,
    ) -> RpcResult<Result<(), wire_weaver::Error<'_, StoreErrorOwned>>> {
        Ready(Err(refused(len.get() as usize).into()))
    }

    async fn open(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        len: Bytes<u32>,
        fail: bool,
    ) -> RpcResult<Result<Vec<u8>, wire_weaver::Error<'_, StoreErrorOwned>>> {
        Ready(if fail {
            Err(refused(len.get() as usize).into())
        } else {
            Ok(bytes(len))
        })
    }

    async fn close_open(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

    async fn sideband_open(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        _sideband: ww_client_server::StreamSideband,
    ) -> Option<ww_client_server::StreamSideband> {
        None
    }

    async fn get_note(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Vec<u8>, wire_weaver::Error<'_, StoreErrorOwned>> {
        GetResult::GetError(refused(self.put).into())
    }
}

impl wire_weaver_server::Backend for Store {
    async fn wait(&mut self) {
        std::future::pending().await
    }

    async fn poll(
        &mut self,
        _out: &mut EventWriter<'_, impl MessageSink>,
        _medium: (),
        _now: Instant,
    ) {
    }
}

impl WireWeaverAsyncApiBackend for Store {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        STORE_FULL_GID
    }
}

impl wire_weaver::WireWeaverSharedApiBackend for Store {
    async fn process_exclusive_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn is_shared(data: &[u8]) -> bool {
        Store::is_shared(data)
    }

    fn reply_room(data: &[u8], limit: usize) -> usize {
        Store::reply_room(data, limit)
    }

    async fn process_shared_bytes<'a>(
        &self,
        origin: &wire_weaver::CallContext,
        out: &mut EventWriter<'_, impl MessageSink>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_shared_from(origin, data, scratch, out, medium)
            .await
    }
}

mod api_impl {
    wire_weaver::ww_codegen!(
        connection_memory_api :: Store for super::Store,
        server = true, no_alloc = false, use_async = true,
        method_model = "_=immediate",
        receiver_model = "echo=shared",
        introspect = "no_docs",
    );
}

struct Client {
    cmd: Commander,
}

impl WwClient for Client {
    fn default_config() -> wire_weaver_client::ClientConfig {
        wire_weaver_client::ClientConfig::default()
    }

    fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
        Ok(Self { cmd })
    }
}

mod api_client {
    wire_weaver::ww_codegen!(
        connection_memory_api :: Store for super::Client,
        client = "std_client",
    );
}

/// A server on a thread of its own, reached over TCP.
struct Bench {
    addr: SocketAddr,
    message_len_max: usize,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
}

impl Bench {
    fn start(message_len_max: usize) -> Self {
        tests_common::api!(api_impl).seed();
        let (shutdown, asked) = oneshot::channel::<()>();
        let (bound, addr) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            IS_SERVER.set(true);
            runtime().block_on(async move {
                let incoming = TcpIncoming::bind("127.0.0.1:0").await.unwrap();
                bound.send(incoming.local_addr().unwrap()).unwrap();
                let link = ww_device::LinkConfig::new(
                    STORE_FULL_GID,
                    STORE_WIRE_VERSION,
                    api_impl::api_hash(),
                    api_impl::image_facts(),
                    ww_client_server::COMPACT_VERSION,
                );
                let framing = PreambleFraming::new("connection memory 0.1.0", message_len_max);
                let make = |connection: &Connection| Store {
                    pumps: connection.pumps.clone(),
                    put: 0,
                };
                let shutdown = async {
                    let _ = asked.await;
                    DisconnectReason::Shutdown
                };
                Server::new(TokioClock::new())
                    .limits(Limits::default())
                    .serve(
                        link,
                        listen(incoming, framing, TokioClock::new()),
                        make,
                        shutdown,
                    )
                    .await
                    .unwrap();
            });
        });
        Bench {
            addr: addr.recv().unwrap(),
            message_len_max,
            shutdown: Some(shutdown),
            thread: Some(thread),
        }
    }

    async fn connect(&self) -> Client {
        let (addr, len) = (self.addr.to_string(), self.message_len_max);
        Client::config(move |c| {
            c.tcp(addr.clone())
                .max_message_len(len)
                .resolver(tests_common::resolver())
                .link_setup_timeout(SOON)
        })
        .connect()
        .await
        .expect("connect")
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        drop(self.shutdown.take());
        let joined = self.thread.take().expect("joined once").join();
        assert!(
            joined.is_ok() || std::thread::panicking(),
            "the server panicked"
        );
    }
}

/// A hang is named instead of waited for.
async fn soon<T>(what: &str, f: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, f)
        .await
        .unwrap_or_else(|_| panic!("{what}: still waiting"))
}

fn len(bytes: usize) -> Bytes<u32> {
    Bytes::new(u32::try_from(bytes).expect("a test's length"))
}

#[test]
fn idle_connections_hold_little_at_a_high_limit() {
    let bench = Bench::start(MESSAGE_LEN_MAX);
    runtime().block_on(async {
        // what the process sets up once isn't a connection's
        let first = bench.connect().await;
        first.echo(len(1)).call().await.unwrap();
        let (server, client) = (SERVER.held(), CLIENT.held());
        let mut clients = vec![];
        for n in 0..CONNECTIONS {
            let client = bench.connect().await;
            for round in 0..3 {
                let small = len(n * 10 + round);
                assert_eq!(client.echo(small).call().await.unwrap(), small);
                assert_eq!(client.put(vec![1; 100]).call().await.unwrap(), len(100));
            }
            clients.push(client);
        }
        let per = |side: &Side, before: isize| {
            usize::try_from(side.held() - before).expect("connections hold something") / CONNECTIONS
        };
        let (server, client) = (per(&SERVER, server), per(&CLIENT, client));
        println!("bytes per connection: server {server}, client {client}");
        assert!(
            server <= SERVER_BYTES_MAX,
            "the server holds {server} bytes per connection"
        );
        assert!(
            client <= CLIENT_BYTES_MAX,
            "the client holds {client} bytes per connection"
        );
    });
}

/// The longest `put` and `get` of `client` whose messages are not over `limit`, both checked to work.
async fn at_the_limit(client: &Client, limit: usize) -> (usize, usize) {
    // a request over the limit says how long it was
    let over = client.put(vec![1; limit]).call().await.unwrap_err();
    let Error::MessageTooBig { len: Some(was), .. } = over else {
        panic!("not over the limit: {over:?}");
    };
    let put = limit - (was - limit);
    assert_eq!(client.put(vec![1; put]).call().await.unwrap(), len(put));
    // a reply over the limit doesn't
    for get in (limit - 32..limit).rev() {
        if let Ok(data) = client.get(len(get)).call().await {
            assert_eq!(data.len(), get);
            assert!(data.iter().all(|b| *b == 7), "the bytes came as sent");
            return (put, get);
        }
    }
    panic!("no reply near the limit came");
}

#[test]
fn messages_at_the_limit_both_ways() {
    let bench = Bench::start(MESSAGE_LEN_MAX);
    runtime().block_on(async {
        let client = bench.connect().await;
        client.echo(len(1)).call().await.unwrap();
        let (server, held) = (SERVER.held(), CLIENT.held());
        at_the_limit(&client, MESSAGE_LEN_MAX).await;
        // small messages later, nothing is left of them
        for n in 0..100 {
            client.echo(len(n)).call().await.unwrap();
        }
        let left = SERVER.held() - server;
        assert!(
            left <= SERVER_BYTES_MAX.cast_signed(),
            "the server still holds {left} bytes after a long message"
        );
        let left = CLIENT.held() - held;
        assert!(
            left <= CLIENT_BYTES_MAX.cast_signed(),
            "the client still holds {left} bytes after a long message"
        );
    });
}

#[test]
fn messages_over_the_limit_are_refused() {
    let bench = Bench::start(SHORT_MESSAGE_LEN_MAX);
    runtime().block_on(async {
        let client = bench.connect().await;
        let (put, get) = at_the_limit(&client, SHORT_MESSAGE_LEN_MAX).await;
        for error in [
            client.put(vec![1; put + 1]).call().await.unwrap_err(),
            client.get(len(get + 1)).call().await.unwrap_err(),
        ] {
            assert!(
                matches!(error, Error::MessageTooBig { .. }),
                "not over the limit: {error:?}"
            );
        }
        // the link is fine after it
        assert_eq!(client.echo(len(3)).call().await.unwrap(), len(3));
    });
}

/// Items longer than any buffer starts with come through, from a handler and from a pump.
#[test]
fn long_items() {
    let bench = Bench::start(SHORT_MESSAGE_LEN_MAX);
    runtime().block_on(async {
        let client = bench.connect().await;
        let mut items = client.items().call().await.unwrap();
        for size in [10, 5_000, 300_000, SHORT_MESSAGE_LEN_MAX - 64, 20] {
            client.send(len(size)).call().await.unwrap();
            assert_eq!(
                soon("a sent item", items.recv()).await.unwrap().0,
                vec![7; size]
            );
            client.pump(len(size)).call().await.unwrap();
            assert_eq!(
                soon("a pumped item", items.recv()).await.unwrap().0,
                vec![7; size]
            );
        }
    });
}

/// The API's error in a failed read.
fn user_error(error: &Error) -> StoreErrorOwned {
    let Error::RemoteError(remote) = error else {
        panic!("not the device's: {error:?}");
    };
    let ErrorKindOwned::UserBytes(bytes) = &remote.kind else {
        panic!("not the API's: {error:?}");
    };
    StoreErrorOwned::from_ww_bytes_owned(bytes).expect("the error decodes")
}

/// Errors and stream openings longer than any buffer starts with come through, and over the limit they say so.
#[test]
fn long_errors_and_openings() {
    let bench = Bench::start(OPENING_LEN_MAX);
    runtime().block_on(async {
        let client = bench.connect().await;
        for size in [10, 5_000, OPENING_LEN_MAX - 64] {
            let refused = refused(size);
            let error = client.refuse(len(size)).call().await.unwrap_err();
            assert_eq!(error.device(), Some(&refused), "a method's, {size} bytes");
            let opened = client.open(len(size), true).call().await.unwrap();
            assert_eq!(
                opened.err().as_ref(),
                Some(&refused),
                "a stream's, {size} bytes"
            );
            client.put(vec![1; size]).call().await.unwrap();
            let error = client.read_note().read().await.unwrap_err();
            assert_eq!(user_error(&error), refused, "a property's, {size} bytes");
            let (opened, _stream) = client.open(len(size), false).call().await.unwrap().unwrap();
            assert_eq!(opened, vec![7; size], "an opening's answer");
        }
        let over = len(OPENING_LEN_MAX + 1);
        let refused = client.refuse(over).call().await.unwrap_err();
        assert!(
            matches!(refused, CallError::Client(Error::MessageTooBig { .. })),
            "not over the limit: {refused:?}"
        );
        for fail in [true, false] {
            let refused = client.open(over, fail).call().await.err();
            assert!(
                matches!(refused, Some(Error::MessageTooBig { .. })),
                "not over the limit: {refused:?}"
            );
        }
        assert_eq!(client.echo(len(3)).call().await.unwrap(), len(3));
    });
}

/// A run of long messages keeps its buffers: what is allocated for each is the message itself, not a buffer.
#[test]
fn long_messages_reuse_their_buffers() {
    const ROUNDS: usize = 64;
    let bench = Bench::start(MESSAGE_LEN_MAX);
    runtime().block_on(async {
        let client = bench.connect().await;
        let data = vec![1; 1024 * 1024];
        for _ in 0..4 {
            client.put(data.clone()).call().await.unwrap();
        }
        SERVER.watch();
        let start = std::time::Instant::now();
        for _ in 0..ROUNDS {
            client.put(data.clone()).call().await.unwrap();
        }
        let long = SERVER.long.load(Ordering::Relaxed);
        println!(
            "{ROUNDS} requests of 1 MiB: {long} long allocations, {:?}",
            start.elapsed()
        );
        // the request queued and the argument the handler gets
        assert!(long <= 2 * ROUNDS + 2, "{long} long allocations");
    });
}
