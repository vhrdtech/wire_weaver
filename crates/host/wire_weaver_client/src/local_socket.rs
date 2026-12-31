//! Local socket transport (TR-16): a device served by another process on the same PC, over a Unix domain socket
//! (Linux, macOS) or a named pipe (Windows), see [ww_local_socket]. Reached with
//! [ClientConfig::ipc_path](crate::ClientConfig::ipc_path), or through the ww hub (SRV-13, see [crate::hub]).
//!
//! A byte stream like any other (`byte_stream`): the connection starts with the preamble naming the device,
//! the hub or a service, then carries length-prefixed [ww_link] messages.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::bail;
use tokio::sync::mpsc;
use ww_byte_stream::{Preamble, Target};

#[cfg(feature = "hub")]
pub(crate) use crate::byte_stream::refusal;
use crate::byte_stream::{LOCAL_ANSWER_TIMEOUT, Reach, service_or};
pub(crate) use crate::byte_stream::{OpenError, Tunnel};
use crate::config::{ConfigPiece, ValidatedConfig};
use crate::event_loop::command::Command;
use crate::event_loop::transport::Selected;
use crate::event_loop::transport::link_setup_timeout::LOCAL_SOCKET;

/// Opens the connection now, before an event loop starts, so that a refusal (a lent device, versions the hub doesn't
/// serve) is an [Error::HubRefused](crate::Error::HubRefused) the caller can act on. A device through the user's
/// own hub (no path given) starts the hub when none runs, unless the config says [HubMode::Direct]
/// (crate::hub::HubMode::Direct) (feature `hub`).
pub(crate) async fn try_connect(
    c: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
    supervised: bool,
) -> Result<Selected, anyhow::Error> {
    if c.pieces
        .iter()
        .rev()
        .find(|p| {
            matches!(
                p,
                ConfigPiece::IpcPath { .. } | ConfigPiece::UsbSimPath { .. }
            )
        })
        .is_some_and(|p| matches!(p, ConfigPiece::UsbSimPath { .. }))
    {
        return crate::usb_sim::try_connect(c, cmd_rx, supervised).await;
    }
    // no path: the user's hub
    let to = c.pieces.iter().rev().find_map(|p| match p {
        // the one device the process serves, or one of its services
        ConfigPiece::IpcPath { path } => Some((
            Some(PathBuf::from(path)),
            service_or(c, Target::Device(String::new())),
            false,
        )),
        ConfigPiece::HubApi { path } => Some((path.as_ref().map(PathBuf::from), Target::Hub, true)),
        ConfigPiece::HubDevice { path, key } => Some((
            path.as_ref().map(PathBuf::from),
            Target::Device(key.clone()),
            true,
        )),
        _ => None,
    });
    let Some((path, target, via_hub)) = to else {
        // devices behind the hub are listed by it (CLT-39), nothing to discover here yet
        return Ok(Selected::NotFound { unmatched: vec![] });
    };
    #[cfg(feature = "hub")]
    let users = path.is_none();
    let path = match path {
        Some(path) => path,
        None => users_hub(c, &target).await?,
    };
    // a tunnel by key to the user's hub: a program holding the device directly hands it over first (CLT-43)
    #[cfg(feature = "hub")]
    if let (Target::Device(key), true) = (&target, users && via_hub) {
        crate::hub::ask_before_tunnel(c, key).await?;
    }
    // a device that takes one host at a time is held like a USB device (CLT-38) and reached through the hub when
    // that is the way (CLT-39, CLT-43)
    let answer_timeout = c.open_timeout(LOCAL_ANSWER_TIMEOUT);
    let mut claim = None;
    if !via_hub && c.ipc_exclusive {
        let key = format!("ipc:{}", path.display());
        #[cfg(feature = "hub")]
        if let crate::hub::Route::Hub(tunnel) = crate::hub::route(c, &key, false).await? {
            return started(cmd_rx, &key, *tunnel, true, answer_timeout);
        }
        claim = hold(c, &key, supervised)?;
    }
    let key = match &target {
        Target::Device(key) if via_hub => Some(key.clone()),
        _ => None,
    };
    let mut tunnel = match open(&path, target, answer_timeout).await {
        Ok(tunnel) => tunnel,
        Err(e) => return Err(held_by(e, key.as_deref()).await),
    };
    tunnel.claim = claim;
    let shown = path.display().to_string();
    started(cmd_rx, &shown, tunnel, via_hub, answer_timeout)
}

