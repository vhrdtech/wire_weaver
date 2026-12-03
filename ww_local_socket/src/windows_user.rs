//! Which Windows account a process or a pipe's client runs as (SRV-71): the user SID of a token.

use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, IsValidSid, RevertToSelf, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcess, OpenProcessToken, OpenThreadToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use wire_weaver::Sid;

/// Bytes of `TokenUser` at most: a `TOKEN_USER` (16 B on 64-bit) and the longest SID (68 B).
const TOKEN_USER_LEN_MAX: usize = 128;

/// The Windows account this process runs as: the user SID of its token, the one account
/// [PeerPolicy::SameUser](crate::PeerPolicy::SameUser) takes, as `geteuid` gives the user on Unix.
///
/// # Errors
///
/// The OS error when the process's token can't be opened or read.
pub fn own_account() -> io::Result<Sid> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo-handle of this process; `token` outlives the call
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    of_token(&Handle(token))
}

/// The account process `pid` runs as.
pub(crate) fn of_process(pid: u32) -> io::Result<Sid> {
    // SAFETY: no pointers; a null result is checked
    let process = Handle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
    if process.0.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a process handle `process` holds; `token` outlives the call
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    of_token(&Handle(token))
}

/// The account of the client of the server end `pipe`, from the token the pipe gives this server: bound to the
/// connection, unlike the client's process id, which is reused once that process is gone. A client that opened the
/// pipe anonymously has no token to read and is an error.
pub(crate) fn of_pipe_client(pipe: BorrowedHandle<'_>) -> io::Result<Sid> {
    // SAFETY: a pipe handle the caller holds for the call. The thread takes the client's token here and gives it up
    // below, with nothing between that could run anything else on it.
    if unsafe { ImpersonateNamedPipeClient(pipe.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut token: HANDLE = std::ptr::null_mut();
    // OpenAsSelf: checked against this process's token, since a client's identification-level token can't open
    // itself
    // SAFETY: the pseudo-handle of this thread; `token` outlives the call
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
    let open_error = io::Error::last_os_error();
    // SAFETY: no arguments; undoes the impersonation above
    if unsafe { RevertToSelf() } == 0 {
        // this thread would go on as the client: whatever ran on it next would run with the client's rights
        std::process::abort();
    }
    if opened == 0 {
        return Err(open_error);
    }
    of_token(&Handle(token))
}

/// The user SID of `token`.
fn of_token(token: &Handle) -> io::Result<Sid> {
    // u64 words: TOKEN_USER holds a pointer, the buffer must be aligned for it
    let mut buf = [0u64; TOKEN_USER_LEN_MAX / 8];
    let mut len = 0u32;
    let size = u32::try_from(size_of_val(&buf)).expect("TOKEN_USER_LEN_MAX fits a u32");
    // SAFETY: `buf` is `size` bytes, writable and aligned for TOKEN_USER; `len` outlives the call
    if unsafe { GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), size, &mut len) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetTokenInformation wrote a TOKEN_USER at the start of `buf`; its SID points into `buf`, which lives
    // until the bytes are copied into a Sid below
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: a SID pointer Windows gave, checked valid before its length is read
    let len = unsafe {
        if IsValidSid(sid) == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the token's user SID is not valid",
            ));
        }
        GetLengthSid(sid) as usize
    };
    // SAFETY: a valid SID of `len` bytes inside `buf`
    let bytes = unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), len) };
    Sid::from_bytes(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// A handle this module opened, closed on drop.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a handle this module opened and nobody else closes
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_account_is_the_account_of_this_process() {
        let me = own_account().unwrap();
        assert_eq!(of_process(std::process::id()).unwrap(), me);
        // a person's or a service's account, never the null SID
        assert_ne!(me.sub_authorities().len(), 0, "{me}");
    }
}
