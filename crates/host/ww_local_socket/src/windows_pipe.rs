//! The named pipe of [listen](crate::listen) and [connect](crate::connect) on Windows (SRV-71): a DACL of this
//! account alone, the first instance of its name, clients known by the account in the token the pipe gives the
//! server, and a client side that lets a server identify it but never act as it.

use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use interprocess::local_socket::ListenerOptions;
use interprocess::local_socket::traits::StreamCommon as _;
use interprocess::os::windows::local_socket::ListenerOptionsExt;
use interprocess::os::windows::named_pipe::local_socket::tokio::Stream as PipeStream;
use interprocess::os::windows::security_descriptor::SecurityDescriptor;
use widestring::U16CString;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
use wire_weaver::Sid;

use crate::policy::{PeerPolicy, Refused};
use crate::socket::{Inner, Listener, Peer, name_for, pipe_name};
use crate::windows_user;

/// Times [connect] waits for a free instance of a pipe whose instances are all taken, before it gives up.
const BUSY_WAITS_MAX: u32 = 10;
/// How long one such wait lasts at most.
const BUSY_WAIT_MS: u32 = 500;
/// How long [exists] waits for a busy pipe: any answer but "no such pipe" means it is there.
const EXISTS_WAIT_MS: u32 = 1;

/// [listen_with](crate::listen_with) on Windows.
pub(crate) fn listen(path: &Path, policy: PeerPolicy) -> io::Result<Listener> {
    if policy != PeerPolicy::SameUser {
        // TODO(SRV-90): other users of a pipe, by their SID
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only the same-user policy on Windows",
        ));
    }
    let me = windows_user::own_account()?;
    let sd = SecurityDescriptor::deserialize(&sddl(&me)?)?;
    // interprocess makes the first instance with FILE_FLAG_FIRST_PIPE_INSTANCE and rejects remote clients
    let inner = ListenerOptions::new()
        .name(name_for(path)?)
        .security_descriptor(sd)
        .create_tokio()
        .map_err(|e| taken(e, path))?;
    Ok(Listener { inner, policy, me })
}

/// The pipe's security descriptor: owned by `me`, a protected DACL (nothing inherited) whose only entry gives `me`
/// full access. Not the default DACL, which lets Everyone read, nor `OWNER RIGHTS`, since an elevated process's
/// objects are owned by the Administrators group rather than its account.
fn sddl(me: &Sid) -> io::Result<U16CString> {
    U16CString::from_str(format!("O:{me}D:P(A;;GA;;;{me})"))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

/// `ERROR_ACCESS_DENIED` from the first instance: the name exists, so another process, maybe of another account,
/// holds it.
fn taken(e: io::Error, path: &Path) -> io::Error {
    if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
        io::Error::new(
            io::ErrorKind::AddrInUse,
            format!(
                "the pipe {} exists: another listener holds it, maybe of another user ({e})",
                pipe_name(path)
            ),
        )
    } else {
        e
    }
}

/// The client of an accepted pipe, if `policy` takes its account.
pub(crate) fn check_client(stream: &Inner, policy: &PeerPolicy, me: &Sid) -> io::Result<Peer> {
    let Inner::NamedPipe(pipe) = stream;
    let sid = windows_user::of_pipe_client(pipe.as_handle()).map_err(|e| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            Unreadable {
                cause: e,
                side: "client",
            },
        )
    })?;
    policy
        .admits_account(me, Some(&sid))
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
    let pid = stream.peer_creds().ok().and_then(|creds| creds.pid());
    Ok(Peer { pid, sid })
}

/// [connect](crate::connect) on Windows: the pipe opened at identification level, its server checked to run as
/// this account.
pub(crate) async fn connect(path: &Path) -> io::Result<(Inner, Peer)> {
    let stream = open(&pipe_name(path)).await?;
    let Inner::NamedPipe(pipe) = &stream;
    let mut pid = 0u32;
    // SAFETY: a pipe handle `stream` holds for the call; `pid` outlives it
    if unsafe { GetNamedPipeServerProcessId(pipe.as_handle().as_raw_handle(), &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = windows_user::of_process(pid).map_err(|e| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            Unreadable {
                cause: e,
                side: "server",
            },
        )
    })?;
    let me = windows_user::own_account()?;
    PeerPolicy::SameUser
        .admits_account(&me, Some(&sid))
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
    Ok((
        stream,
        Peer {
            pid: Some(pid),
            sid,
        },
    ))
}

