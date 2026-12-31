//! The mount forwarder (SRV-78) between real servers: a hub process serves `mount_backend_api` on a local socket,
//! the TV of `mounts_api` mounts it at its hub slot and forwards to it with `wire_weaver_server::mount`, a client
//! reaches the hub through the TV.

use std::future::pending;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{self, Poll};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Fuse, FusedFuture};
use futures_util::io::{AsyncRead, AsyncWrite};

use tokio::sync::{Semaphore, watch};
use wire_weaver::prelude::*;
use wire_weaver::ww_api::mount::{MountNameOwned, MountPresenceOwned};
use wire_weaver::{EventWriter, MessageSink};
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::Connection;
use wire_weaver_server::mount::{Connect, Forwarder, LocalSocket, MountEvent, Mounts};
use ww_client_server::ResourceIndex;
use ww_client_server::mount::{MountAnswer, MountRequest};
use ww_device::Instant;

/// The entries a host server calls, forwarded to the generated ones of `$server`, whose API's id is `$gid`.
macro_rules! backend_entries {
    ($server:ty, $gid:expr) => {
        impl wire_weaver::WireWeaverAsyncApiBackend for $server {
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
                $gid
            }
        }

        impl wire_weaver::WireWeaverSharedApiBackend for $server {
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
                <$server>::is_shared(data)
            }

            fn reply_room(data: &[u8], limit: usize) -> usize {
                <$server>::reply_room(data, limit)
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
    };
}

pub mod desk;
pub mod slot_tv;

/// The hub process: adds, hangs, toggles its lamp.
pub mod hub {
    use super::*;
    use wire_weaver::ReplyTo;

    /// Requests of `hang`, never answered, the seqs the hub's clients cancelled, who called `add` as the hub
    /// saw it: the peer and whether a trusted forwarder named it (SRV-79), and the principal the hub's hook was
    /// asked for, per request (SRV-95).
    #[derive(Default)]
    pub struct Hung(
        pub Mutex<Vec<ReplyTo<()>>>,
        pub Mutex<Vec<u32>>,
        pub Mutex<Vec<(wire_weaver::Peer, bool)>>,
        pub Mutex<Vec<Option<wire_weaver::Principal>>>,
    );

    pub struct Hub {
        pub hung: Arc<Hung>,
        pub lamp_on: bool,
        pub observe: api_impl::ObserveState,
        pub update_buf: Vec<u8>,
    }

    impl wire_weaver_server::Backend for Hub {
        fn next_wake(&mut self, now: Instant) -> Option<Instant> {
            self.observe
                .next_wake(now.as_micros())
                .map(Instant::from_micros)
        }

        async fn poll(
            &mut self,
            out: &mut EventWriter<'_, impl MessageSink>,
            medium: (),
            now: Instant,
        ) {
            let mut buf = std::mem::take(&mut self.update_buf);
            let _ = self
                .poll_properties(out, medium, now.as_micros(), &mut buf)
                .await;
            self.update_buf = buf;
        }

        fn cancel(&mut self, seq: u32) {
            self.hung.1.lock().unwrap().push(seq);
        }
    }

    impl Hub {
        async fn add(
            &mut self,
            cx: &mut Context<'_, impl EventOut>,
            a: u32,
            b: u32,
        ) -> RpcResult<u32> {
            let call = cx.call();
            self.hung
                .2
                .lock()
                .unwrap()
                .push((call.peer, call.forwarded));
            Ready(a + b)
        }

        async fn hang(&mut self, cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
            if let Some(reply_to) = cx.reply_to() {
                self.hung.0.lock().unwrap().push(reply_to);
            }
            Deferred
        }

        async fn lamp_toggle(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<bool> {
            self.lamp_on = !self.lamp_on;
            self.mark_changed_lamp_on();
            Ready(self.lamp_on)
        }

        async fn get_lamp_on(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
        ) -> GetResult<bool, CommonError<'_>> {
            Value(self.lamp_on)
        }

        async fn ticks(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
            Ready(())
        }

        async fn close_ticks(&mut self, _cx: &mut Context<'_, impl EventOut>) {}

        async fn sideband_ticks(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            sideband: ww_client_server::StreamSideband,
        ) -> Option<ww_client_server::StreamSideband> {
            Some(sideband)
        }

        async fn stray(&mut self, cx: &mut Context<'_, impl EventOut>, seq: u32) -> RpcResult<()> {
            let Some(reply_to) = cx.reply_to() else {
                return Deferred;
            };
            let forged = ReplyTo { seq, ..reply_to };
            Self::stray_send_return(cx, forged, ())
                .await
                .expect("the forged reply is sent");
            Self::stray_send_return(cx, reply_to, ())
                .await
                .expect("the reply is sent");
            Deferred
        }

        fn observe_state(&mut self) -> &mut api_impl::ObserveState {
            &mut self.observe
        }
    }

    backend_entries!(Hub, mount_backend_api::HUB_FULL_GID);

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            mount_backend_api :: Hub for super::Hub,
            server = true, no_alloc = false, use_async = true,
            method_model = "hang=deferred, stray=deferred, _=immediate",
            property_model = "_=get_set",
            introspect = "no_docs",
            debug_to_file = "../../target/tests_mounts_hub.rs"
        );
    }
}

/// The hub's local socket, which a test can move to another process and whose links it can hold back. Clones share
/// both.
#[derive(Clone)]
pub struct HubSocket {
    path: Arc<Mutex<PathBuf>>,
    /// Each link opened takes one for good.
    links: Arc<Semaphore>,
    /// The links that opened, in that order: what [cut](Self::cut) ends.
    opened: Arc<Mutex<Vec<watch::Sender<bool>>>>,
}

