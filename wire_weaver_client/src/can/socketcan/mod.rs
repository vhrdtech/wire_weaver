//! SocketCAN on Linux (feature `socketcan`): a raw CAN socket bound to one network interface (`can0`, `vcan0`,
//! `slcan0`), classic and CAN FD frames.
//!
//! The interface is set up outside of this process (`ip link set can0 up type can bitrate 500000`). The socket
//! receives its own frames once the driver sent them (`CAN_RAW_RECV_OWN_MSGS`): they confirm frames in flight
//! ([InFlight]), so the next frame waits for the one before even where the controller has several transmit buffers.
//! Frames the socket's receive queue dropped (`SO_RXQ_OVFL`) and the controller's RX overflow error frames are
//! counted as lost.

mod frame;
mod links;

use std::ffi::CString;
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::io::unix::AsyncFd;
use tokio::time::Instant;
use tracing::trace;

use super::in_flight::{InFlight, TxWindow};
use super::{CanFrame, CanInterface};
use frame::{CANFD_MTU, Received};
pub(super) use links::list;

/// How long a send waits before it tries again when the interface's transmit queue is full (`ENOBUFS`), which poll
/// does not report.
const TX_QUEUE_FULL_RETRY: Duration = Duration::from_millis(1);

/// A raw CAN socket bound to one interface, see the [module docs](self).
pub struct SocketCan {
    fd: AsyncFd<OwnedFd>,
    interface: String,
    fd_frames: bool,
    window: TxWindow,
    confirm_timeout: Duration,
    /// Frames lost and not taken yet
    lost: AtomicU32,
    /// The socket's drop counter when last seen
    drops: AtomicU32,
}

impl SocketCan {
    /// Opens a socket on `interface`, which must be a CAN interface and up. CAN FD frames go through when its MTU is
    /// CAN FD's.
    ///
    /// # Errors
    ///
    /// No such interface, not a CAN interface, the interface is down, or a socket call failed.
    ///
    /// # Panics
    ///
    /// Outside of a tokio runtime with IO enabled.
    pub fn open(interface: &str, in_flight: InFlight) -> io::Result<SocketCan> {
        let ifreq = ifreq_of(interface)?;
        let name =
            CString::new(interface).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        // SAFETY: `name` is a NUL-terminated string that outlives the call.
        let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
        if index == 0 {
            let e = io::Error::last_os_error();
            return Err(io::Error::new(
                e.kind(),
                format!("no network interface {interface}: {e}"),
            ));
        }
        let flags = ioctl_ifreq(&ifreq, libc::SIOCGIFFLAGS, interface)?;
        // SAFETY: SIOCGIFFLAGS filled the flags member of the union.
        let flags = unsafe { flags.ifr_ifru.ifru_flags };
        if i32::from(flags) & libc::IFF_UP == 0 {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                format!(
                    "CAN interface {interface} is down: ip link set {interface} up type can bitrate ..."
                ),
            ));
        }
        let mtu = ioctl_ifreq(&ifreq, libc::SIOCGIFMTU, interface)?;
        // SAFETY: SIOCGIFMTU filled the mtu member of the union.
        let mtu = unsafe { mtu.ifr_ifru.ifru_mtu };
        let fd_frames = usize::try_from(mtu).is_ok_and(|mtu| mtu == CANFD_MTU);

        // SAFETY: plain socket(2), the result is checked below.
        let raw = unsafe {
            libc::socket(
                libc::PF_CAN,
                libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                libc::CAN_RAW,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a socket this function just opened and nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        if fd_frames {
            set_option(&fd, libc::SOL_CAN_RAW, libc::CAN_RAW_FD_FRAMES, 1)?;
        }
        set_option(&fd, libc::SOL_CAN_RAW, libc::CAN_RAW_RECV_OWN_MSGS, 1)?;
        let errors = i32::try_from(libc::CAN_ERR_CRTL).expect("a small mask");
        set_option(&fd, libc::SOL_CAN_RAW, libc::CAN_RAW_ERR_FILTER, errors)?;
        set_option(&fd, libc::SOL_SOCKET, libc::SO_RXQ_OVFL, 1)?;
        bind(&fd, index, interface)?;
        trace!("SocketCAN {interface}: MTU {mtu}");
        // SAFETY: an OwnedFd stays open and keeps its descriptor until the AsyncFd drops it.
        let fd = unsafe { AsyncFd::register(fd) }?;
        Ok(SocketCan {
            fd,
            interface: interface.to_owned(),
            fd_frames,
            window: TxWindow::new(in_flight),
            confirm_timeout: in_flight.timeout(),
            lost: AtomicU32::new(0),
            drops: AtomicU32::new(0),
        })
    }

    /// Whether the interface takes CAN FD frames.
    pub fn is_fd(&self) -> bool {
        self.fd_frames
    }

    /// Counts the frames the socket's queue dropped by its drop counter.
    fn count_drops(&self, drops: u32) {
        let before = self.drops.swap(drops, Ordering::Relaxed);
        let lost = drops.wrapping_sub(before);
        if lost != 0 {
            self.lost.fetch_add(lost, Ordering::Relaxed);
        }
    }
}

