use std::io;
use std::path::Path;

#[cfg(unix)]
use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::Name;
use interprocess::local_socket::tokio::prelude::*;
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt};
use tracing::warn;

use crate::policy::PeerPolicy;
#[cfg(windows)]
use wire_weaver::Sid;

/// The socket as `interprocess` gives it, with tokio's IO traits.
pub(crate) type Inner = interprocess::local_socket::tokio::Stream;

/// A connection, a futures-io stream like every byte stream WireWeaver runs on (`ww_byte_stream`).
pub type Stream = Compat<Inner>;
/// The read half of a [Stream] (`futures_util::io::AsyncReadExt::split`).
pub type ReadHalf = futures_util::io::ReadHalf<Stream>;
/// The write half of a [Stream].
pub type WriteHalf = futures_util::io::WriteHalf<Stream>;

/// Who is on the other side of an accepted or opened connection, as the OS tells it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    /// Process id, where the OS tells it (Linux, Windows; macOS doesn't). On Windows for logs only: the process
    /// that opened the pipe, whose id is reused once it is gone, while its `sid` is bound to the connection.
    pub pid: Option<u32>,
    /// Effective user id of the other side.
    #[cfg(unix)]
    pub uid: u32,
    /// Effective group id of the other side (supplementary groups are not told).
    #[cfg(unix)]
    pub gid: u32,
    /// The Windows account the other side runs as (SRV-71): a pipe's client from the token the pipe gives the
    /// server, a pipe's server from its process's token.
    #[cfg(windows)]
    pub sid: Sid,
}

/// Listens on `path` (a socket file in [runtime_dir](crate::runtime_dir), e.g. `hub.sock`; on Windows the named pipe
/// derived from it) for the same user only: [listen_with] and [PeerPolicy::SameUser].
pub fn listen(path: &Path, replace: bool) -> io::Result<Listener> {
    listen_with(path, replace, PeerPolicy::SameUser)
}

/// Listens on `path` for the users `policy` takes (SRV-46). The socket file gets the policy's mode and group
/// ([PeerPolicy::socket_mode]): bound at 0600 where the OS allows to set it before binding (Linux; elsewhere it is
/// set right after, and the directory guards it meanwhile), then given the group and widened to the policy's mode; its directory is the caller's, made with [dir_with](crate::dir_with)
/// for a policy other than the same user. [Listener::accept] checks every peer against the policy again.
///
/// On Windows (SRV-71) the pipe's owner and only access entry is this process's account, with full access; nothing
/// is inherited, and no one else, not even the Administrators group an elevated process's objects are owned by,
/// gets in. Remote clients are rejected (`PIPE_REJECT_REMOTE_CLIENTS`), and the pipe is made as the first instance
/// of its name (`FILE_FLAG_FIRST_PIPE_INSTANCE`): a name another process holds, a second listener or a squatter, is
/// refused rather than joined. Each client's account is read from the token the pipe gives this server; a client
/// whose account can't be read is refused.
///
/// `replace`: remove a socket file left behind by a process that is gone. The caller must know it is gone (the hub
/// holds `hub.lock` for that): a live listener's file would be taken away from it. A pipe goes with its last
/// handle, so on Windows there is nothing to remove.
///
/// # Errors
///
/// Binding failed ([io::ErrorKind::AddrInUse]: the name is taken, on Windows also by another user), the group can't
/// be set (this user is not a member), or the policy is not [PeerPolicy::SameUser] on Windows
/// ([io::ErrorKind::Unsupported]).
pub fn listen_with(
    path: &Path,
    #[cfg_attr(
        windows,
        expect(unused_variables, reason = "a pipe goes with its last handle")
    )]
    replace: bool,
    policy: PeerPolicy,
) -> io::Result<Listener> {
    #[cfg(unix)]
    return listen_unix(path, replace, policy);
    #[cfg(windows)]
    return crate::windows_pipe::listen(path, policy);
}

#[cfg(unix)]
fn listen_unix(path: &Path, replace: bool, policy: PeerPolicy) -> io::Result<Listener> {
    let name = name_for(path)?;
    let opts = ListenerOptions::new()
        .name(name.clone())
        .try_overwrite(replace);
    let (inner, mode_set) = match create(opts) {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {
            // no socket file mode before binding on this OS (macOS): set right after, the directory guards it
            let inner = ListenerOptions::new()
                .name(name)
                .try_overwrite(replace)
                .create_tokio()?;
            (inner, false)
        }
        r => (r?, true),
    };
    set_mode(path, &policy, mode_set)?;
    Ok(Listener::new(inner, policy))
}

/// The policy's group, then its mode, on a socket file bound at 0600 (`mode_set`, narrowed further by the umask) or
/// with the umask's mode: never a moment with more bits than the policy's, nor group bits for the wrong group.
#[cfg(unix)]
fn set_mode(path: &Path, policy: &PeerPolicy, mode_set: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let group = policy.group();
    if !mode_set {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    if let Some(group) = group {
        std::os::unix::fs::chown(path, None, Some(group))?;
    }
    if policy.socket_mode() != 0o600 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(policy.socket_mode()))?;
    }
    Ok(())
}

