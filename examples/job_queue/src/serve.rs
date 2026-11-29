//! The ways to serve the queue: each function runs one server until its shutdown future completes.

use crate::Queue;
use crate::backend::{QueueBackend, api_model, link};
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;
use wire_weaver::Peer;
use wire_weaver_client::in_process::TokioClock;
use wire_weaver_server::byte_stream::{PreambleFraming, TcpIncoming, handed_in, listen, stdio};
use wire_weaver_server::in_process::InProcessListener;
use wire_weaver_server::local_socket::LocalSocketIncoming;
use wire_weaver_server::udp::UdpListener;
use wire_weaver_server::{Connection, Limits, Server};
use ww_local_socket::{ActivationError, PeerPolicy};

/// What can go wrong while serving.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// The longest message the queue takes.
pub const MESSAGE_LEN_MAX: usize = 16 * 1024;

/// What a byte-stream client reads in the preamble.
const VERSION: &str = "job_queue 0.1.0";

// --8<-- [start:make]
/// Makes each connection's backend around the one shared `queue`.
pub fn make(queue: Arc<Queue>) -> impl Fn(&Connection) -> QueueBackend {
    move |connection: &Connection| QueueBackend::new(queue.clone(), connection)
}
// --8<-- [end:make]

// --8<-- [start:serve]
/// Serves `queue` to the clients of `listener` until `shutdown` completes.
pub async fn serve_in_process(
    queue: Arc<Queue>,
    listener: InProcessListener,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    Server::new(TokioClock::new())
        .serve(link(), listener, make(queue), shutdown)
        .await?;
    Ok(())
}
// --8<-- [end:serve]

// --8<-- [start:tasks]
/// Serves `queue` with every connection a tokio task of its own.
pub async fn serve_as_tasks(
    queue: Arc<Queue>,
    listener: InProcessListener,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    let server = Server::new(TokioClock::new());
    let mut accepting = server.accepting(link(), listener, make(queue), shutdown);
    while let Some(connection) = accepting.next().await? {
        tokio::spawn(connection);
    }
    Ok(())
}
// --8<-- [end:tasks]

// --8<-- [start:local_socket]
/// Serves `queue` to programs of this user on the local socket at `path`.
pub async fn serve_local_socket(
    queue: Arc<Queue>,
    path: &Path,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    let clock = TokioClock::new();
    let socket = ww_local_socket::listen(path, false)?;
    let framing = PreambleFraming::new(VERSION, MESSAGE_LEN_MAX);
    let listener = listen(LocalSocketIncoming::new(socket), framing, clock);
    Server::new(clock)
        .serve(link(), listener, make(queue), shutdown)
        .await?;
    Ok(())
}
// --8<-- [end:local_socket]

// --8<-- [start:group]
/// Serves `queue` to every member of the group `gid`, on a socket in `dir`.
pub async fn serve_to_a_group(
    queue: Arc<Queue>,
    dir: &Path,
    gid: u32,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    let clock = TokioClock::new();
    let policy = PeerPolicy::Users {
        group: gid,
        uids: vec![],
    };
    ww_local_socket::dir_with(dir, &policy)?;
    let socket = ww_local_socket::listen_with(&dir.join("queue.sock"), false, policy)?;
    let framing = PreambleFraming::new(VERSION, MESSAGE_LEN_MAX);
    let listener = listen(LocalSocketIncoming::new(socket), framing, clock);
    Server::new(clock)
        .serve(link(), listener, make(queue), shutdown)
        .await?;
    Ok(())
}
// --8<-- [end:group]

// --8<-- [start:activated]
/// Serves `queue` on the socket systemd passed as `api`, or on one at `path` when started by hand.
pub async fn serve_activated(
    queue: Arc<Queue>,
    path: &Path,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    let clock = TokioClock::new();
    let socket = match ww_local_socket::inherited(Some("api"), PeerPolicy::SameUser) {
        Ok(socket) => socket,
        Err(ActivationError::NotActivated) => ww_local_socket::listen(path, false)?,
        Err(e) => return Err(e.into()),
    };
    let framing = PreambleFraming::new(VERSION, MESSAGE_LEN_MAX);
    let listener = listen(LocalSocketIncoming::new(socket), framing, clock);
    Server::new(clock)
        .serve(link(), listener, make(queue), shutdown)
        .await?;
    Ok(())
}
// --8<-- [end:activated]