impl CanInterface for SocketCan {
    async fn send(&self, frame: &CanFrame) -> io::Result<()> {
        if frame.is_fd() && !self.fd_frames {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("CAN interface {} takes classic frames only", self.interface),
            ));
        }
        let (bytes, len) = frame::encode(frame)?;
        self.window.reserve().await?;
        let deadline = Instant::now() + self.confirm_timeout;
        loop {
            let mut ready = self.fd.writable().await?;
            match ready.try_io(|fd| write(fd.as_raw_fd(), &bytes[..len])) {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(e)) if e.raw_os_error() == Some(libc::ENOBUFS) => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("the transmit queue of {} stays full: {e}", self.interface),
                        ));
                    }
                    tokio::time::sleep(TX_QUEUE_FULL_RETRY).await;
                }
                Ok(Err(e)) => return Err(e),
                Err(_would_block) => {}
            }
        }
    }

    /// Cancel-safe: the only await is the readiness of the socket, a frame is read and returned without one.
    async fn receive(&self) -> io::Result<CanFrame> {
        let mut bytes = [0; CANFD_MTU];
        loop {
            let mut ready = self.fd.readable().await?;
            let Ok(message) = ready.try_io(|fd| receive(fd.as_raw_fd(), &mut bytes)) else {
                continue;
            };
            let message = message?;
            if let Some(drops) = message.drops {
                self.count_drops(drops);
            }
            if message.own {
                self.window.confirm();
                continue;
            }
            match frame::decode(&bytes[..message.len]) {
                Received::Data(frame) => return Ok(frame),
                Received::RxOverflow => {
                    self.lost.fetch_add(1, Ordering::Relaxed);
                }
                Received::Other => {}
            }
        }
    }

    fn take_rx_overflows(&self) -> u32 {
        self.lost.swap(0, Ordering::Relaxed)
    }

    fn is_fd(&self) -> bool {
        self.fd_frames
    }
}

/// An `ifreq` naming `interface`.
fn ifreq_of(interface: &str) -> io::Result<libc::ifreq> {
    // SAFETY: ifreq is plain data, all zeroes is a valid value.
    let mut ifreq: libc::ifreq = unsafe { std::mem::zeroed() };
    let name = interface.as_bytes();
    if name.len() >= ifreq.ifr_name.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("interface name {interface} is too long"),
        ));
    }
    for (to, from) in ifreq.ifr_name.iter_mut().zip(name) {
        *to = libc::c_char::from_ne_bytes([*from]);
    }
    Ok(ifreq)
}

/// Runs the interface ioctl `request` on a datagram socket of its own.
fn ioctl_ifreq(
    ifreq: &libc::ifreq,
    request: libc::c_ulong,
    interface: &str,
) -> io::Result<libc::ifreq> {
    // SAFETY: plain socket(2), the result is checked below.
    let raw = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a socket this function just opened and nothing else owns.
    let socket = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut ifreq = *ifreq;
    // SAFETY: both requests read the name and write one member of the union of the `ifreq` passed.
    let r = unsafe { libc::ioctl(socket.as_raw_fd(), request, &raw mut ifreq) };
    if r < 0 {
        let e = io::Error::last_os_error();
        return Err(io::Error::new(
            e.kind(),
            format!("interface {interface}: {e}"),
        ));
    }
    Ok(ifreq)
}