/// The client's error for a failed open: the hub's "held by another program" names the holder, read from the lock
/// files, which the hub's answer doesn't carry.
async fn held_by(e: OpenError, key: Option<&str>) -> anyhow::Error {
    #[cfg(feature = "hub")]
    if let (OpenError::Refused { shown, answer }, Some(key)) = (&e, key)
        && answer.status == ww_byte_stream::Status::HeldElsewhere
        && let Some(holder) = crate::hub::holder_now(key).await
    {
        let mut e = crate::byte_stream::refusal(shown.clone(), answer.clone());
        if let crate::Error::HubRefused { why, .. } = &mut e {
            *why = format!("{why}: {holder}");
        }
        return e.into();
    }
    #[cfg(not(feature = "hub"))]
    let _ = key;
    e.into_error()
}

/// The key the hub and the holders registry name the config's device on a local socket by, when this program can
/// open it itself: a simulated USB device or an `ipc_exclusive` one. `None` for a device more hosts may share, and for
/// one reached only through the hub by its key.
pub(crate) fn hub_key(c: &ValidatedConfig) -> Option<String> {
    c.pieces.iter().rev().find_map(|p| match p {
        ConfigPiece::UsbSimPath { path } => Some(Some(crate::usb_sim::key_for(Path::new(path)))),
        ConfigPiece::IpcPath { path } => Some(c.ipc_exclusive.then(|| format!("ipc:{path}"))),
        ConfigPiece::HubDevice { .. } | ConfigPiece::HubApi { .. } => Some(None),
        _ => None,
    })?
}

/// Starts the event loop for an opened tunnel.
pub(crate) fn started(
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
    shown: &str,
    tunnel: Tunnel,
    via_hub: bool,
    answer_timeout: Duration,
) -> Result<Selected, anyhow::Error> {
    let mut location = format!("local socket {shown}");
    if via_hub && shown.starts_with("ipc:") {
        location = format!("{location} through the ww hub");
    }
    crate::byte_stream::started(
        cmd_rx,
        location,
        tunnel,
        via_hub,
        LOCAL_SOCKET,
        answer_timeout,
    )
}

/// Holds the device `key` in the holders registry before opening it ([ClientConfig::ipc_exclusive](
/// crate::ClientConfig::ipc_exclusive)), offering a polite handover to the hub (CLT-43).
pub(crate) fn hold(
    c: &ValidatedConfig,
    key: &str,
    supervised: bool,
) -> Result<Option<crate::holders::Claim>, anyhow::Error> {
    match crate::holders::claim_offering(
        key,
        c.holder_mode,
        c.client_meta.as_deref(),
        c.handover_offer(supervised),
    ) {
        Ok(claim) => Ok(Some(claim)),
        Err(crate::holders::ClaimError::HeldBy(holder)) => bail!(
            "device is already open by another WireWeaver program or connection; {holder}{}",
            crate::hub::busy_hint(&holder)
        ),
        Err(crate::holders::ClaimError::Io(e)) => {
            tracing::warn!("could not record holding {key} ({e:#}), continuing without it");
            Ok(None)
        }
    }
}

/// The socket of the user's hub, started for a device when none runs (feature `hub`).
async fn users_hub(c: &ValidatedConfig, target: &Target) -> Result<PathBuf, anyhow::Error> {
    #[cfg(feature = "hub")]
    if matches!(target, Target::Device(_)) && c.hub_mode != crate::hub::HubMode::Direct {
        return Ok(crate::hub::ensure_running(true).await?);
    }
    _ = (c, target);
    Ok(ww_local_socket::runtime_dir()?.join(ww_local_socket::files::HUB_SOCKET))
}