impl HubSocket {
    /// The hub at `path`, every link opened at once.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::holding(path, Semaphore::MAX_PERMITS)
    }

    /// The hub at `path`: `links` links open, later ones wait for [let_open](Self::let_open).
    pub fn holding(path: impl Into<PathBuf>, links: usize) -> Self {
        HubSocket {
            path: Arc::new(Mutex::new(path.into())),
            links: Arc::new(Semaphore::new(links)),
            opened: Arc::default(),
        }
    }

    /// `links` more links open.
    pub fn let_open(&self, links: usize) {
        self.links.add_permits(links);
    }

    /// Ends the link that opened as number `link`, from 0, and waits until the TV read the end of its stream.
    pub async fn cut(&self, link: usize) {
        let cut = self.opened.lock().unwrap()[link].clone();
        cut.send_replace(true);
        cut.closed().await;
    }

    /// Links that opened so far.
    pub fn opened(&self) -> usize {
        self.opened.lock().unwrap().len()
    }

    /// Links that open from now on reach the process at `path`.
    pub fn move_to(&self, path: impl Into<PathBuf>) {
        *self.path.lock().unwrap() = path.into();
    }
}

impl Connect for HubSocket {
    type Stream = HubStream;
    type Opening = BoxFuture<'static, io::Result<HubStream>>;

    fn connect(&self) -> Self::Opening {
        let HubSocket {
            path,
            links,
            opened,
        } = self.clone();
        Box::pin(async move {
            links.acquire().await.expect("never closed").forget();
            let path = path.lock().unwrap().clone();
            let stream = LocalSocket::new(path).connect().await?;
            let (cut, mut is_cut) = watch::channel(false);
            opened.lock().unwrap().push(cut);
            let ended: BoxFuture<'static, ()> = Box::pin(async move {
                if is_cut.wait_for(|cut| *cut).await.is_err() {
                    pending::<()>().await;
                }
            });
            Ok(HubStream {
                stream,
                ended: Mutex::new(ended.fuse()),
            })
        })
    }
}

/// A link to the hub until [HubSocket::cut] ends it.
pub struct HubStream {
    stream: <LocalSocket as Connect>::Stream,
    /// Locked by nobody: a server's backend has to be `Sync`.
    ended: Mutex<Fuse<BoxFuture<'static, ()>>>,
}

impl AsyncRead for HubStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let ended = self.ended.get_mut().unwrap();
        if ended.is_terminated() || ended.poll_unpin(cx).is_ready() {
            return Poll::Ready(Ok(0));
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for HubStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut task::Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_close(cx)
    }
}

/// The TV: its hub slot forwards to whatever the mount table has there; `ext` has no slots.
pub mod tv {
    use super::*;

    pub struct Tv {
        pub forwarder: Forwarder<HubSocket, TokioClock>,
        pub valid: Vec<UNib32>,
        pub observe: api_impl::ObserveState,
        /// Where updates to observers are built, as a view of the slot and a front of this TV need; `None` sends none.
        pub update_buf: Option<Vec<u8>>,
        /// What `poll` got from the mount table, for the tests.
        pub seen: Arc<Mutex<Vec<MountEvent>>>,
    }

    impl Tv {
        /// The backend of `connection`; `clock` is the server's, which the forwarder's timers must share.
        pub fn new(
            mounts: &Mounts<HubSocket>,
            connection: &Connection,
            clock: TokioClock,
            seen: Arc<Mutex<Vec<MountEvent>>>,
        ) -> Self {
            Tv {
                forwarder: Forwarder::new(mounts, connection, clock),
                valid: vec![],
                observe: api_impl::ObserveState::new(Default::default()),
                update_buf: None,
                seen,
            }
        }

        async fn get_hub_presence(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
        ) -> GetResult<MountPresenceOwned, CommonError<'_>> {
            Value(self.forwarder.presence(&super::hub_api_path()))
        }