/// Whether pipe `name` has an instance, free or busy. `WaitNamedPipeW` answers at once when there is none or one is
/// free, and connects nothing; all busy, it gives up after [EXISTS_WAIT_MS].
pub(crate) fn exists(name: &str) -> bool {
    let Ok(path) = U16CString::from_str(format!(r"\\.\pipe\{name}")) else {
        return false;
    };
    // SAFETY: `path` is NUL-terminated and outlives the call
    if unsafe { WaitNamedPipeW(path.as_ptr(), EXISTS_WAIT_MS) } != 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() != Some(ERROR_FILE_NOT_FOUND as i32)
}

/// Opens the client end of pipe `name` with `SECURITY_IDENTIFICATION`: the server may read this process's account
/// (as [check_client] does), never impersonate it. Without it a pipe is opened at impersonation level, and a server
/// squatting the name with the impersonate privilege (a service account) could act as this user.
async fn open(name: &str) -> io::Result<Inner> {
    let path = U16CString::from_str(format!(r"\\.\pipe\{name}"))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let mut waits = 0;
    loop {
        // SAFETY: `path` is NUL-terminated and outlives the call; no security attributes nor template
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            // SAFETY: a handle CreateFileW just opened, owned by nothing else
            let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
            return Ok(Inner::from(PipeStream::try_from(handle)?));
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) || waits >= BUSY_WAITS_MAX {
            return Err(e);
        }
        waits += 1;
        let path = path.clone();
        // its result is told by the next CreateFileW: free, gone or busy again
        // SAFETY: `path` is NUL-terminated and moved into the closure, alive for the call
        tokio::task::spawn_blocking(move || unsafe { WaitNamedPipeW(path.as_ptr(), BUSY_WAIT_MS) })
            .await
            .map_err(io::Error::other)?;
    }
}

/// The account of the other side could not be read: refused, never taken for anyone.
#[derive(Debug)]
struct Unreadable {
    cause: io::Error,
    side: &'static str,
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({} of the pipe: {})",
            Refused::Unknown,
            self.side,
            self.cause
        )
    }
}