/// The event loop on a local socket, until its commander is gone.
#[cfg_attr(
    not(all(
        feature = "hub",
        any(feature = "usb", feature = "rtt", feature = "can")
    )),
    expect(
        dead_code,
        reason = "only USB, RTT and CAN devices held by the hub use it"
    )
)]
pub(crate) async fn worker(cmd_rx: mpsc::Receiver<Command>) {
    crate::byte_stream::worker(cmd_rx, LOCAL_SOCKET, LOCAL_ANSWER_TIMEOUT).await;
}

/// Connects to the socket at `path` and asks for `target`, answered within `answer_timeout`
/// ([LOCAL_ANSWER_TIMEOUT] without a config), see [crate::byte_stream::open].
pub(crate) async fn open(
    path: &std::path::Path,
    target: Target,
    answer_timeout: Duration,
) -> Result<Tunnel, OpenError> {
    crate::byte_stream::open(&Reach::LocalSocket(path.to_owned()), target, answer_timeout).await
}

/// [open] with `preamble`, to which this program's versions and generations are added.
#[cfg_attr(
    not(feature = "hub"),
    expect(dead_code, reason = "only used with the `hub` feature")
)]
pub(crate) async fn open_preamble(
    path: &std::path::Path,
    preamble: Preamble,
    answer_timeout: Duration,
) -> Result<Tunnel, OpenError> {
    crate::byte_stream::open_preamble(
        &Reach::LocalSocket(path.to_owned()),
        preamble,
        answer_timeout,
    )
    .await
}

/// Device side: a [ww_device::Server] medium for a device served by this process on a local socket
/// ([ClientConfig::ipc_path](crate::ClientConfig::ipc_path) on the client): host-emulated firmware,
/// simulators, a program publishing a virtual device. One client at a time, like the WebSocket medium; the next one
/// waits in the backlog until the current one leaves.
///
/// ```ignore
/// let listener = ww_local_socket::listen(&path, true)?;
/// let (tx, rx) = wire_weaver_client::local_socket::device_medium(listener, "sim 0.1.0", 1024);
/// let mut server = ww_device::Server::new(link_config, tx, rx, TokioClock::new(), &mut scratch, &mut events);
/// ```
pub mod device {
    use std::time::Duration;

    use futures_util::io::AsyncReadExt as _;
    use futures_util::io::AsyncWriteExt;
    use tokio::sync::{mpsc, oneshot};
    use tracing::{debug, warn};
    use ww_byte_stream::{
        Answer, MessageReader, MessageWriter, Preamble, PreambleError, Status, Target,
    };
    use ww_local_socket::{Listener, Stream};
    use ww_local_socket::{ReadHalf, WriteHalf};

    /// A client that connected must send its preamble within this time, or it is dropped.
    pub const PREAMBLE_TIMEOUT: Duration = Duration::from_secs(2);

    /// Tx and rx halves for [ww_device::Server] on `listener`. `version` goes into the preamble answer (shown to a
    /// client that is refused), `max_message_len` is the longest message accepted, the device's own limit.
    pub fn device_medium(
        listener: Listener,
        version: &str,
        max_message_len: usize,
    ) -> (DeviceTx, DeviceRx) {
        let (writer_tx, writer_rx) = mpsc::unbounded_channel();
        (
            DeviceTx {
                writer: None,
                new_writer: writer_rx,
            },
            DeviceRx {
                listener: Some(Accepting::Idle(listener, version.to_string())),
                max: max_message_len,
                reader: None,
                writer_tx,
                ended: None,
            },
        )
    }

    /// Tx and rx halves for [ww_device::Server] on one connection whose preamble was already answered, e.g. by the
    /// hub, which accepts every connection itself and picks what serves it by the preamble. Once the client leaves,
    /// the medium stays down for good and [Ended] says so (the link may never have come up, so a link event alone
    /// doesn't tell): the caller ends the server then.
    pub fn connection_medium(
        rx: ReadHalf,
        tx: WriteHalf,
        max_message_len: usize,
    ) -> (DeviceTx, DeviceRx, Ended) {
        let (writer_tx, writer_rx) = mpsc::unbounded_channel();
        let (ended_tx, ended_rx) = tokio::sync::watch::channel(false);
        (
            DeviceTx {
                writer: Some(MessageWriter::new(tx)),
                new_writer: writer_rx,
            },
            DeviceRx {
                listener: None,
                max: max_message_len,
                reader: Some(MessageReader::new(rx, max_message_len)),
                writer_tx,
                ended: Some(ended_tx),
            },
            Ended(ended_rx),
        )
    }