        async fn hub_request(
            &mut self,
            cx: &mut Context<'_, impl EventOut>,
            request: MountRequest<'_, '_>,
        ) -> MountAnswer<'_> {
            self.forwarder.forward(cx.call(), &request)
        }

        fn valid_indices_root_ext(&mut self) -> ValidIndices<'_> {
            ValidIndices::List(RefVec::Slice { slice: &self.valid })
        }

        async fn get_ext_presence(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            _index_chain: [ResourceIndex; 1],
        ) -> GetResult<MountPresenceOwned, CommonError<'_>> {
            Value(MountPresenceOwned::Absent)
        }

        async fn ext_request(
            &mut self,
            cx: &mut Context<'_, impl EventOut>,
            _index_chain: [ResourceIndex; 1],
            request: MountRequest<'_, '_>,
        ) -> MountAnswer<'_> {
            self.forwarder.forward(cx.call(), &request)
        }

        async fn ext_index_of(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            _key: MountNameOwned,
        ) -> RpcResult<Option<UNib32>> {
            Ready(None)
        }

        async fn get_ext_key(
            &mut self,
            _cx: &mut Context<'_, impl EventOut>,
            _index_chain: [ResourceIndex; 1],
        ) -> GetResult<MountNameOwned, CommonError<'_>> {
            Value(MountNameOwned(
                MaxLen::new(String::new()).expect("empty fits"),
            ))
        }

        /// Never answered: a request the TV itself holds, under a seq its hub link was never sent.
        async fn mute(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<()> {
            Deferred
        }

        fn observe_state(&mut self) -> &mut api_impl::ObserveState {
            &mut self.observe
        }
    }

    backend_entries!(Tv, mounts_api::TV_FULL_GID);

    impl wire_weaver_server::Backend for Tv {
        async fn wait(&mut self) {
            self.forwarder.wait().await;
        }

        fn next_wake(&mut self, now: Instant) -> Option<Instant> {
            let observed = self.update_buf.is_some().then_some(&mut self.observe);
            let update = observed
                .and_then(|observe| observe.next_wake(now.as_micros()))
                .map(Instant::from_micros);
            self.forwarder.next_wake().into_iter().chain(update).min()
        }

        async fn poll(
            &mut self,
            out: &mut EventWriter<'_, impl MessageSink>,
            medium: (),
            now: Instant,
        ) {
            let changes = self.forwarder.poll(out).await;
            for change in changes {
                if let MountEvent::Presence { .. } = change {
                    self.mark_changed_hub_presence();
                }
                self.seen.lock().unwrap().push(change);
            }
            if let Some(mut buf) = self.update_buf.take() {
                let _ = self
                    .poll_properties(out, medium, now.as_micros(), &mut buf)
                    .await;
                self.update_buf = Some(buf);
            }
        }

        fn cancel(&mut self, seq: u32) {
            self.forwarder.cancel(seq);
        }

        async fn end(&mut self) {
            self.forwarder.end().await;
        }
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            mounts_api :: Tv for super::Tv,
            server = true, no_alloc = false, use_async = true,
            method_model = "mute=deferred, _=immediate",
            property_model = "_=get_set",
            introspect = "no_docs",
        );
    }
}

/// Path of the hub slot's `api` in the TV: `hub` is id 0, a slot's `api` id 1.
pub fn hub_api_path() -> Vec<ResourceIndex> {
    vec![ResourceIndex::new(UNib32(0)), ResourceIndex::new(UNib32(1))]
}

#[cfg(test)]
mod tests {
    use super::*;

    mod by_path_slots;
    mod inner_slots;
    mod local_trait;
    mod observe_path;
    mod other_api;
    mod refused_write;
    mod slot_over_wire;
    mod staged;
    mod ww;
    use std::path::Path;
    use std::time::Duration;

    use std::collections::BTreeMap;
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
    use wire_weaver::ww_version::{ApiHashPair, FullVersionOwned};

    use std::net::SocketAddr;
    use tokio::sync::mpsc;
    use wire_weaver::authorize::{Denied, Resource, Step, Verdict, from_fn};
    use wire_weaver::{CallContext, Peer, Principal};
    use wire_weaver_client::internal::{Command, ForwardSink, ForwardTag, Forwarded};
    use wire_weaver_client::{ClientConfig, Commander, DynClient, Error};
    use wire_weaver_server::Server;
    use wire_weaver_server::byte_stream::{PreambleFraming, listen};
    use wire_weaver_server::in_process::InProcessListener;
    use wire_weaver_server::local_socket::LocalSocketIncoming;
    use wire_weaver_server::mount::MountOptions;
    use ww_client_server::mount::ApiTag;
    use ww_client_server::observe::{ObserveEntry, ObserveMode, ObserveRequestOwned};
    use ww_client_server::ww_si::Micros;
    use ww_client_server::{
        ErrorKindOwned, ErrorOwned, PathKindOwned, RequestKindOwned, RequestOwned,
    };
    use ww_client_server::{EventKindOwned, EventOwned, StreamSideband};
    use ww_self::ApiBundleOwned;

    const MESSAGE_LEN_MAX: usize = 4096;
    /// How long a test waits for what must happen.
    const SOON: Duration = Duration::from_secs(5);

    // ids: the TV's `hub` 0 (`presence` 0, `api` 1 below it), `mute` 3; the hub's `add` 0, `hang` 1, `lamp` 2,
    // `ticks` 3, `stray` 4; the lamp's `toggle` 0, `on` 1
    const HUB: u32 = 0;
    const PRESENCE: u32 = 0;
    const HUB_API: [u32; 2] = [HUB, 1];
    const MUTE: u32 = 3;
    const ADD: u32 = 0;
    const HANG: u32 = 1;
    const LAMP: u32 = 2;
    const TICKS: u32 = 3;
    const STRAY: u32 = 4;
    const TOGGLE: u32 = 0;
    const ON: u32 = 1;

    #[derive_shrink_wrap(owned)]
    struct AddArgs {
        a: u32,
        b: u32,
    }

    #[derive_shrink_wrap(owned)]
    struct StrayArgs {
        seq: u32,
    }

    /// The hub process, serving on a local socket until told to stop.
    struct HubProcess {
        stop: Option<oneshot::Sender<()>>,
        served: JoinHandle<()>,
        hung: Arc<hub::Hung>,
    }

    impl HubProcess {
        fn start(path: &Path) -> Self {
            Self::start_with(path, false)
        }

        /// The hub serving what a client takes for another API: its hash is `hash`.
        fn start_as(path: &Path, hash: ApiHashPair<'static>) -> Self {
            Self::serve(path, false, hash)
        }

        /// The hub, taking the word of a forwarder on its socket on who a request is from when `trust`.
        fn start_with(path: &Path, trust: bool) -> Self {
            Self::serve(path, trust, hub::api_impl::api_hash())
        }