/// Binds at 0600 whatever the policy: the umask narrows the mode bind gives, so [set_mode] widens it after.
#[cfg(unix)]
fn create(opts: ListenerOptions<'_>) -> io::Result<interprocess::local_socket::tokio::Listener> {
    use interprocess::os::unix::local_socket::ListenerOptionsExt;
    opts.mode(0o600).create_tokio()
}

/// Whether a socket is at `path`, without connecting to it: on Unix anything at the path, also the file of a
/// listener that is gone; on Windows a pipe of that name, its instances free or busy. Only a connection tells whether
/// someone answers; this tells a client that nothing could, before it waits.
pub fn exists(path: &Path) -> bool {
    #[cfg(unix)]
    {
        std::fs::symlink_metadata(path).is_ok()
    }
    #[cfg(windows)]
    {
        crate::windows_pipe::exists(&pipe_name(path))
    }
}

/// Opens a connection to a [listen]ing process of the same user, refusing one that runs as another user (a name
/// squatted by someone else). On Windows the pipe is opened at identification level: its server may read this
/// process's account, never act as it.
pub async fn connect(path: &Path) -> io::Result<(Stream, Peer)> {
    #[cfg(unix)]
    let (stream, peer) = {
        let stream = Inner::connect(name_for(path)?).await?;
        let peer = check_peer(&stream, &PeerPolicy::SameUser)?;
        (stream, peer)
    };
    #[cfg(windows)]
    let (stream, peer) = crate::windows_pipe::connect(path).await?;
    Ok((stream.compat(), peer))
}

/// Opens a connection to a service that runs as user `server_uid` (SRV-46), refusing one that runs as anyone else:
/// a service of another user listens with [listen_with] and a [PeerPolicy] that takes this user.
#[cfg(unix)]
pub async fn connect_to(path: &Path, server_uid: u32) -> io::Result<(Stream, Peer)> {
    let stream = Inner::connect(name_for(path)?).await?;
    let peer = peer_of(&stream)?;
    if peer.uid != server_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the other side runs as uid {}, not {server_uid}", peer.uid),
        ));
    }
    Ok((stream.compat(), peer))
}

pub struct Listener {
    pub(crate) inner: interprocess::local_socket::tokio::Listener,
    pub(crate) policy: PeerPolicy,
    /// This process's account, the one [PeerPolicy::SameUser] takes.
    #[cfg(windows)]
    pub(crate) me: Sid,
}

impl Listener {
    #[cfg(unix)]
    fn new(inner: interprocess::local_socket::tokio::Listener, policy: PeerPolicy) -> Self {
        Listener { inner, policy }
    }

    /// A listener on a socket made elsewhere ([inherited](crate::inherited)).
    #[cfg(unix)]
    pub(crate) fn from_inner(
        inner: interprocess::local_socket::tokio::Listener,
        policy: PeerPolicy,
    ) -> Self {
        Listener::new(inner, policy)
    }

    /// Who this listener takes.
    pub fn policy(&self) -> &PeerPolicy {
        &self.policy
    }

    /// Next connection of a user the policy takes. Connections of other users (only possible if the OS let them
    /// through the permissions), and on Windows of clients whose account can't be read, are dropped with a warning
    /// and not returned.
    pub async fn accept(&self) -> io::Result<(Stream, Peer)> {
        loop {
            let stream = self.inner.accept().await?;
            #[cfg(unix)]
            let checked = check_peer(&stream, &self.policy);
            #[cfg(windows)]
            let checked = crate::windows_pipe::check_client(&stream, &self.policy, &self.me);
            match checked {
                Ok(peer) => return Ok((stream.compat(), peer)),
                Err(e) => warn!("local socket: dropped a connection: {e}"),
            }
        }
    }
}

/// Unix: the socket file itself. Windows: a pipe in the local namespace, named after the path so that two runtime
/// directories (tests, [RUNTIME_DIR_ENV](crate::RUNTIME_DIR_ENV)) don't share pipes.
pub(crate) fn name_for(path: &Path) -> io::Result<Name<'static>> {
    #[cfg(unix)]
    {
        use interprocess::local_socket::GenericFilePath;
        path.to_path_buf().to_fs_name::<GenericFilePath>()
    }
    #[cfg(windows)]
    {
        use interprocess::local_socket::GenericNamespaced;
        pipe_name(path).to_ns_name::<GenericNamespaced>()
    }
}

/// The pipe's name in the local namespace (`\\.\pipe\` and this).
#[cfg(windows)]
pub(crate) fn pipe_name(path: &Path) -> String {
    let file = path.file_stem().and_then(|f| f.to_str()).unwrap_or("ww");
    format!(
        "ww-{file}-{:016x}",
        fnv1a(path.as_os_str().as_encoded_bytes())
    )
}