    /// The single connection of a [connection_medium] ended.
    pub struct Ended(tokio::sync::watch::Receiver<bool>);

    impl Ended {
        /// Returns once the client is gone. Cancel-safe.
        pub async fn wait(&mut self) {
            let _ = self.0.wait_for(|e| *e).await;
        }
    }

    #[derive(Debug)]
    pub enum Error {
        Io(std::io::Error),
        /// No client connected
        Closed,
    }

    pub struct DeviceTx {
        writer: Option<MessageWriter<WriteHalf>>,
        /// The writer of each newly accepted client, from [DeviceRx::wait_connected]
        new_writer: mpsc::UnboundedReceiver<MessageWriter<WriteHalf>>,
    }

    impl DeviceTx {
        fn take_new(&mut self) {
            while let Ok(w) = self.new_writer.try_recv() {
                self.writer = Some(w);
            }
        }
    }

    impl ww_device::MessageTx for DeviceTx {
        type Error = Error;
        type Key = ();
        type PeerState = ();

        fn switch_to(&mut self, _to: (), _state: ()) {}

        async fn write_message(
            &mut self,
            kind: u8,
            _priority: ww_device::Priority,
            message: &[u8],
        ) -> Result<(), Error> {
            self.take_new();
            let w = self.writer.as_mut().ok_or(Error::Closed)?;
            w.push(kind, message);
            Ok(())
        }

        async fn flush(&mut self) -> Result<(), Error> {
            self.take_new();
            let Some(w) = self.writer.as_mut() else {
                return Ok(());
            };
            let r = w.flush().await;
            if r.is_err() {
                // the client is gone, the next one comes with its own writer
                self.writer = None;
            }
            r.map_err(Error::Io)
        }

        /// Drops what is held back; the connection stays (the server also calls this when the link comes up).
        fn reset(&mut self) {
            self.take_new();
            if let Some(w) = self.writer.as_mut() {
                w.clear();
            }
        }
    }

    pub struct DeviceRx {
        /// Accepts the next client; `None` for a single connection
        listener: Option<Accepting>,
        max: usize,
        reader: Option<MessageReader<ReadHalf>>,
        writer_tx: mpsc::UnboundedSender<MessageWriter<WriteHalf>>,
        /// Single connection: told when it ends
        ended: Option<tokio::sync::watch::Sender<bool>>,
    }

    /// A client whose preamble was answered `Ok`.
    type Accepted = (ReadHalf, WriteHalf);

    /// Accepting happens in a task of its own, so that [DeviceRx::wait_connected] stays cancel-safe: the server waits
    /// on it next to timers, and a connection dropped in the middle of its preamble would be reset. The task accepts
    /// only when asked, so the next client waits in the backlog until the current one leaves.
    enum Accepting {
        /// The task starts on the first wait (it needs the runtime), with the version for the preamble answer
        Idle(Listener, String),
        Running {
            want: mpsc::UnboundedSender<oneshot::Sender<Accepted>>,
            /// Asked for, not answered yet
            pending: Option<oneshot::Receiver<Accepted>>,
        },
    }