        fn serve(path: &Path, trust: bool, hash: ApiHashPair<'static>) -> Self {
            let socket = ww_local_socket::listen(path, true).expect("the hub listens");
            let listener = listen(
                LocalSocketIncoming::new(socket),
                PreambleFraming::new("hub 0.1.0", MESSAGE_LEN_MAX),
                TokioClock::new(),
            );
            let hung = Arc::new(hub::Hung::default());
            let for_backends = hung.clone();
            let for_hook = hung.clone();
            let (stop, stopped) = oneshot::channel::<()>();
            let link = ww_device::LinkConfig::new(
                mount_backend_api::HUB_FULL_GID,
                mount_backend_api::HUB_WIRE_VERSION,
                hash,
                hub::api_impl::image_facts(),
                ww_client_server::COMPACT_VERSION,
            );
            let served = tokio::spawn(async move {
                let make = move |_: &Connection| hub::Hub {
                    hung: for_backends.clone(),
                    lamp_on: false,
                    observe: hub::api_impl::ObserveState::new(Default::default()),
                    update_buf: vec![0; MESSAGE_LEN_MAX],
                };
                let shutdown = async {
                    let _ = stopped.await;
                };
                // the hub's own hook lets everything through, noting who each request runs for
                let hook = from_fn(move |call: &CallContext, _: &Resource<'_>| {
                    for_hook.3.lock().unwrap().push(call.principal);
                    Ok::<(), Denied>(())
                });
                let mut server = Server::new(TokioClock::new()).authorize(hook, None);
                if trust {
                    // the socket lets in no other user
                    server = server.trust_forwarders(|peer| matches!(peer, Peer::Unix { .. }));
                }
                server
                    .serve(link, listener, make, shutdown)
                    .await
                    .expect("the hub serves");
            });
            HubProcess {
                stop: Some(stop),
                served,
                hung,
            }
        }