// --8<-- [start:stdio]
/// Serves `queue` to one client on this process's stdin and stdout, until the client leaves.
pub async fn serve_stdio(queue: Arc<Queue>) -> Result<(), Error> {
    let clock = TokioClock::new();
    let framing = PreambleFraming::new(VERSION, MESSAGE_LEN_MAX);
    let listener = listen(stdio(), framing, clock);
    Server::new(clock)
        .serve(link(), listener, make(queue), std::future::pending::<()>())
        .await?;
    Ok(())
}
// --8<-- [end:stdio]

// --8<-- [start:services]
/// Serves `queue` on TCP twice: to every client, with only reads from the network, and as the service `admin`,
/// whose callers on this computer may also clear the queue once the person at the PC agrees.
pub async fn serve_tcp(
    queue: Arc<Queue>,
    addr: SocketAddr,
    questions: mpsc::UnboundedSender<crate::access::Question>,
    shutdown: impl Future<Output = ()> + Clone,
) -> Result<(), Error> {
    let clock = TokioClock::new();
    let framing = PreambleFraming::new(VERSION, MESSAGE_LEN_MAX);
    let queue_listener = listen(TcpIncoming::bind(addr).await?, framing, clock);
    let admin_listener = queue_listener.service("admin");
    let server = Server::new(clock);
    let admin = Server::new(clock).authorize(crate::access::policy(questions), Some(api_model()));
    futures_util::future::try_join(
        server.serve(
            link(),
            queue_listener,
            make(queue.clone()),
            shutdown.clone(),
        ),
        admin.serve(link(), admin_listener, make(queue), shutdown),
    )
    .await?;
    Ok(())
}
// --8<-- [end:services]

// --8<-- [start:udp]
/// Serves `queue` to up to 8 hosts at once on the UDP port `addr`.
pub async fn serve_udp(
    queue: Arc<Queue>,
    addr: SocketAddr,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    let listener = UdpListener::<_, 8>::bind(addr, MESSAGE_LEN_MAX)?;
    Server::new(TokioClock::new())
        .serve(link(), listener, make(queue), shutdown)
        .await?;
    Ok(())
}
// --8<-- [end:udp]

// --8<-- [start:authorized]
/// Serves `queue` with the [policy](crate::access::policy) in front of every handler.
pub async fn serve_authorized(
    queue: Arc<Queue>,
    listener: InProcessListener,
    questions: mpsc::UnboundedSender<crate::access::Question>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    Server::new(TokioClock::new())
        .authorize(crate::access::policy(questions), Some(api_model()))
        .serve(link(), listener, make(queue), shutdown)
        .await?;
    Ok(())
}
// --8<-- [end:authorized]

// --8<-- [start:limits]
/// A server for a small PC: 16 clients, 4 calls at once per client, a second to finish at shutdown.
pub fn small_server() -> Server<TokioClock> {
    let limits = Limits {
        connections_max: 16,
        calls_max: 4,
        shutdown_grace: std::time::Duration::from_secs(1),
        ..Limits::default()
    };
    Server::new(TokioClock::new()).limits(limits)
}
// --8<-- [end:limits]

// --8<-- [start:handed_in]
/// Serves `queue` to the TCP clients the program accepts in its own loop, here to keep a log of every client.
pub async fn serve_handed_in(
    queue: Arc<Queue>,
    socket: tokio::net::TcpListener,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    use tokio_util::compat::TokioAsyncReadCompatExt;
    let clock = TokioClock::new();
    let (mut sender, streams) = handed_in(16);
    let accept_loop = async move {
        while let Ok((stream, addr)) = socket.accept().await {
            eprintln!("job_queue: a client from {addr}");
            if sender
                .serve_stream(stream.compat(), Peer::Addr(addr))
                .await
                .is_err()
            {
                break; // the server is gone
            }
        }
    };
    let framing = PreambleFraming::new(VERSION, MESSAGE_LEN_MAX);
    let listener = listen(streams, framing, clock);
    let server = Server::new(clock);
    let server = server.serve(link(), listener, make(queue), shutdown);
    tokio::select! {
        served = server => served?,
        () = accept_loop => {}
    }
    Ok(())
}
// --8<-- [end:handed_in]