#[cfg(windows)]
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The peer of `stream` as the kernel tells it.
#[cfg(unix)]
fn peer_of(stream: &Inner) -> io::Result<Peer> {
    let creds = stream.peer_creds()?;
    match (creds.euid(), creds.egid()) {
        (Some(uid), Some(gid)) => Ok(Peer {
            pid: creds.pid().map(|p| p as u32),
            uid,
            gid,
        }),
        _ => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            crate::policy::Refused::Unknown.to_string(),
        )),
    }
}

#[cfg(unix)]
fn check_peer(stream: &Inner, policy: &PeerPolicy) -> io::Result<Peer> {
    let peer = peer_of(stream)?;
    policy
        .admits(crate::dir::euid(), Some(peer.uid))
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
    Ok(peer)
}

#[cfg(test)]
mod tests {
    use futures_util::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn exists_tells_a_listened_path_from_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("ww-sock-exists-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("e.sock");
        assert!(!exists(&path));
        let listener = listen(&path, true).unwrap();
        assert!(exists(&path));
        // the check connects nothing: the next connection is the first the listener sees
        let server = tokio::spawn(async move { listener.accept().await.map(|(_, peer)| peer.pid) });
        let (_client, _) = connect(&path).await.unwrap();
        let accepted = server.await.unwrap().unwrap();
        assert_eq!(
            accepted,
            cfg!(any(target_os = "linux", windows)).then_some(std::process::id())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn same_user_connects_both_ways() {
        let dir = std::env::temp_dir().join(format!("ww-sock-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sock");
        let listener = listen(&path, true).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            #[cfg(target_os = "linux")]
            assert_eq!(mode & 0o777, 0o600, "socket file is user-only");
            let _ = mode;
        }
        let server = tokio::spawn(async move {
            let (mut s, peer) = listener.accept().await.unwrap();
            assert_eq!(
                peer.pid,
                cfg!(any(target_os = "linux", windows)).then_some(std::process::id())
            );
            #[cfg(windows)]
            assert_eq!(peer.sid, crate::own_account().unwrap());
            let mut b = [0u8; 4];
            s.read_exact(&mut b).await.unwrap();
            s.write_all(&b).await.unwrap();
        });
        let (mut c, peer) = connect(&path).await.unwrap();
        #[cfg(any(target_os = "linux", windows))]
        assert_eq!(peer.pid, Some(std::process::id()));
        #[cfg(windows)]
        assert_eq!(peer.sid, crate::own_account().unwrap());
        let _ = peer;
        c.write_all(b"ping").await.unwrap();
        let mut b = [0u8; 4];
        c.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"ping");
        server.await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The socket file gets the policy's mode and group, and a peer of this user is taken under every policy, its
    /// uid and gid as the kernel tells them (SO_PEERCRED on Linux).
    #[cfg(unix)]
    #[tokio::test]
    async fn socket_modes_follow_the_policy() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("ww-sock-policy-{}", std::process::id()));
        // SAFETY: getegid has no preconditions and cannot fail
        let group = unsafe { libc::getegid() };
        let me = crate::dir::euid();
        for policy in [
            PeerPolicy::SameUser,
            PeerPolicy::Users {
                group,
                uids: vec![],
            },
            PeerPolicy::Users {
                group,
                uids: vec![me.wrapping_add(1)],
            },
            PeerPolicy::Any,
        ] {
            crate::dir_with(&dir, &policy).unwrap();
            let path = dir.join("t.sock");
            let listener = listen_with(&path, true, policy.clone()).unwrap();
            let meta = std::fs::metadata(&path).unwrap();
            assert_eq!(
                meta.permissions().mode() & 0o777,
                policy.socket_mode(),
                "{policy:?}"
            );
            if let Some(group) = policy.group() {
                assert_eq!(meta.gid(), group, "{policy:?}");
            }
            let (accepted, connected) = tokio::join!(listener.accept(), connect_to(&path, me));
            let (_, peer) = accepted.unwrap();
            assert_eq!((peer.uid, peer.gid), (me, group), "{policy:?}");
            #[cfg(target_os = "linux")]
            assert_eq!(peer.pid, Some(std::process::id()));
            assert_eq!(connected.unwrap().1.uid, me);
            drop(listener);
        }
        // a service is not taken for another user's
        let path = dir.join("t.sock");
        let _listener = listen_with(&path, true, PeerPolicy::Any).unwrap();
        let refused = connect_to(&path, me.wrapping_add(1)).await;
        assert!(
            matches!(&refused, Err(e) if e.kind() == io::ErrorKind::PermissionDenied),
            "refused"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_socket_not_replaced_without_asking() {
        let dir = std::env::temp_dir().join(format!("ww-sock-busy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sock");
        let _first = listen(&path, true).unwrap();
        let e = listen(&path, false).err().expect("second listener refused");
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