    /// Accepts a client each time it is asked.
    async fn acceptor(
        listener: Listener,
        version: String,
        mut want: mpsc::UnboundedReceiver<oneshot::Sender<Accepted>>,
    ) {
        while let Some(reply) = want.recv().await {
            loop {
                match accept_one(&listener, &version).await {
                    Ok(Some(accepted)) => {
                        // a device that went meanwhile drops it
                        let _ = reply.send(accepted);
                        break;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        warn!("local socket: accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }

    /// Accepts one client: reads its preamble and answers; `None` for one that isn't served.
    async fn accept_one(listener: &Listener, version: &str) -> std::io::Result<Option<Accepted>> {
        let (stream, peer) = listener.accept().await?;
        let Ok(answered) =
            tokio::time::timeout(PREAMBLE_TIMEOUT, answer_preamble(stream, version)).await
        else {
            debug!("local socket: client {peer:?} sent no preamble");
            return Ok(None);
        };
        if let Ok(Some(_)) = &answered {
            debug!("local socket: client {peer:?} connected");
        }
        answered
    }

    /// Reads the preamble of a client on `stream` and answers it, `version` in the answer: any device key names the
    /// one device served here, the hub's own API is refused. The halves of a client that is served, `None` for one
    /// that isn't (answered when its preamble could be read). The caller bounds the time, as
    /// [PREAMBLE_TIMEOUT] does.
    pub async fn answer_preamble(
        stream: Stream,
        version: &str,
    ) -> std::io::Result<Option<(ReadHalf, WriteHalf)>> {
        let (mut rx, mut tx) = stream.split();
        let status = match Preamble::read(&mut rx).await {
            Err(PreambleError::UnsupportedVersion(v)) => {
                debug!("local socket: preamble version {v}");
                Status::PreambleVersion
            }
            Err(PreambleError::UnknownTarget(t)) => {
                debug!("local socket: preamble target {t}");
                Status::UnknownTarget
            }
            Err(e) => {
                debug!("local socket: bad preamble: {e}");
                return Ok(None);
            }
            Ok(Preamble {
                target: Target::Device(_),
                ..
            }) => Status::Ok,
            Ok(Preamble {
                target: Target::Hub,
                ..
            }) => Status::UnknownDevice,
            // one device, no services
            Ok(Preamble {
                target: Target::Service(_),
                ..
            }) => Status::UnknownService,
        };
        tx.write_all(&Answer::new(status, version).encode()).await?;
        Ok((status == Status::Ok).then_some((rx, tx)))
    }

    impl ww_device::MessageRx for DeviceRx {
        type Error = Error;
        type Key = ();

        async fn wait_message(&mut self) -> Result<(), Error> {
            let r = self.reader.as_mut().ok_or(Error::Closed)?;
            let result = r.wait_message().await;
            if result.is_err() {
                // closed or out of step: wait_connected accepts the next client
                self.reader = None;
                if let Some(ended) = &self.ended {
                    ended.send_replace(true);
                }
            }
            result.map_err(Error::Io)
        }

        fn message(&self) -> Option<((), u8, &[u8])> {
            let (kind, message) = self.reader.as_ref()?.message()?;
            Some(((), kind, message))
        }

        fn consume(&mut self) {
            if let Some(r) = self.reader.as_mut() {
                r.consume();
            }
        }

        async fn wait_connected(&mut self) {
            if self.reader.is_some() {
                return;
            }
            let Some(accepting) = self.listener.as_mut() else {
                // a single connection that ended: nothing comes after it
                return std::future::pending().await;
            };
            if let Accepting::Idle(..) = accepting {
                let (want, want_rx) = mpsc::unbounded_channel();
                let Accepting::Idle(listener, version) = std::mem::replace(
                    accepting,
                    Accepting::Running {
                        want,
                        pending: None,
                    },
                ) else {
                    unreachable!("checked above");
                };
                tokio::spawn(acceptor(listener, version, want_rx));
            }
            let Accepting::Running { want, pending } = accepting else {
                unreachable!("started above");
            };
            if pending.is_none() {
                let (reply, answered) = oneshot::channel();
                if want.send(reply).is_err() {
                    // the acceptor is gone (panicked): no more clients
                    return std::future::pending().await;
                }
                *pending = Some(answered);
            }
            // cancel-safe: the receiver stays in `pending` until the answer is taken
            let answered = pending.as_mut().expect("set above").await;
            *pending = None;
            match answered {
                Ok((rx, tx)) => {
                    self.reader = Some(MessageReader::new(rx, self.max));
                    let _ = self.writer_tx.send(MessageWriter::new(tx));
                }
                Err(_) => std::future::pending().await,
            }
        }

        /// Nothing partial to drop on a stream that is in step, and the connection stays: the server also calls this
        /// when the link comes up. A broken connection was already dropped by `wait_message`.
        fn reset(&mut self) {
            self.consume();
        }

        fn max_message_len(&self) -> usize {
            self.max
        }
    }
}

#[cfg(test)]
mod tests {
    //! Host event loop against [ww_device::Server] on the device medium above, over a real local socket.
    use super::*;
    use crate::byte_stream::{ByteRx, ByteStreamTransport, ByteTx, StreamTarget};
    use crate::event_loop::DeviceHandle;
    use crate::event_loop::device_e2e_tests::{DEV_MAX_MESSAGE, serve, talk};
    use crate::event_loop::transport::{Opened, Transport};
    use futures_util::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use ww_byte_stream::{Answer, Status};
    use ww_device::LinkEvent;

    struct To(StreamTarget);

    impl Transport for To {
        fn link_setup_timeout(&self) -> Duration {
            crate::event_loop::transport::link_setup_timeout::IN_PROCESS
        }

        type Tx = ByteTx;
        type Rx = ByteRx;
        async fn connect(
            &mut self,
            _: DeviceHandle,
            tap: crate::tap::ClientTap,
            max_message_len: usize,
        ) -> Result<Opened<ByteTx, ByteRx>, String> {
            ByteStreamTransport {
                link_setup_timeout: LOCAL_SOCKET,
                local_answer_timeout: LOCAL_ANSWER_TIMEOUT,
            }
            .connect(Box::new(self.0.clone()), tap, max_message_len)
            .await
        }
    }

    fn socket_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ww-ls-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("dev.sock")
    }

    async fn start(
        path: PathBuf,
    ) -> (
        mpsc::Sender<Command>,
        mpsc::UnboundedReceiver<LinkEvent>,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = ww_local_socket::listen(&path, true).unwrap();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let dev = tokio::spawn(async move {
            let (tx, rx) = device::device_medium(listener, "test 0.1.0", DEV_MAX_MESSAGE);
            serve(tx, rx, events_tx).await
        });
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(64);
        let host = tokio::spawn(crate::event_loop::core::worker(
            cmd_rx,
            To(StreamTarget {
                reach: Reach::LocalSocket(path),
                target: Target::Device(String::new()),
            }),
        ));
        (cmd_tx, events_rx, dev, host)
    }

    #[tokio::test]
    async fn host_and_device_talk_over_a_local_socket() {
        let path = socket_path("talk");
        talk(start(path.clone()).await).await;
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// `connect_blocking()` (used by `wire_weaver_py`, blocking test helpers) once had no `InterfaceKind::Ipc`
    /// branch, so `ClientConfig::ipc_path` / `hub_api` / `hub_device` always failed with "no devices found" even
    /// with a device or hub answering: only the async `connect()` path reached local sockets.
    #[test]
    fn connect_blocking_reaches_a_local_socket_device() {
        let path = socket_path("blocking");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = rt.enter();
        let (events_tx, _events_rx) = mpsc::unbounded_channel();
        let listener = ww_local_socket::listen(&path, true).unwrap();
        rt.spawn(async move {
            let (tx, rx) = device::device_medium(listener, "test 0.1.0", DEV_MAX_MESSAGE);
            serve(tx, rx, events_tx).await
        });
        let client = crate::DynClient::from_config(
            crate::ClientConfig::new()
                .ipc_path(path.display().to_string())
                .traits_only(),
        )
        .connect_blocking()
        .expect("connect_blocking reaches a device over a local socket");
        client.disconnect().blocking().unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn nothing_listening_fails_connect() {
        let path = socket_path("none");
        let r = ByteStreamTransport {
            link_setup_timeout: LOCAL_SOCKET,
            local_answer_timeout: LOCAL_ANSWER_TIMEOUT,
        }
        .connect(
            Box::new(StreamTarget {
                reach: Reach::LocalSocket(path.clone()),
                target: Target::Device(String::new()),
            }),
            crate::tap::ClientTap::default(),
            crate::DEFAULT_MAX_MESSAGE_LEN,
        )
        .await;
        let Err(e) = r else {
            panic!("connected to nothing")
        };
        assert!(e.contains("dev.sock"), "{e}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[tokio::test]
    async fn refusal_names_status_and_version() {
        let path = socket_path("refuse");
        let listener = ww_local_socket::listen(&path, true).unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (mut rx, mut tx) = stream.split();
            Preamble::read(&mut rx).await.unwrap();
            tx.write_all(&Answer::new(Status::Versions, "hub 9.0.0").encode())
                .await
                .unwrap();
        });
        let r = ByteStreamTransport {
            link_setup_timeout: LOCAL_SOCKET,
            local_answer_timeout: LOCAL_ANSWER_TIMEOUT,
        }
        .connect(
            Box::new(StreamTarget {
                reach: Reach::LocalSocket(path.clone()),
                target: Target::Device("usb:c0de:cafe:1".into()),
            }),
            crate::tap::ClientTap::default(),
            crate::DEFAULT_MAX_MESSAGE_LEN,
        )
        .await;
        let Err(e) = r else { panic!("refused") };
        assert!(
            e.contains("versions or generations are not served") && e.contains("hub 9.0.0"),
            "{e}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A server that reads the preamble and answers `Ok` 5 s later, as a hub on a busy PC, then keeps the
    /// connection.
    fn answers_late(path: &std::path::Path) -> tokio::task::JoinHandle<()> {
        let listener = ww_local_socket::listen(path, true).unwrap();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let (mut rx, mut tx) = stream.split();
                    Preamble::read(&mut rx).await.unwrap();
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    // a client that gave up has closed
                    let answer = Answer::new(Status::Ok, "hub 1.0.0").encode();
                    if tx.write_all(&answer).await.is_ok() {
                        std::future::pending::<()>().await;
                    }
                });
            }
        })
    }

    /// `config` fails with the local socket's 2 s, and connects with a longer link setup timeout.
    async fn late_answer(config: impl Fn() -> crate::ClientConfig) {
        let connect = async |config: crate::ClientConfig| {
            let config = config.validate().unwrap();
            let (_cmd_tx, cmd_rx) = mpsc::channel::<Command>(64);
            try_connect(&config, &mut Some(cmd_rx), false).await
        };
        let Err(e) = connect(config()).await else {
            panic!("connected within 2 s")
        };
        let e = format!("{e:#}");
        assert!(e.contains("no answer to the preamble within 2s"), "{e}");
        let longer = config().link_setup_timeout(Duration::from_secs(30));
        let selected = connect(longer).await;
        assert!(
            matches!(selected, Ok(Selected::Device { .. })),
            "{:?}",
            selected.err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_local_socket_connects_within_the_link_setup_timeout() {
        let path = socket_path("late");
        let server = answers_late(&path);
        let at = path.display().to_string();
        late_answer(|| crate::ClientConfig::new().ipc_path(at.clone())).await;
        server.abort();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[cfg(feature = "hub")]
    #[tokio::test(start_paused = true)]
    async fn a_late_hub_connects_within_the_link_setup_timeout() {
        let path = socket_path("late-hub");
        let server = answers_late(&path);
        let at = path.display().to_string();
        late_answer(|| crate::ClientConfig::new().hub_device_at(at.clone(), "usb:c0de:cafe:1"))
            .await;
        server.abort();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The transport opens its socket again within the same time.
    #[tokio::test(start_paused = true)]
    async fn a_reconnect_waits_its_answer_timeout() {
        let path = socket_path("late-again");
        let server = answers_late(&path);
        for (timeout, connects) in [
            (LOCAL_ANSWER_TIMEOUT, false),
            (Duration::from_secs(30), true),
        ] {
            let r = ByteStreamTransport {
                link_setup_timeout: LOCAL_SOCKET,
                local_answer_timeout: timeout,
            }
            .connect(
                Box::new(StreamTarget {
                    reach: Reach::LocalSocket(path.clone()),
                    target: Target::Device(String::new()),
                }),
                crate::tap::ClientTap::default(),
                crate::DEFAULT_MAX_MESSAGE_LEN,
            )
            .await;
            assert_eq!(r.is_ok(), connects, "{:?}", r.err());
        }
        server.abort();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
