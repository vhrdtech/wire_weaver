//! SocketCAN on Linux (feature `socketcan`): a raw CAN socket bound to one network interface (`can0`, `vcan0`,
//! `slcan0`), classic and CAN FD frames.
//!
//! The interface is set up outside of this process (`ip link set can0 up type can bitrate 500000`). The socket
//! receives its own frames once the driver sent them (`CAN_RAW_RECV_OWN_MSGS`): they confirm frames in flight
//! ([InFlight]), so the next frame waits for the one before even where the controller has several transmit buffers.
//! Frames the socket's receive queue dropped (`SO_RXQ_OVFL`) and the controller's RX overflow error frames are
//! counted as lost.
//!
//! [CanInterface::set_bit_rates] switches a CAN controller over rtnetlink, which needs the `CAP_NET_ADMIN` capability:
//! it takes the interface down, for other programs on it too, and up again with the new bit rates. Those stay when the
//! program ends, as if `ip link` had set them. The socket stays bound over that.
//!
//! [CanInterface::take_back] restarts the controller the same way, with the bit rates it runs at, and needs the same
//! capability: the kernel has no call that takes one frame out of a controller. A `vcan` has nothing to take back.

mod frame;
mod links;

use std::ffi::CString;
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::unix::AsyncFd;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{debug, trace};

use super::in_flight::{InFlight, TxWindow};
use super::{BusBitRates, CanFrame, CanInterface, TakeBack};
use frame::{CANFD_MTU, Received};
use links::NotSwitched;
pub(super) use links::list;

/// How long a send waits before it tries again when the interface's transmit queue is full (`ENOBUFS`), which poll
/// does not report.
const TX_QUEUE_FULL_RETRY: Duration = Duration::from_millis(1);

/// A raw CAN socket bound to one interface, see the [module docs](self).
pub struct SocketCan {
    fd: AsyncFd<OwnedFd>,
    interface: String,
    index: libc::c_uint,
    fd_frames: bool,
    link: Arc<Link>,
    /// The controller's bit rates, `None` when it has none to set
    rates: Option<Arc<Rates>>,
    confirm_timeout: Duration,
    /// Frames lost and not taken yet
    lost: AtomicU32,
    /// The socket's drop counter when last seen
    drops: AtomicU32,
}

/// What a switch of the bit rates changes for frames on their way.
struct Link {
    window: TxWindow<CanFrame>,
    /// Counts up when a switch starts and when it ends: odd while this program has the interface down
    switches: AtomicU32,
    /// A switch left the interface down. The socket tells that only once, and a receive during the switch may have
    /// taken it for the switch's own
    stays_down: watch::Sender<bool>,
}

impl Link {
    fn new(in_flight: InFlight) -> Self {
        Link {
            window: TxWindow::new(in_flight),
            switches: AtomicU32::new(0),
            stays_down: watch::Sender::new(false),
        }
    }

    fn switches(&self) -> u32 {
        self.switches.load(Ordering::SeqCst)
    }

    /// Whether this program had the interface down after `before`, the count read before a socket call.
    fn was_switched(&self, before: u32) -> bool {
        before % 2 == 1 || self.switches() != before
    }

    /// Waits until a switch leaves the interface down, at once when one did. Cancel-safe.
    async fn stays_down(&self) -> io::Error {
        let mut stays_down = self.stays_down.subscribe();
        let told = stays_down.wait_for(|down| *down).await.map(|_down| ());
        told.expect("`self` holds the sender");
        io::Error::new(
            io::ErrorKind::NetworkDown,
            "the CAN interface refused its new and its old bit rates and stays down",
        )
    }

    /// Settles what a switch did to frames on their way and to `socket`, before it counts as over.
    fn settle(&self, switched: Result<(), NotSwitched>, socket: &OwnedFd) -> io::Result<()> {
        let (result, stays_down) = match switched {
            // frames in flight are still confirmed
            Err(NotSwitched::Untouched(e)) => return Err(e),
            Ok(()) => (Ok(()), false),
            Err(NotSwitched::Back(e)) => (Err(e), false),
            Err(NotSwitched::Down(e)) => (Err(e), true),
        };
        self.stays_down.send_replace(stays_down);
        // the interface went down: no frame in flight comes back
        self.window.clear();
        if stays_down {
            return result;
        }
        // up again: the error of having been down waits on the socket for its next call
        let pending = take_error(socket);
        result?;
        pending.map(|_down| ())
    }
}

/// A switch in progress, in [Link::switches].
struct Switching<'a>(&'a Link);

impl<'a> Switching<'a> {
    fn start(link: &'a Link) -> Self {
        link.switches.fetch_add(1, Ordering::SeqCst);
        Switching(link)
    }
}