fn set_option(
    fd: &OwnedFd,
    level: libc::c_int,
    name: libc::c_int,
    value: libc::c_int,
) -> io::Result<()> {
    let len = libc::socklen_t::try_from(size_of_val(&value)).expect("4 bytes");
    // SAFETY: `value` is a c_int that outlives the call, `len` its size.
    let r =
        unsafe { libc::setsockopt(fd.as_raw_fd(), level, name, (&raw const value).cast(), len) };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn bind(fd: &OwnedFd, index: libc::c_uint, interface: &str) -> io::Result<()> {
    // SAFETY: sockaddr_can is plain data, all zeroes is a valid value.
    let mut address: libc::sockaddr_can = unsafe { std::mem::zeroed() };
    address.can_family = libc::sa_family_t::try_from(libc::AF_CAN).expect("a small family");
    address.can_ifindex =
        libc::c_int::try_from(index).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let len = libc::socklen_t::try_from(size_of::<libc::sockaddr_can>()).expect("a small struct");
    // SAFETY: `address` is a sockaddr_can that outlives the call, `len` its size.
    let r = unsafe { libc::bind(fd.as_raw_fd(), (&raw const address).cast(), len) };
    if r < 0 {
        let e = io::Error::last_os_error();
        return Err(io::Error::new(
            e.kind(),
            format!("{interface} is not a CAN interface: {e}"),
        ));
    }
    Ok(())
}

fn write(fd: RawFd, bytes: &[u8]) -> io::Result<()> {
    // SAFETY: `bytes` is valid for its length during the call.
    let written = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
    match usize::try_from(written) {
        Ok(written) if written == bytes.len() => Ok(()),
        Ok(written) => Err(io::Error::other(format!(
            "wrote {written} of a {} byte CAN frame",
            bytes.len()
        ))),
        Err(_) => Err(io::Error::last_os_error()),
    }
}

/// What one `recvmsg` read.
struct Message {
    len: usize,
    /// A frame this socket sent, confirmed by the driver
    own: bool,
    /// The socket's drop counter, when the kernel attached it
    drops: Option<u32>,
}

fn receive(fd: RawFd, bytes: &mut [u8; CANFD_MTU]) -> io::Result<Message> {
    let mut iov = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    // room for one u32 control message, aligned for cmsghdr
    let mut control = [0u64; 8];
    // SAFETY: msghdr is plain data, all zeroes is a valid value.
    let mut header: libc::msghdr = unsafe { std::mem::zeroed() };
    header.msg_iov = &raw mut iov;
    header.msg_iovlen = 1;
    header.msg_control = control.as_mut_ptr().cast();
    #[cfg_attr(
        target_env = "gnu",
        expect(clippy::useless_conversion, reason = "a socklen_t on musl")
    )]
    let control_len = size_of_val(&control).try_into().expect("64 bytes");
    header.msg_controllen = control_len;
    // SAFETY: `header` points at `iov` and `control`, which outlive the call.
    let len = unsafe { libc::recvmsg(fd, &raw mut header, 0) };
    let Ok(len) = usize::try_from(len) else {
        return Err(io::Error::last_os_error());
    };
    let mut drops = None;
    // SAFETY: the CMSG macros walk the control buffer recvmsg filled, within msg_controllen.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&raw const header);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SO_RXQ_OVFL {
                drops = Some(std::ptr::read_unaligned(
                    libc::CMSG_DATA(cmsg).cast::<u32>(),
                ));
            }
            cmsg = libc::CMSG_NXTHDR(&raw const header, cmsg);
        }
    }
    Ok(Message {
        len,
        own: header.msg_flags & libc::MSG_CONFIRM != 0,
        drops,
    })
}

#[cfg(test)]
mod tests;