        async fn stop(mut self) {
            let _ = self.stop.take().expect("stopped once").send(());
            soon("the hub stops", self.served).await.unwrap();
        }
    }

    /// Where a TV serves.
    enum At {
        /// At the path.
        InProcess(String, InProcessListener),
        Socket(PathBuf),
    }

    /// The TV with its mount table.
    struct TvProcess {
        mounts: Mounts<HubSocket>,
        path: String,
        _served: JoinHandle<()>,
        _run: JoinHandle<()>,
    }

    impl TvProcess {
        fn start(path: &str) -> Self {
            Self::start_with(path, Peer::Local, None)
        }

        /// The TV whose clients are `peer` as its transport sees them, asking `hook` before every request.
        fn start_with(path: &str, peer: Peer, hook: Option<Hook>) -> Self {
            let listener = InProcessListener::new(path, MESSAGE_LEN_MAX).with_peer(peer);
            Self::serve(At::InProcess(path.to_owned(), listener), hook, false)
        }

        /// The TV sending property updates: a client's view follows its slot.
        fn start_updating(path: &str) -> Self {
            let listener = InProcessListener::new(path, MESSAGE_LEN_MAX);
            Self::serve(At::InProcess(path.to_owned(), listener), None, true)
        }

        /// A TV that is a backend itself, on the local socket at `path`.
        fn start_backend(path: &Path) -> Self {
            Self::serve(At::Socket(path.to_owned()), None, true)
        }

        fn serve(at: At, hook: Option<Hook>, sends_updates: bool) -> Self {
            let clock = TokioClock::new();
            let own = ww_self::compressed::bundle_bytes(&tv::api_impl::WW_SELF_BYTES).unwrap();
            let own = Arc::new(ApiBundleOwned::from_ww_bytes_owned(&own).unwrap());
            let mounts = Mounts::<HubSocket>::new(own.clone());
            let link = ww_device::LinkConfig::new(
                mounts_api::TV_FULL_GID,
                mounts_api::TV_WIRE_VERSION,
                tv::api_impl::api_hash(),
                tv::api_impl::image_facts(),
                ww_client_server::COMPACT_VERSION,
            );
            let for_backends = mounts.clone();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let mut server = Server::new(clock).mounts(mounts.routes());
            if let Some(hook) = hook {
                server = server.authorize(hook, Some(own.clone()));
            }
            let path = match &at {
                At::InProcess(path, _) => path.clone(),
                At::Socket(_) => String::new(),
            };
            let served = tokio::spawn(async move {
                let make = move |connection: &Connection| {
                    let mut tv = tv::Tv::new(&for_backends, connection, clock, seen.clone());
                    tv.update_buf = sends_updates.then(|| vec![0; MESSAGE_LEN_MAX]);
                    tv
                };
                let forever = std::future::pending::<()>();
                match at {
                    At::InProcess(_, listener) => {
                        let served = server.serve(link, listener, make, forever);
                        served.await.expect("the TV serves");
                    }
                    At::Socket(path) => {
                        let socket = ww_local_socket::listen(&path, true).expect("the TV listens");
                        let framing = PreambleFraming::new("tv 0.1.0", MESSAGE_LEN_MAX);
                        let listener = listen(LocalSocketIncoming::new(socket), framing, clock);
                        let served = server.serve(link, listener, make, forever);
                        served.await.expect("the TV serves");
                    }
                }
            });
            let table = mounts.clone();
            let run = tokio::spawn(async move { table.run(clock).await });
            TvProcess {
                mounts,
                path,
                _served: served,
                _run: run,
            }
        }

        fn mount_hub(&self, socket: &Path) {
            self.mount_at(HubSocket::new(socket));
        }

        fn mount_at(&self, socket: HubSocket) {
            let options = MountOptions {
                retry_after: Duration::from_millis(20),
                ..MountOptions::default()
            };
            self.mounts.mount(&hub_api_path(), socket, options);
        }

        /// Waits until the hub slot's presence is up (`true`) or absent.
        async fn hub_up(&self, up: bool) {
            soon("the hub's presence", async {
                while matches!(
                    self.mounts.backend_presence(&hub_api_path()),
                    MountPresenceOwned::Up { .. }
                ) != up
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
        }

        async fn client(&self) -> DynClient {
            DynClient::from_config(
                ClientConfig::new()
                    .in_process_path(self.path.clone())
                    .resolver(tests_common::resolver()),
            )
            .connect()
            .await
            .expect("connect")
        }
    }

    /// A TV's authorization hook.
    type Hook = wire_weaver::authorize::FromFn<
        Box<dyn Fn(&CallContext, &Resource<'_>) -> Verdict + Send + Sync>,
    >;

    async fn soon<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(SOON, f)
            .await
            .unwrap_or_else(|_| panic!("{what}: still waiting"))
    }

    fn socket_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ww-mounts-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("hub.sock")
    }

    fn absolute(path: &[u32]) -> PathKindOwned {
        PathKindOwned::Absolute {
            path: path
                .iter()
                .map(|i| ResourceIndex::new(UNib32(*i)))
                .collect(),
        }
    }

    fn under_hub(path: &[u32]) -> PathKindOwned {
        let full: Vec<u32> = HUB_API.iter().chain(path).copied().collect();
        absolute(&full)
    }

    /// The tag of the hub's API: what a request into its slot is built for (SRV-129).
    fn hub_tag() -> ApiTag {
        ApiTag::of(&hub::api_impl::api_hash()).expect("a generated hash")
    }

    /// [raw] of a request into the hub's slot, built for its API.
    async fn raw_hub(
        cmd: &Commander,
        path: &[u32],
        kind: RequestKindOwned,
    ) -> Result<Vec<u8>, Error> {
        raw(cmd, under_hub(path), kind.in_mount(hub_tag())).await
    }

    fn call(args: Vec<u8>) -> RequestKindOwned {
        RequestKindOwned::Call {
            args: TailBytesOwned(args),
        }
    }

    fn add_args(a: u32, b: u32) -> Vec<u8> {
        AddArgs { a, b }.to_ww_bytes_owned().unwrap()
    }

    /// Send a request as is and wait for the answer: the value bytes, or the error.
    async fn raw(
        cmd: &Commander,
        path_kind: PathKindOwned,
        kind: RequestKindOwned,
    ) -> Result<Vec<u8>, Error> {
        let bytes = RequestOwned {
            seq: UVlq32Backfill(0),
            priority: ww_client_server::Priority::NORMAL.to_wire(),
            context: None,
            path_kind,
            kind,
        }
        .to_ww_bytes_owned()
        .unwrap();
        let (tx, rx) = oneshot::channel();
        cmd.send(Command::SendMessage {
            bytes,
            done_tx: Some((tx.into(), SOON)),
            trace: None,
        })
        .await?;
        rx.await.expect("event loop answers")
    }

    fn assert_refused(answer: Result<Vec<u8>, Error>, kind: ErrorKindOwned) {
        match answer {
            Err(Error::RemoteError(ErrorOwned { kind: got, .. }))
                if std::mem::discriminant(&got) == std::mem::discriminant(&kind) => {}
            other => panic!("expected {kind:?}, got {other:?}"),
        }
    }

    async fn add(cmd: &Commander, a: u32, b: u32) -> Result<u32, Error> {
        let value = raw_hub(cmd, &[ADD], call(add_args(a, b))).await?;
        Ok(u32::from_ww_bytes(&value).unwrap())
    }

    /// Calls, a nested trait by its absolute path and by a global one, the TV's own items: all through one link.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn requests_reach_the_backend() {
        let socket = socket_path("reach");
        let hub = HubProcess::start(&socket);
        let tv = TvProcess::start("mounts/forwarder/reach");
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        let cmd = client.cmd();
        assert_eq!(add(cmd, 2, 3).await.unwrap(), 5);
        let toggled = raw_hub(cmd, &[LAMP, TOGGLE], call(vec![])).await.unwrap();
        assert!(bool::from_ww_bytes(&toggled).unwrap());
        // the TV has no `Lamp`: its global path reaches into the hub
        let (major, minor, patch) = mount_backend_api_version();
        let global = PathKindOwned::GlobalFull {
            gid: FullVersionOwned::new(
                "mount_backend_api".to_owned(),
                wire_weaver::ww_version::VersionOwned::new(major, minor, patch),
            ),
            trait_name: "Lamp".to_owned(),
            path_from_trait: vec![ResourceIndex::new(UNib32(TOGGLE))],
        };
        let toggled = raw(cmd, global, call(vec![])).await.unwrap();
        assert!(!bool::from_ww_bytes(&toggled).unwrap());
        // the TV's own items stay its own
        let presence = raw(cmd, absolute(&[HUB, PRESENCE]), RequestKindOwned::Read)
            .await
            .unwrap();
        assert!(matches!(
            MountPresenceOwned::from_ww_bytes_owned(&presence).unwrap(),
            MountPresenceOwned::Up { .. }
        ));
        let missing = raw_hub(cmd, &[9], call(vec![])).await;
        assert_refused(missing, ErrorKindOwned::BadPath);
        hub.stop().await;
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
    }

    fn mount_backend_api_version() -> (u32, u32, u32) {
        let v = &mount_backend_api::HUB_FULL_GID.version;
        (v.major.0, v.minor.0, v.patch.0)
    }

    /// A backend that goes away fails what it didn't answer and turns the slot absent; mounted again, it is used
    /// again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn backend_goes_and_comes_back() {
        let socket = socket_path("gone");
        let hub = HubProcess::start(&socket);
        let tv = TvProcess::start("mounts/forwarder/gone");
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        let cmd = client.cmd().clone();
        assert_eq!(add(&cmd, 1, 1).await.unwrap(), 2);
        let hanging = {
            let cmd = cmd.clone();
            tokio::spawn(async move { raw_hub(&cmd, &[HANG], call(vec![])).await })
        };
        soon("the hub holds the request", async {
            while hub.hung.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        hub.stop().await;
        let answer = soon("the hanging request", hanging).await.unwrap();
        assert_refused(answer, ErrorKindOwned::Unavailable);
        tv.hub_up(false).await;
        assert_refused(
            add(&cmd, 1, 2).await.map(|_| vec![]),
            ErrorKindOwned::Unavailable,
        );
        let hub = HubProcess::start(&socket);
        tv.hub_up(true).await;
        assert_eq!(add(&cmd, 3, 4).await.unwrap(), 7);
        hub.stop().await;
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
    }

    /// A client that stops waiting cancels its request: the TV doesn't hold it, so the cancel goes on to the hub.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_reaches_the_backend() {
        let socket = socket_path("cancel");
        let hub = HubProcess::start(&socket);
        let tv = TvProcess::start("mounts/forwarder/cancel");
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        let cmd = client.cmd().clone();
        let hanging = {
            let cmd = cmd.clone();
            tokio::spawn(async move { raw_hub(&cmd, &[HANG], call(vec![])).await })
        };
        soon("the hub holds the request", async {
            while hub.hung.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let seq = hub.hung.0.lock().unwrap()[0].seq;
        hanging.abort();
        // what a generated call's dropped answer sends: the event loop looks for callers gone
        let _ = hanging.await;
        cmd.send(Command::CallerGone).await.unwrap();
        soon("the hub sees the cancel", async {
            while !hub.hung.1.lock().unwrap().contains(&seq) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        hub.stop().await;
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
    }

    /// What the front connection sends a client, raw: requests forwarded with [Command::Forward] get their seqs
    /// recorded, every event answering them and every event with seq 0 is kept.
    struct Front {
        events: mpsc::UnboundedReceiver<Forwarded>,
        seqs: Arc<Mutex<BTreeMap<u64, u32>>>,
    }

    struct FrontSink {
        events: mpsc::UnboundedSender<Forwarded>,
        seqs: Arc<Mutex<BTreeMap<u64, u32>>>,
    }

    impl ForwardSink for FrontSink {
        fn forward(&mut self, forwarded: Forwarded) -> Result<(), wire_weaver_client::Overrun> {
            let _ = self.events.send(forwarded);
            Ok(())
        }

        fn sent(&mut self, tag: u64, seq: u32) {
            self.seqs.lock().unwrap().insert(tag, seq);
        }
    }

    impl Front {
        async fn new(cmd: &Commander) -> Self {
            let (tx, events) = mpsc::unbounded_channel();
            let seqs = Arc::new(Mutex::new(BTreeMap::new()));
            let sink = FrontSink {
                events: tx,
                seqs: seqs.clone(),
            };
            cmd.send(Command::ForwardSink {
                sink: Box::new(sink),
            })
            .await
            .unwrap();
            Front { events, seqs }
        }

        /// Sends a request as is; `tag` `None` sends it with seq 0, unanswered.
        async fn send(
            cmd: &Commander,
            tag: Option<u64>,
            path_kind: PathKindOwned,
            kind: RequestKindOwned,
        ) {
            let bytes = RequestOwned {
                seq: UVlq32Backfill(0),
                priority: ww_client_server::Priority::NORMAL.to_wire(),
                context: None,
                path_kind,
                kind,
            }
            .to_ww_bytes_owned()
            .unwrap();
            cmd.send(Command::Forward {
                bytes,
                tag: tag.map_or(ForwardTag::Unanswered(0), ForwardTag::Answered),
                timeout: SOON,
                check: None,
            })
            .await
            .unwrap();
        }

        /// The seq the request with `tag` went out with.
        async fn seq(&self, tag: u64) -> u32 {
            soon("the forwarded request's seq", async {
                loop {
                    if let Some(seq) = self.seqs.lock().unwrap().get(&tag) {
                        return *seq;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
        }

        /// The next event: `Some(tag)` for an answer to the request with that tag, `None` for one with seq 0.
        async fn next(&mut self) -> (Option<u64>, EventOwned) {
            let forwarded = soon("an event from the front", self.events.recv())
                .await
                .expect("the client runs");
            let (tag, bytes) = match forwarded {
                Forwarded::Reply { tag, event, .. } => (Some(tag), event),
                Forwarded::Event(event) => (None, event),
                other => panic!("unexpected {other:?}"),
            };
            (tag, EventOwned::from_ww_bytes_owned(&bytes).unwrap())
        }
    }

    fn ids(path: &[ResourceIndex]) -> Vec<u32> {
        path.iter().map(|i| i.get().0).collect()
    }

    /// A backend that goes away ends everything of the client's under its slot: the request it held fails
    /// `Unavailable`, the stream open there and the trait level observed there each get a `Close`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn backend_gone_ends_streams_and_observes() {
        const OPEN: u64 = 1;
        const OBSERVE: u64 = 2;
        const HANGING: u64 = 3;
        let socket = socket_path("ends");
        let hub = HubProcess::start(&socket);
        let tv = TvProcess::start("mounts/forwarder/ends");
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        let cmd = client.cmd();
        let mut front = Front::new(cmd).await;
        let open = RequestKindOwned::StreamSideband {
            sideband: StreamSideband::Open,
        };
        Front::send(
            cmd,
            Some(OPEN),
            under_hub(&[TICKS]),
            open.in_mount(hub_tag()),
        )
        .await;
        let (tag, event) = front.next().await;
        assert_eq!(tag, Some(OPEN), "the hub answers the open with a sideband");
        assert!(matches!(
            event.result,
            Ok(EventKindOwned::StreamSideband {
                sideband: StreamSideband::Open,
                ..
            })
        ));
        let observe = RequestKindOwned::Observe {
            cfg: Box::new(ObserveRequestOwned {
                entries: vec![ObserveEntry {
                    index: ResourceIndex::new(UNib32(ON)),
                    mode: ObserveMode::OnChange {
                        min: Micros::new(UNib32(0)),
                    },
                }],
                patch: false,
                budget: None,
            }),
        };
        Front::send(
            cmd,
            Some(OBSERVE),
            under_hub(&[LAMP]),
            observe.in_mount(hub_tag()),
        )
        .await;
        let (tag, event) = front.next().await;
        assert_eq!(tag, Some(OBSERVE));
        assert!(
            matches!(event.result, Ok(EventKindOwned::Value { .. })),
            "granted: {event:?}"
        );
        Front::send(
            cmd,
            Some(HANGING),
            under_hub(&[HANG]),
            call(vec![]).in_mount(hub_tag()),
        )
        .await;
        soon("the hub holds the request", async {
            while hub.hung.0.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        hub.stop().await;
        let mut closed = Vec::new();
        let mut failed = None;
        while closed.len() < 2 || failed.is_none() {
            match front.next().await {
                (Some(HANGING), event) => failed = Some(event.result),
                (
                    None,
                    EventOwned {
                        result:
                            Ok(EventKindOwned::StreamSideband {
                                path,
                                sideband: StreamSideband::Close,
                            }),
                        ..
                    },
                ) => closed.push(ids(&path)),
                // presence changes of the hub slot
                (None, _) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        match failed.expect("answered") {
            Err(ErrorOwned {
                kind: ErrorKindOwned::Unavailable,
                ..
            }) => {}
            other => panic!("expected Unavailable, got {other:?}"),
        }
        closed.sort();
        let under = |path: &[u32]| HUB_API.iter().chain(path).copied().collect::<Vec<_>>();
        assert_eq!(closed, vec![under(&[LAMP]), under(&[TICKS])]);
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
    }

    /// A backend answering under a seq its link was never sent can't answer the client's request held elsewhere:
    /// the TV's own `mute` stays unanswered while the hub's other replies arrive.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reply_under_a_foreign_seq_is_dropped() {
        const HELD: u64 = 1;
        const ASKED: u64 = 2;
        const ADDED: u64 = 3;
        let socket = socket_path("stray");
        let hub = HubProcess::start(&socket);
        let tv = TvProcess::start("mounts/forwarder/stray");
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        let cmd = client.cmd();
        let mut front = Front::new(cmd).await;
        // the TV holds `mute`: its seq is the client's, waiting, but never sent to the hub
        Front::send(cmd, Some(HELD), absolute(&[MUTE]), call(vec![])).await;
        let held = front.seq(HELD).await;
        let forged = StrayArgs { seq: held }.to_ww_bytes_owned().unwrap();
        Front::send(
            cmd,
            Some(ASKED),
            under_hub(&[STRAY]),
            call(forged).in_mount(hub_tag()),
        )
        .await;
        // the hub sends the forged reply before its own, on one link, and the add's after both
        Front::send(
            cmd,
            Some(ADDED),
            under_hub(&[ADD]),
            call(add_args(2, 2)).in_mount(hub_tag()),
        )
        .await;
        let mut answered = Vec::new();
        while answered.len() < 2 {
            let (tag, event) = front.next().await;
            // events without a tag: presence changes of the hub slot
            if let Some(tag) = tag {
                assert!(event.result.is_ok(), "{tag}: {event:?}");
                answered.push(tag);
            }
        }
        assert_eq!(
            answered,
            vec![ASKED, ADDED],
            "the held request stays unanswered"
        );
        hub.stop().await;
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
    }

    /// Nothing mounted: refused at once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nothing_mounted() {
        let tv = TvProcess::start("mounts/forwarder/nothing");
        let client = tv.client().await;
        assert_refused(
            add(client.cmd(), 1, 2).await.map(|_| vec![]),
            ErrorKindOwned::Unavailable,
        );
    }
    /// A phone on the LAN, as the TV's transport sees it.
    fn phone() -> Peer {
        Peer::Addr(SocketAddr::from(([192, 168, 1, 20], 5555)))
    }

    /// Who the hub sees calling `add` through a TV whose client is `front`; the hub trusts the TV when `trust`.
    async fn hub_sees(name: &str, front: Peer, trust: bool) -> (Peer, bool) {
        let socket = socket_path(name);
        let hub = HubProcess::start_with(&socket, trust);
        let tv = TvProcess::start_with(&format!("mounts/forwarder/{name}"), front, None);
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        assert_eq!(add(client.cmd(), 2, 3).await.unwrap(), 5);
        let seen = hub.hung.2.lock().unwrap().clone();
        hub.stop().await;
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
        assert_eq!(seen.len(), 1, "one call: {seen:?}");
        seen[0]
    }

    /// A hub that trusts the TV serves a call through it as the TV's client's (SRV-79): handlers and the hub's own
    /// hook see the phone, `forwarded` set; a client the TV's transport knows nothing of is `Unknown`, never the TV.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_trusting_backend_sees_the_fronts_client() {
        assert_eq!(hub_sees("trusted", phone(), true).await, (phone(), true));
        assert_eq!(
            hub_sees("trusted-unknown", Peer::Unknown, true).await,
            (Peer::Unknown, true)
        );
    }

    /// A hub that doesn't trust the TV, and a call from the TV's own process, are the TV's: the peer its socket saw.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn otherwise_the_forwarder_is_the_caller() {
        let (peer, forwarded) = hub_sees("untrusted", phone(), false).await;
        assert!(matches!(peer, Peer::Unix { .. }) && !forwarded, "{peer:?}");
        let (peer, forwarded) = hub_sees("own-process", Peer::Local, true).await;
        assert!(matches!(peer, Peer::Unix { .. }) && !forwarded, "{peer:?}");
    }

    /// The principals the hub's hook is asked for when the TV's hook runs every request for `approver` and the hub
    /// trusts the TV when `trust`.
    async fn hub_hook_sees(name: &str, approver: Principal, trust: bool) -> Vec<Option<Principal>> {
        let socket = socket_path(name);
        let hub = HubProcess::start_with(&socket, trust);
        let policy = move |_: &CallContext, _: &Resource<'_>| Verdict::AllowFor(approver);
        let hook =
            from_fn(Box::new(policy)
                as Box<
                    dyn Fn(&CallContext, &Resource<'_>) -> Verdict + Send + Sync,
                >);
        let tv = TvProcess::start_with(&format!("mounts/forwarder/{name}"), phone(), Some(hook));
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        hub.hung.3.lock().unwrap().clear();
        assert_eq!(add(client.cmd(), 2, 3).await.unwrap(), 5);
        let seen = hub.hung.3.lock().unwrap().clone();
        hub.stop().await;
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
        seen
    }

    /// The principal the TV's hook named goes on to the hub's hook through the mount (SRV-95), only when the hub
    /// trusts the TV: an untrusted forwarder's word on it counts for nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_fronts_principal_reaches_the_backends_hook() {
        let approver = Principal(0x0a11_ce00);
        assert_eq!(
            hub_hook_sees("principal", approver, true).await,
            [Some(approver)]
        );
        assert_eq!(
            hub_hook_sees("principal-untrusted", approver, false).await,
            [None]
        );
    }

    /// The TV's hook sees a mounted call's effects and arguments, from the API learned from the hub (SRV-79,
    /// SRV-93): a policy refusing edits refuses the hub's `add`, whose arguments it reads, and lets a read of its lamp
    /// through.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_fronts_hook_sees_effects_and_arguments_inside_the_mount() {
        let socket = socket_path("effects");
        let hub = HubProcess::start(&socket);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let policy = move |_: &CallContext, resource: &Resource<'_>| {
            let names: Vec<String> = resource
                .items
                .unwrap_or_default()
                .iter()
                .map(|step: &Step<'_>| step.ident.to_owned())
                .collect();
            let mount = resource
                .mount
                .map(|m| (m.api_path.to_vec(), m.api.is_some()));
            // read with the mounted API's model (SRV-93)
            let text = resource.payload_text(1024).unwrap().map(|t| t.text);
            record.lock().unwrap().push((names, mount, text));
            if resource.effects().contains(ww_self::Effects::EDIT) {
                Verdict::Deny(Denied::because("edits need the owner"))
            } else {
                Verdict::Allow
            }
        };
        let hook =
            from_fn(Box::new(policy)
                as Box<
                    dyn Fn(&CallContext, &Resource<'_>) -> Verdict + Send + Sync,
                >);
        let tv = TvProcess::start_with("mounts/forwarder/effects", phone(), Some(hook));
        tv.mount_hub(&socket);
        tv.hub_up(true).await;
        let client = tv.client().await;
        let cmd = client.cmd();
        seen.lock().unwrap().clear();
        // the reason reaches the client through the mount (SRV-94)
        let denied = add(cmd, 1, 2).await.expect_err("edits are refused");
        assert_eq!(denied.deny_reason(), Some("edits need the owner"));
        let on = raw_hub(cmd, &[LAMP, ON], RequestKindOwned::Read)
            .await
            .expect("a read goes through");
        assert!(!bool::from_ww_bytes(&on).unwrap());
        let calls: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, mount, _)| mount.is_some())
            .cloned()
            .collect();
        let mounted = Some((HUB_API.to_vec(), true));
        assert_eq!(
            calls,
            vec![
                (
                    vec!["hub".into(), "api".into(), "add".into()],
                    mounted.clone(),
                    Some(r#"{"a":1,"b":2}"#.to_owned()),
                ),
                (
                    vec!["hub".into(), "api".into(), "lamp".into(), "on".into()],
                    mounted,
                    None,
                ),
            ]
        );
        assert!(
            hub.hung.2.lock().unwrap().is_empty(),
            "the denied add never ran"
        );
        hub.stop().await;
        std::fs::remove_dir_all(socket.parent().unwrap()).unwrap();
    }
}