impl Drop for Switching<'_> {
    fn drop(&mut self) {
        self.0.switches.fetch_add(1, Ordering::SeqCst);
    }
}

/// The bit rates of a controller that can switch them.
struct Rates {
    index: libc::c_uint,
    /// As the interface was found: its sample points come back with its bit rates
    found: links::Setup,
    /// As it runs now, held over a switch
    now: Mutex<links::Setup>,
}

impl Rates {
    /// The bit rates of the interface `index`; `None` when it can't switch them or the kernel doesn't tell.
    fn of(index: libc::c_uint, interface: &str, fd_frames: bool) -> Option<Arc<Rates>> {
        let found = links::setup(index).unwrap_or_else(|e| {
            debug!("SocketCAN {interface}: its bit rates can't be read: {e}");
            None
        });
        let found = found.filter(|setup| setup.rates.data.is_some() == fd_frames)?;
        Some(Arc::new(Rates {
            index,
            now: Mutex::new(found.clone()),
            found,
        }))
    }

    /// Switches the controller; `socket` is the one bound to it. Blocks until the interface is up again.
    fn switch(&self, to: BusBitRates, link: &Link, socket: &OwnedFd) -> io::Result<()> {
        let setup = if to == self.found.rates {
            self.found.clone()
        } else {
            links::Setup::new(to)
        };
        self.restart(Some(setup), link, socket)
    }

    /// Takes the controller down and up again with `setup`, or as it runs now.
    fn restart(
        &self,
        setup: Option<links::Setup>,
        link: &Link,
        socket: &OwnedFd,
    ) -> io::Result<()> {
        let mut now = self.now.lock().expect("not poisoned");
        let setup = setup.unwrap_or_else(|| now.clone());
        let switching = Switching::start(link);
        let switched = links::switch(self.index, &now, &setup);
        let took = switched.is_ok();
        let settled = link.settle(switched, socket);
        drop(switching);
        if took {
            *now = setup;
        }
        settled
    }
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
        let index = index_of(interface)?;
        if !is_up(interface)? {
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
            index,
            fd_frames,
            link: Arc::new(Link::new(in_flight)),
            rates: Rates::of(index, interface, fd_frames),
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

    /// The bit rates, when they can switch to `rates`.
    fn switchable(&self, rates: BusBitRates) -> io::Result<Arc<Rates>> {
        let Some(switchable) = &self.rates else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "CAN interface {} has no bit rates to switch",
                    self.interface
                ),
            ));
        };
        if rates.data.is_some() != self.fd_frames {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "CAN interface {} keeps its format: a data bit rate on CAN FD only",
                    self.interface
                ),
            ));
        }
        Ok(switchable.clone())
    }

    /// Runs a call to rtnetlink, which waits for the controller's driver, off the async threads. It runs to its end
    /// even when this future is dropped.
    async fn change(
        &self,
        change: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> io::Result<()> {
        let done = tokio::task::spawn_blocking(change).await;
        done.map_err(io::Error::other)?.map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "CAN interface {} did not restart its controller: {e}",
                    self.interface
                ),
            )
        })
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
        self.link.window.reserve(*frame).await?;
        let mut deadline = Instant::now() + self.confirm_timeout;
        loop {
            let switches = self.link.switches();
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
                Ok(Err(e)) if went_down(&e) && self.link.was_switched(switches) => {
                    // the end of the switch frees every place, unless this one was taken only then
                    self.link.window.confirm(|sent| sent == frame);
                    self.link.window.reserve(*frame).await?;
                    deadline = Instant::now() + self.confirm_timeout;
                }
                Ok(Err(e)) => return Err(e),
                Err(_would_block) => {}
            }
        }
    }

    /// Cancel-safe: the only await is the readiness of the socket or the end of the link, a frame is read and returned
    /// without one.
    async fn receive(&self) -> io::Result<CanFrame> {
        let mut bytes = [0; CANFD_MTU];
        loop {
            let mut ready = tokio::select! {
                biased;
                e = self.link.stays_down() => return Err(e),
                ready = self.fd.readable() => ready?,
            };
            let switches = self.link.switches();
            let Ok(message) = ready.try_io(|fd| receive(fd.as_raw_fd(), &mut bytes)) else {
                continue;
            };
            let message = match message {
                Err(e) if went_down(&e) && self.link.was_switched(switches) => continue,
                message => message?,
            };
            if let Some(drops) = message.drops {
                self.count_drops(drops);
            }
            let received = frame::decode(&bytes[..message.len]);
            if message.own {
                if let Received::Data(own) = received {
                    self.link.window.confirm(|sent| is_same(sent, &own));
                }
                continue;
            }
            match received {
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

    fn bit_rates(&self) -> Option<BusBitRates> {
        self.rates.as_ref().map(|rates| rates.found.rates)
    }

    /// Takes the interface down and up again with `rates`; frames in flight are lost. A controller that refuses them is
    /// up at its old bit rates again; one that refuses those too stays down, and the bus closes.
    async fn set_bit_rates(&self, rates: BusBitRates) -> io::Result<()> {
        let switchable = self.switchable(rates)?;
        let link = self.link.clone();
        let socket = self.fd.get_ref().try_clone()?;
        self.change(move || switchable.switch(rates, &link, &socket))
            .await
    }

    /// Asks the kernel whether this program may change the interface.
    async fn check_bit_rates(&self, rates: BusBitRates) -> io::Result<()> {
        let index = self.switchable(rates)?.index;
        self.change(move || links::may_change(index)).await
    }

    async fn settled(&self) -> io::Result<()> {
        self.link.window.settled().await;
        Ok(())
    }

    /// Takes the interface down and up again: the driver drops the frames that wait in the controller. It did so too when
    /// the interface is down or gone.
    async fn take_back(&self) -> io::Result<TakeBack> {
        let Some(rates) = self.rates.clone() else {
            // `check_take_back` let only a `vcan` pass, where no frame waits: whether this one was written is unknown
            self.link.window.clear();
            return Ok(TakeBack::Dropped);
        };
        let link = self.link.clone();
        let socket = self.fd.get_ref().try_clone()?;
        let interface = self.interface.clone();
        self.change(move || match rates.restart(None, &link, &socket) {
            Err(e) if is_stopped(rates.index, &interface) => {
                debug!("SocketCAN {interface}: not restarted, it is down: {e}");
                link.window.clear();
                Ok(())
            }
            restarted => restarted,
        })
        .await?;
        Ok(TakeBack::Dropped)
    }

    /// Asks the kernel whether this program may restart the controller, if the interface has one.
    async fn check_take_back(&self) -> io::Result<()> {
        let (index, interface) = (self.index, self.interface.clone());
        let has_rates = self.rates.is_some();
        self.change(move || {
            if has_rates {
                return links::may_change(index).map_err(|e| {
                    let why = format!("a channel of several takes frames back by a restart: {e}");
                    io::Error::new(e.kind(), why)
                });
            }
            if links::is_virtual(index)? {
                return Ok(());
            }
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{interface} doesn't tell its bit rates, so it can't be restarted"),
            ))
        })
        .await
    }
}