impl std::error::Error for Unreadable {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use futures_util::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_util::compat::TokioAsyncReadCompatExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
        GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };
    use windows_sys::Win32::Storage::FileSystem::{PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS};
    use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE};

    use super::*;

    /// A path whose pipe no other test uses: on Windows only its name counts, no file is made.
    fn scratch(test: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("ww-pipe-{test}-{}", std::process::id()))
            .join("t.sock")
    }

    /// A string Windows allocated with LocalAlloc, read and freed.
    ///
    /// # Safety
    ///
    /// `text` is a NUL-terminated UTF-16 string from LocalAlloc that nothing else frees.
    unsafe fn take_local(text: *mut u16) -> String {
        // SAFETY: the caller's
        unsafe {
            let s = widestring::U16CStr::from_ptr_str(text).to_string_lossy();
            LocalFree(text.cast());
            s
        }
    }

    /// The account's text is the one Windows writes for the same SID.
    #[test]
    fn the_account_reads_as_windows_writes_it() {
        let me = windows_user::own_account().unwrap();
        let mut text = std::ptr::null_mut();
        // SAFETY: a valid SID's bytes, only read; `text` outlives the call
        let ok =
            unsafe { ConvertSidToStringSidW(me.as_bytes().as_ptr().cast_mut().cast(), &mut text) };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        // SAFETY: allocated by ConvertSidToStringSidW
        let windows = unsafe { take_local(text) };
        assert_eq!(me.to_string(), windows);
        assert_eq!(windows.parse::<Sid>(), Ok(me));
    }

    /// The pipe is owned by this account, whose only entry is a full-access one, and both ends see this account on
    /// the other side.
    #[tokio::test]
    async fn the_pipe_lets_in_this_account_alone() {
        let path = scratch("dacl");
        let me = windows_user::own_account().unwrap();
        let listener = crate::listen(&path, false).unwrap();
        let (accepted, connected) = tokio::join!(listener.accept(), crate::connect(&path));
        let (_, client) = accepted.unwrap();
        let (stream, server) = connected.unwrap();
        assert_eq!((client.sid, client.pid), (me, Some(std::process::id())));
        assert_eq!((server.sid, server.pid), (me, Some(std::process::id())));

        let Inner::NamedPipe(pipe) = stream.get_ref();
        let wanted = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a pipe handle `stream` holds; out pointers outlive the call, the owner and DACL ones may be null
        let rc = unsafe {
            GetSecurityInfo(
                pipe.as_handle().as_raw_handle(),
                SE_KERNEL_OBJECT,
                wanted,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        assert_eq!(rc, 0, "{}", io::Error::from_raw_os_error(rc as i32));
        let mut text = std::ptr::null_mut();
        // SAFETY: the descriptor GetSecurityInfo gave; `text` outlives the call
        let ok = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                sd,
                SDDL_REVISION_1,
                wanted,
                &mut text,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        // SAFETY: allocated by the conversion; `sd` by GetSecurityInfo, freed once
        let sddl = unsafe {
            LocalFree(sd);
            take_local(text)
        };
        // generic rights may be kept as such or mapped to the file ones
        let full = [
            format!("O:{me}D:P(A;;GA;;;{me})"),
            format!("O:{me}D:P(A;;FA;;;{me})"),
        ];
        assert!(full.contains(&sddl), "{sddl}");
    }

    /// A name another listener holds, or a pipe someone made under it, is refused, never joined.
    #[tokio::test]
    async fn a_taken_name_is_refused() {
        let path = scratch("taken");
        let first = crate::listen(&path, false).unwrap();
        for replace in [false, true] {
            let e = crate::listen(&path, replace)
                .err()
                .expect("second listener refused");
            assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        }
        drop(first);
        crate::listen(&path, false).expect("free once the first is gone");

        // a squatter's pipe, with the default security this account could join without the first-instance flag
        let squatted = scratch("squatted");
        let name = U16CString::from_str(format!(r"\\.\pipe\{}", pipe_name(&squatted))).unwrap();
        // SAFETY: a NUL-terminated name alive for the call; default security
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE,
                2,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(
            handle,
            INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        // SAFETY: a handle CreateNamedPipeW just made, owned by nothing else
        let _squatter = unsafe { OwnedHandle::from_raw_handle(handle) };
        let e = crate::listen(&squatted, false)
            .err()
            .expect("squatted name refused");
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
    }

    /// A client that opens the pipe anonymously gives no account to read: it is dropped, and the next client is
    /// served.
    #[tokio::test]
    async fn an_anonymous_client_is_refused() {
        let path = scratch("anonymous");
        let listener = crate::listen(&path, false).unwrap();
        let server = tokio::spawn(async move {
            let (mut s, peer) = listener.accept().await.unwrap();
            let mut b = [0u8; 4];
            s.read_exact(&mut b).await.unwrap();
            (peer, b)
        });

        let name = U16CString::from_str(format!(r"\\.\pipe\{}", pipe_name(&path))).unwrap();
        // SAFETY: as in `open`, at anonymous level
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            handle,
            INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        // SAFETY: a handle CreateFileW just opened, owned by nothing else
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut anonymous = Inner::from(PipeStream::try_from(handle).unwrap()).compat();
        // the server drops it unread: the pipe ends, nothing comes back
        let mut b = [0u8; 1];
        let read = anonymous.read(&mut b).await;
        assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");

        let (mut c, _) = crate::connect(&path).await.unwrap();
        c.write_all(b"ping").await.unwrap();
        let (peer, b) = server.await.unwrap();
        assert_eq!(&b, b"ping");
        assert_eq!(peer.sid, windows_user::own_account().unwrap());
    }
}