/// Whether `own`, a frame this socket sent and got back, is `sent`. The kernel sets flags of a CAN FD frame itself.
fn is_same(sent: &CanFrame, own: &CanFrame) -> bool {
    (sent.id, sent.extended, sent.data()) == (own.id, own.extended, own.data())
}

fn index_of(interface: &str) -> io::Result<libc::c_uint> {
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
    Ok(index)
}

fn is_up(interface: &str) -> io::Result<bool> {
    let flags = ioctl_ifreq(&ifreq_of(interface)?, libc::SIOCGIFFLAGS, interface)?;
    // SAFETY: SIOCGIFFLAGS filled the flags member of the union.
    let flags = unsafe { flags.ifr_ifru.ifru_flags };
    Ok(i32::from(flags) & libc::IFF_UP != 0)
}

/// Whether the interface that was opened as `index` is down or gone, so its driver holds no frame.
fn is_stopped(index: libc::c_uint, interface: &str) -> bool {
    index_of(interface).map_or(true, |now| now != index) || matches!(is_up(interface), Ok(false))
}

/// The kernel took the interface down.
fn went_down(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ENETDOWN)
}

/// Takes the error that waits on the socket, `None` when there is none.
fn take_error(fd: &OwnedFd) -> io::Result<Option<io::Error>> {
    let mut error: libc::c_int = 0;
    let mut len = libc::socklen_t::try_from(size_of_val(&error)).expect("4 bytes");
    // SAFETY: `error` is a c_int that outlives the call, `len` its size.
    let r = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_ERROR,
            (&raw mut error).cast(),
            &raw mut len,
        )
    };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((error != 0).then(|| io::Error::from_raw_os_error(error)))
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
    // the request is an int on musl, an unsigned long on glibc
    // SAFETY: both requests read the name and write one member of the union of the `ifreq` passed.
    let r = unsafe { libc::ioctl(socket.as_raw_fd(), request as libc::Ioctl, &raw mut ifreq) };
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
    fd: &impl AsRawFd,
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
