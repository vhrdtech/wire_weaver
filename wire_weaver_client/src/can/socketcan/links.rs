//! The CAN interfaces of this PC over rtnetlink, as `ip -details link` shows and sets them: their state and bit rates
//! (`RTM_GETLINK`, needs no privileges), and other bit rates for one (`RTM_NEWLINK`, needs `CAP_NET_ADMIN`). Opens no
//! CAN socket.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};

use ww_si::Fixed;

use super::super::adapters::{AdapterRate, AdapterState, CanAdapter};
use super::super::{BitRate, BusBitRates};
use super::frame::CANFD_MTU;

/// One read of the answer: the kernel fills at most 32 KiB per read of a dump.
const READ_LEN_MAX: usize = 64 * 1024;
/// Reads of one dump at most.
const READS_MAX: usize = 1024;
/// `sizeof(struct nlmsghdr)`
const HEADER_LEN: usize = 16;
/// `sizeof(struct ifinfomsg)`
const INFO_LEN: usize = 16;
/// Messages and attributes start at multiples of this.
const ALIGN: usize = 4;
/// The flags of an attribute's type: nested, network byte order.
const ATTRIBUTE_TYPE: u16 = 0x3FFF;
/// `sizeof(struct rtattr)`
const ATTRIBUTE_HEADER_LEN: usize = 4;
/// `sizeof(struct nlmsgerr)`: the error and the header of the request. The kernel's text follows it.
const ACK_LEN: usize = 4 + HEADER_LEN;
/// `NLMSGERR_ATTR_MSG`: the kernel's text about an error
const ACK_TEXT: u16 = 1;

// `linux/can/netlink.h`
const IFLA_CAN_BITTIMING: u16 = 1;
const IFLA_CAN_STATE: u16 = 4;
const IFLA_CAN_CTRLMODE: u16 = 5;
const IFLA_CAN_DATA_BITTIMING: u16 = 9;
const CAN_CTRLMODE_FD: u32 = 0x20;
/// `sizeof(struct can_bittiming)`: eight `u32`, the bit rate first
const TIMING_LEN: usize = 32;
/// Where a `struct can_bittiming` holds its time quantum, in ns
const TIMING_TQ: std::ops::Range<usize> = 8..12;

/// `IFF_UP` as `struct ifinfomsg` holds it
const IFF_UP: u32 = libc::IFF_UP.cast_unsigned();

/// The driver kind of a CAN controller, the only one with bit rates to set.
const CONTROLLER: &str = "can";
/// The driver kind of an interface without a bus: it sends every frame at once.
const VIRTUAL: &str = "vcan";

/// The CAN interfaces of this PC, sorted by name.
pub(crate) fn list() -> io::Result<Vec<CanAdapter>> {
    let mut links = dump()?;
    links.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(links.iter().map(Link::adapter).collect())
}

/// The bit rates of the controller `index` with the timing it runs at. `None` when it has none to set: a virtual
/// interface, or one whose driver doesn't tell.
pub(super) fn setup(index: u32) -> io::Result<Option<Setup>> {
    let link = dump()?.into_iter().find(|link| link.index == index);
    Ok(link
        .filter(|link| link.kind == CONTROLLER)
        .and_then(|link| link.setup))
}

/// Whether the interface `index` is a `vcan`, on which no frame ever waits.
pub(super) fn is_virtual(index: u32) -> io::Result<bool> {
    let mut links = dump()?.into_iter();
    Ok(links.any(|link| link.index == index && link.kind == VIRTUAL))
}

/// Whether this process may change the interface `index`: asks the kernel for a change of nothing, which it refuses
/// without `CAP_NET_ADMIN` as it refuses any other.
pub(super) fn may_change(index: u32) -> io::Result<()> {
    change(&mut open()?, &new_link(index, 0, 0, &[]))
}

/// Why a controller did not switch, and where that leaves it.
#[derive(Debug)]
pub(super) enum NotSwitched {
    /// It never went down
    Untouched(io::Error),
    /// It went down and is up at its old timing again
    Back(io::Error),
    /// It took neither timing and stays down
    Down(io::Error),
}

/// Takes the controller `index` down, sets `to` and brings it up again. When it refuses, it is up at `from` again, the
/// timing it ran at before, unless it refuses that too.
pub(super) fn switch(index: u32, from: &Setup, to: &Setup) -> Result<(), NotSwitched> {
    let mut socket = open().map_err(NotSwitched::Untouched)?;
    switch_with(index, from, to, |request| change(&mut socket, request))
}

/// [switch] with `change` for the kernel's answer to each request.
fn switch_with(
    index: u32,
    from: &Setup,
    to: &Setup,
    mut change: impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<(), NotSwitched> {
    // the kernel changes a timing only while the link is down
    change(&new_link(index, 0, IFF_UP, &[])).map_err(NotSwitched::Untouched)?;
    let Err(refused) = change(&up_with(index, to)) else {
        return Ok(());
    };
    match change(&up_with(index, from)) {
        Ok(()) => Err(NotSwitched::Back(refused)),
        Err(e) => Err(NotSwitched::Down(io::Error::new(
            refused.kind(),
            format!("{refused}, and it stays down: {e}"),
        ))),
    }
}

/// The bit rates of a controller and the timing that makes them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Setup {
    pub(super) rates: BusBitRates,
    /// `struct can_bittiming`
    nominal: [u8; TIMING_LEN],
    data: Option<[u8; TIMING_LEN]>,
}

impl Setup {
    /// `rates` with the sample points the kernel chooses, as `ip link set can0 type can bitrate ..` sets them.
    pub(super) fn new(rates: BusBitRates) -> Setup {
        let timing = |rate: BitRate| {
            let mut timing = [0; TIMING_LEN];
            timing[..4].copy_from_slice(&rate.get().to_ne_bytes());
            timing
        };
        Setup {
            rates,
            nominal: timing(rates.nominal),
            data: rates.data.map(timing),
        }
    }

    /// The attributes of `IFLA_LINKINFO` that set it.
    fn link_info(&self) -> Vec<u8> {
        let mut can = attribute_of(IFLA_CAN_BITTIMING, &to_set(self.nominal));
        if let Some(data) = self.data {
            // mask and flags: the kernel takes a data timing only together with the FD mode
            let mode = [CAN_CTRLMODE_FD.to_ne_bytes(), CAN_CTRLMODE_FD.to_ne_bytes()].concat();
            can.extend(attribute_of(IFLA_CAN_CTRLMODE, &mode));
            can.extend(attribute_of(IFLA_CAN_DATA_BITTIMING, &to_set(data)));
        }
        let mut info = attribute_of(libc::IFLA_INFO_KIND, CONTROLLER.as_bytes());
        info.extend(attribute_of(libc::IFLA_INFO_DATA, &can));
        info
    }
}

/// A timing the kernel told, as it takes it back: by its time quanta or by its bit rate, never both.
fn to_set(mut timing: [u8; TIMING_LEN]) -> [u8; TIMING_LEN] {
    if timing[TIMING_TQ] != [0; 4] {
        timing[..4].fill(0);
    }
    timing
}

/// A network interface of type CAN.
#[derive(Debug, PartialEq, Eq)]
struct Link {
    index: u32,
    name: String,
    up: bool,
    /// The driver kind: `can` for a controller, `vcan`, `slcan`; empty when it has none
    kind: String,
    /// `enum can_state`
    state: Option<u32>,
    setup: Option<Setup>,
}

impl Link {
    fn rates(&self) -> Option<BusBitRates> {
        self.setup.as_ref().map(|setup| setup.rates)
    }

    fn adapter(&self) -> CanAdapter {
        let name = &self.name;
        let state = if !self.up {
            let setup = match (self.kind.as_str(), self.rates()) {
                (CONTROLLER, None) => " type can bitrate 500000",
                _ => "",
            };
            AdapterState::Blocked(format!("down, set it up: ip link set {name} up{setup}"))
        } else {
            let state = match self.state {
                Some(0) => "up, error active",
                Some(1) => "up, error warning",
                Some(2) => "up, error passive",
                Some(3) => "up, bus off",
                Some(4) => "up, stopped",
                Some(5) => "up, sleeping",
                _ => "up",
            };
            AdapterState::Opens(state.to_owned())
        };
        let product = match self.kind.as_str() {
            "" | CONTROLLER => "SocketCAN interface".to_owned(),
            kind => format!("SocketCAN interface ({kind})"),
        };
        CanAdapter::new(name.as_str(), AdapterRate::OfInterface(self.rates()), state)
            .product(product)
    }
}

/// An rtnetlink socket.
fn open() -> io::Result<File> {
    // SAFETY: plain socket(2), the result is checked below.
    let raw = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            // the kernel queues an answer before the write of the request returns: a read never has to wait
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_ROUTE,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a socket this function just opened and nothing else owns.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(raw) }))
}

/// Asks the kernel for every link and keeps the CAN ones.
fn dump() -> io::Result<Vec<Link>> {
    let mut socket = open()?;
    socket.write_all(&request())?;
    let mut links = vec![];
    let mut buf = vec![0; READ_LEN_MAX];
    for _ in 0..READS_MAX {
        let len = socket.read(&mut buf)?;
        if parse(buf.get(..len).unwrap_or_default(), &mut links)? {
            return Ok(links);
        }
    }
    Err(malformed("an endless list of network interfaces"))
}

/// Sends an `RTM_NEWLINK` request and reads whether the kernel did it.
fn change(socket: &mut File, request: &[u8]) -> io::Result<()> {
    // the kernel's own text about an error, without a copy of the request before it. A kernel older than these options
    // gives the error's number alone.
    for option in [libc::NETLINK_CAP_ACK, libc::NETLINK_EXT_ACK] {
        let _older_kernel = super::set_option(socket, libc::SOL_NETLINK, option, 1);
    }
    socket.write_all(request)?;
    let mut buf = vec![0; READ_LEN_MAX];
    let len = socket.read(&mut buf)?;
    acknowledged(buf.get(..len).unwrap_or_default())
}

/// The answer to a request with `NLM_F_ACK`.
fn acknowledged(answer: &[u8]) -> io::Result<()> {
    if u16_at(answer, 4).map(i32::from) != Some(libc::NLMSG_ERROR) {
        return Err(malformed("no answer to a change of an interface"));
    }
    let body = answer.get(HEADER_LEN..).unwrap_or_default();
    let errno = i32_at(body, 0).ok_or_else(|| malformed("an answer is cut short"))?;
    if errno == 0 {
        return Ok(());
    }
    let error = io::Error::from_raw_os_error(errno.saturating_neg());
    if error.raw_os_error() == Some(libc::EPERM) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "changing a network interface needs the CAP_NET_ADMIN capability: run the program as root, or give it the \
             capability with `setcap cap_net_admin+ep PROGRAM`",
        ));
    }
    let has_text =
        u16_at(answer, 6).is_some_and(|flags| i32::from(flags) & libc::NLM_F_ACK_TLVS != 0);
    let why = body
        .get(ACK_LEN..)
        .filter(|_| has_text)
        .and_then(|attributes| attribute(attributes, ACK_TEXT))
        .map(text);
    Err(match why {
        Some(why) => io::Error::new(error.kind(), format!("{why}: {error}")),
        None => error,
    })
}

/// `RTM_NEWLINK` that brings the controller `index` up with `setup`.
fn up_with(index: u32, setup: &Setup) -> Vec<u8> {
    let info = attribute_of(libc::IFLA_LINKINFO, &setup.link_info());
    new_link(index, IFF_UP, IFF_UP, &info)
}

/// An acknowledged `RTM_NEWLINK` for the existing link `index`: sets the flags in `mask` to `flags`, and `attributes`.
fn new_link(index: u32, flags: u32, mask: u32, attributes: &[u8]) -> Vec<u8> {
    let len = HEADER_LEN + INFO_LEN + attributes.len();
    let header_flags = u16::try_from(libc::NLM_F_REQUEST | libc::NLM_F_ACK).expect("16-bit flags");
    let mut request = Vec::with_capacity(len);
    request.extend(u32::try_from(len).expect("a short request").to_ne_bytes());
    request.extend(libc::RTM_NEWLINK.to_ne_bytes());
    request.extend(header_flags.to_ne_bytes());
    // sequence number and port: one request per answer, to the kernel
    request.extend([0; 8]);
    // family and type: any
    request.extend([0; 4]);
    request.extend(index.to_ne_bytes());
    request.extend(flags.to_ne_bytes());
    request.extend(mask.to_ne_bytes());
    request.extend(attributes);
    request
}

/// An attribute with its padding.
fn attribute_of(kind: u16, payload: &[u8]) -> Vec<u8> {
    let len = u16::try_from(ATTRIBUTE_HEADER_LEN + payload.len()).expect("a short attribute");
    let mut attribute = [len.to_ne_bytes(), kind.to_ne_bytes()].concat();
    attribute.extend(payload);
    attribute.resize(attribute.len().next_multiple_of(ALIGN), 0);
    attribute
}

fn malformed(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("rtnetlink: {what}"))
}

/// `RTM_GETLINK` for every interface.
fn request() -> [u8; HEADER_LEN + INFO_LEN] {
    let mut request = [0; HEADER_LEN + INFO_LEN];
    let flags = u16::try_from(libc::NLM_F_REQUEST | libc::NLM_F_DUMP).expect("16-bit flags");
    let len = u32::try_from(request.len()).expect("32 bytes");
    request[..4].copy_from_slice(&len.to_ne_bytes());
    request[4..6].copy_from_slice(&libc::RTM_GETLINK.to_ne_bytes());
    request[6..8].copy_from_slice(&flags.to_ne_bytes());
    request
}

/// Adds the CAN links of the messages in `buf`; true once the dump is complete.
fn parse(mut buf: &[u8], links: &mut Vec<Link>) -> io::Result<bool> {
    while !buf.is_empty() {
        let len = u32_at(buf, 0).and_then(|len| usize::try_from(len).ok());
        let message = len
            .filter(|len| *len >= HEADER_LEN)
            .and_then(|len| buf.get(..len))
            .ok_or_else(|| malformed("a message is cut short"))?;
        let kind = u16_at(message, 4).unwrap_or_default();
        let body = message.get(HEADER_LEN..).unwrap_or_default();
        if i32::from(kind) == libc::NLMSG_DONE {
            return Ok(true);
        }
        if i32::from(kind) == libc::NLMSG_ERROR {
            let errno = i32_at(body, 0).unwrap_or_default();
            return Err(io::Error::from_raw_os_error(errno.saturating_neg()));
        }
        if kind == libc::RTM_NEWLINK {
            links.extend(link(body));
        }
        buf = buf
            .get(message.len().next_multiple_of(ALIGN)..)
            .unwrap_or_default();
    }
    Ok(false)
}

/// The CAN link of an `RTM_NEWLINK` message, `None` for a link of another type.
fn link(body: &[u8]) -> Option<Link> {
    if u16_at(body, 2)? != libc::ARPHRD_CAN {
        return None;
    }
    let index = u32_at(body, 4)?;
    let up = u32_at(body, 8)? & IFF_UP != 0;
    let attributes = body.get(INFO_LEN..)?;
    let name = text(attribute(attributes, libc::IFLA_IFNAME)?);
    let fd = attribute(attributes, libc::IFLA_MTU)
        .and_then(|mtu| u32_at(mtu, 0))
        .and_then(|mtu| usize::try_from(mtu).ok())
        == Some(CANFD_MTU);
    let info = attribute(attributes, libc::IFLA_LINKINFO).unwrap_or_default();
    let can = attribute(info, libc::IFLA_INFO_DATA).unwrap_or_default();
    let timing = |kind| attribute(can, kind)?.first_chunk::<TIMING_LEN>().copied();
    let data = timing(IFLA_CAN_DATA_BITTIMING)
        .filter(|_| fd)
        .and_then(|timing| Some((bit_rate(&timing)?, timing)));
    Some(Link {
        index,
        name,
        up,
        kind: attribute(info, libc::IFLA_INFO_KIND)
            .map(text)
            .unwrap_or_default(),
        state: attribute(can, IFLA_CAN_STATE).and_then(|state| u32_at(state, 0)),
        setup: timing(IFLA_CAN_BITTIMING).and_then(|nominal| {
            Some(Setup {
                rates: BusBitRates {
                    nominal: bit_rate(&nominal)?,
                    data: data.map(|(rate, _)| rate),
                },
                nominal,
                data: data.map(|(_, timing)| timing),
            })
        }),
    })
}

/// The bit rate a `struct can_bittiming` starts with, `None` when it isn't set.
fn bit_rate(timing: &[u8]) -> Option<BitRate> {
    u32_at(timing, 0).filter(|rate| *rate != 0).map(Fixed::new)
}

/// The payload of the first attribute of type `kind`.
fn attribute(mut attributes: &[u8], kind: u16) -> Option<&[u8]> {
    loop {
        let len = usize::from(u16_at(attributes, 0)?);
        let payload = attributes.get(ATTRIBUTE_HEADER_LEN..len)?;
        if u16_at(attributes, 2)? & ATTRIBUTE_TYPE == kind {
            return Some(payload);
        }
        attributes = attributes.get(len.next_multiple_of(ALIGN)..)?;
    }
}

/// A NUL-terminated string.
fn text(bytes: &[u8]) -> String {
    let text = bytes.split(|b| *b == 0).next().unwrap_or_default();
    String::from_utf8_lossy(text).into_owned()
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(u16::from_ne_bytes(*bytes))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(u32::from_ne_bytes(*bytes))
}

fn i32_at(bytes: &[u8], at: usize) -> Option<i32> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(i32::from_ne_bytes(*bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASSIC_MTU: u32 = 16;
    const FD_MTU: u32 = 72;

    fn attr(kind: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = u16::try_from(payload.len() + 4)
            .unwrap()
            .to_ne_bytes()
            .to_vec();
        bytes.extend(kind.to_ne_bytes());
        bytes.extend(payload);
        bytes.resize(bytes.len().next_multiple_of(ALIGN), 0);
        bytes
    }

    fn message(kind: u16, body: &[u8]) -> Vec<u8> {
        let mut bytes = u32::try_from(body.len() + HEADER_LEN)
            .unwrap()
            .to_ne_bytes()
            .to_vec();
        bytes.extend(kind.to_ne_bytes());
        bytes.resize(HEADER_LEN, 0);
        bytes.extend(body);
        bytes.resize(bytes.len().next_multiple_of(ALIGN), 0);
        bytes
    }

    /// `struct ifinfomsg` and the attributes every link has.
    fn new_link(hardware: u16, name: &str, up: bool, mtu: u32, info: &[u8]) -> Vec<u8> {
        let mut body = vec![0; INFO_LEN];
        body[2..4].copy_from_slice(&hardware.to_ne_bytes());
        body[8..12].copy_from_slice(&i32::from(up).to_ne_bytes());
        body.extend(attr(libc::IFLA_IFNAME, format!("{name}\0").as_bytes()));
        body.extend(attr(libc::IFLA_MTU, &mtu.to_ne_bytes()));
        // nested, as newer kernels mark it
        body.extend(attr(libc::IFLA_LINKINFO | 0x8000, info));
        message(libc::RTM_NEWLINK, &body)
    }

    /// The link info of a controller with `rates` in `state`.
    fn controller(rates: [u32; 2], state: u32) -> Vec<u8> {
        let timing = |rate: u32| {
            let mut timing = [0; 32];
            timing[..4].copy_from_slice(&rate.to_ne_bytes());
            timing
        };
        let mut data = attr(IFLA_CAN_BITTIMING, &timing(rates[0]));
        data.extend(attr(IFLA_CAN_STATE, &state.to_ne_bytes()));
        data.extend(attr(IFLA_CAN_DATA_BITTIMING, &timing(rates[1])));
        let mut info = attr(libc::IFLA_INFO_KIND, b"can\0");
        info.extend(attr(libc::IFLA_INFO_DATA, &data));
        info
    }

    fn rates(nominal: u32, data: Option<u32>) -> AdapterRate {
        AdapterRate::OfInterface(Some(BusBitRates {
            nominal: Fixed::new(nominal),
            data: data.map(Fixed::new),
        }))
    }

    /// The adapters of a dump of one read.
    fn listed(messages: &[Vec<u8>]) -> Vec<CanAdapter> {
        let mut links = vec![];
        let mut bytes = messages.concat();
        bytes.extend(message(u16::try_from(libc::NLMSG_DONE).unwrap(), &[0; 4]));
        assert!(parse(&bytes, &mut links).unwrap(), "the dump is complete");
        links.iter().map(Link::adapter).collect()
    }

    #[test]
    fn can_links_with_state_and_bit_rates() {
        let vcan = attr(libc::IFLA_INFO_KIND, b"vcan\0");
        let found = listed(&[
            new_link(1, "eth0", true, 1500, &[]),
            new_link(
                libc::ARPHRD_CAN,
                "can0",
                true,
                CLASSIC_MTU,
                &controller([500_000, 0], 0),
            ),
            new_link(
                libc::ARPHRD_CAN,
                "can1",
                true,
                FD_MTU,
                &controller([1_000_000, 5_000_000], 3),
            ),
            new_link(libc::ARPHRD_CAN, "vcan0", true, FD_MTU, &vcan),
        ]);
        let up = |state: &str| AdapterState::Opens(state.into());
        assert_eq!(
            found,
            [
                CanAdapter::new("can0", rates(500_000, None), up("up, error active"))
                    .product("SocketCAN interface"),
                CanAdapter::new("can1", rates(1_000_000, Some(5_000_000)), up("up, bus off"))
                    .product("SocketCAN interface"),
                CanAdapter::new("vcan0", AdapterRate::OfInterface(None), up("up"))
                    .product("SocketCAN interface (vcan)"),
            ]
        );
    }

    #[test]
    fn a_link_that_is_down_says_how_to_set_it_up() {
        let found = listed(&[
            new_link(
                libc::ARPHRD_CAN,
                "can0",
                false,
                CLASSIC_MTU,
                &controller([0, 0], 4),
            ),
            new_link(
                libc::ARPHRD_CAN,
                "can1",
                false,
                CLASSIC_MTU,
                &controller([250_000, 0], 4),
            ),
        ]);
        let states: Vec<&AdapterState> = found.iter().map(|a| &a.state).collect();
        let down = |how: &str| AdapterState::Blocked(format!("down, set it up: {how}"));
        assert_eq!(
            states,
            [
                &down("ip link set can0 up type can bitrate 500000"),
                &down("ip link set can1 up")
            ]
        );
    }

    #[test]
    fn a_cut_or_refused_dump_is_an_error() {
        let can = new_link(libc::ARPHRD_CAN, "can0", true, CLASSIC_MTU, &[]);
        let mut links = vec![];
        assert!(parse(&can[..can.len() - 4], &mut links).is_err());
        assert!(parse(&can[..8], &mut links).is_err());
        assert_eq!(links, []);
        assert!(!parse(&can, &mut links).unwrap(), "more is to come");
        assert_eq!(links.len(), 1);

        let refused = message(
            u16::try_from(libc::NLMSG_ERROR).unwrap(),
            &(-libc::EPERM).to_ne_bytes(),
        );
        let error = parse(&refused, &mut links).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EPERM));
    }

    const TQ: u32 = 50;

    /// A `struct can_bittiming` as the kernel tells it.
    fn told(rate: u32) -> [u8; TIMING_LEN] {
        let words = [rate, 875, TQ, 17, 17, 5, 2, 2];
        let bytes = words.map(u32::to_ne_bytes).concat();
        bytes.try_into().unwrap()
    }

    /// The link info in a request of [up_with], checked down to its CAN attributes.
    fn can_attributes(request: &[u8]) -> &[u8] {
        let len = usize::try_from(u32_at(request, 0).unwrap()).unwrap();
        assert_eq!(len, request.len());
        assert_eq!(u16_at(request, 4), Some(libc::RTM_NEWLINK));
        let info = attribute(&request[HEADER_LEN + INFO_LEN..], libc::IFLA_LINKINFO).unwrap();
        assert_eq!(attribute(info, libc::IFLA_INFO_KIND), Some(&b"can"[..]));
        attribute(info, libc::IFLA_INFO_DATA).unwrap()
    }

    #[test]
    fn new_bit_rates_go_with_the_link_up() {
        let classic = BusBitRates {
            nominal: Fixed::new(250_000),
            data: None,
        };
        let request = up_with(7, &Setup::new(classic));
        assert_eq!(u32_at(&request, HEADER_LEN + 4), Some(7), "the index");
        assert_eq!(u32_at(&request, HEADER_LEN + 8), Some(1), "up");
        assert_eq!(u32_at(&request, HEADER_LEN + 12), Some(1), "only that flag");
        let can = can_attributes(&request);
        let timing = attribute(can, IFLA_CAN_BITTIMING).unwrap();
        assert_eq!(timing.len(), TIMING_LEN);
        assert_eq!(u32_at(timing, 0), Some(250_000));
        assert!(timing[4..].iter().all(|b| *b == 0), "the kernel's choice");
        assert_eq!(attribute(can, IFLA_CAN_CTRLMODE), None);
        assert_eq!(attribute(can, IFLA_CAN_DATA_BITTIMING), None);

        let fd = BusBitRates {
            nominal: Fixed::new(1_000_000),
            data: Some(Fixed::new(5_000_000)),
        };
        let request = up_with(7, &Setup::new(fd));
        let can = can_attributes(&request);
        let mode = attribute(can, IFLA_CAN_CTRLMODE).unwrap();
        assert_eq!((u32_at(mode, 0), u32_at(mode, 4)), (Some(0x20), Some(0x20)));
        let data = attribute(can, IFLA_CAN_DATA_BITTIMING).unwrap();
        assert_eq!(u32_at(data, 0), Some(5_000_000));
    }

    #[test]
    fn the_timing_found_goes_back_by_its_quanta() {
        let mut data = attr(IFLA_CAN_BITTIMING, &told(500_000));
        data.extend(attr(IFLA_CAN_DATA_BITTIMING, &told(2_000_000)));
        let mut info = attr(libc::IFLA_INFO_KIND, b"can\0");
        info.extend(attr(libc::IFLA_INFO_DATA, &data));
        let mut links = vec![];
        let can0 = new_link(libc::ARPHRD_CAN, "can0", true, FD_MTU, &info);
        parse(&can0, &mut links).unwrap();
        let found = links.pop().unwrap().setup.unwrap();
        assert_eq!(found.rates.nominal.get(), 500_000);
        assert_eq!(found.rates.data.map(|rate| rate.get()), Some(2_000_000));

        // the kernel refuses a timing with both a bit rate and time quanta
        let request = up_with(1, &found);
        let can = can_attributes(&request);
        for (kind, rate) in [
            (IFLA_CAN_BITTIMING, 500_000),
            (IFLA_CAN_DATA_BITTIMING, 2_000_000),
        ] {
            let timing = attribute(can, kind).unwrap();
            assert_eq!(u32_at(timing, 0), Some(0));
            assert_eq!(timing[4..], told(rate)[4..]);
        }
    }

    /// An answer with the kernel's `text`, when it has one.
    fn answer(errno: i32, text: Option<&str>) -> Vec<u8> {
        let mut body = errno.saturating_neg().to_ne_bytes().to_vec();
        body.resize(ACK_LEN, 0);
        if let Some(text) = text {
            body.extend(attr(ACK_TEXT, format!("{text}\0").as_bytes()));
        }
        let mut answer = message(u16::try_from(libc::NLMSG_ERROR).unwrap(), &body);
        if text.is_some() {
            let flags = u16::try_from(libc::NLM_F_ACK_TLVS).unwrap();
            answer[6..8].copy_from_slice(&flags.to_ne_bytes());
        }
        answer
    }

    #[test]
    fn an_answer_tells_what_the_kernel_refused() {
        acknowledged(&answer(0, None)).unwrap();

        let denied = acknowledged(&answer(libc::EPERM, None)).unwrap_err();
        assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
        assert!(denied.to_string().contains("CAP_NET_ADMIN"), "{denied}");

        let refused = answer(libc::EINVAL, Some("bitrate error 12.5%"));
        let refused = acknowledged(&refused).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        assert!(refused.to_string().starts_with("bitrate error 12.5%: "));

        let plain = acknowledged(&answer(libc::EBUSY, None)).unwrap_err();
        assert_eq!(plain.raw_os_error(), Some(libc::EBUSY));

        assert!(acknowledged(&[]).is_err());
        assert!(acknowledged(&answer(0, None)[..HEADER_LEN]).is_err());
    }

    /// The real kernel reads the request: a change of nothing on the loopback interface passes with the capability
    /// and is refused without it, never for its form.
    #[test]
    fn the_kernel_tells_whether_a_change_is_allowed() {
        // SAFETY: a NUL-terminated literal.
        let loopback = unsafe { libc::if_nametoindex(c"lo".as_ptr()) };
        assert_ne!(loopback, 0, "every network namespace has one");
        if let Err(e) = may_change(loopback) {
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        }
    }

    /// The real kernel answers the request: whichever interfaces this PC has, the dump completes.
    #[test]
    fn the_kernel_answers_the_dump() {
        dump().unwrap();
    }

    /// The result of a switch whose requests the kernel answers with `answers`, and the requests it made.
    fn switch_answered(answers: &[io::Result<()>]) -> (Result<(), NotSwitched>, Vec<Vec<u8>>) {
        let rates = |nominal| BusBitRates {
            nominal: Fixed::new(nominal),
            data: None,
        };
        let (from, to) = (Setup::new(rates(500_000)), Setup::new(rates(250_000)));
        let mut requests = vec![];
        let switched = switch_with(3, &from, &to, |request| {
            let answer = &answers[requests.len()];
            requests.push(request.to_vec());
            answer
                .as_ref()
                .map(|_done| ())
                .map_err(|e| io::Error::new(e.kind(), e.to_string()))
        });
        let expected = [
            super::new_link(3, 0, IFF_UP, &[]),
            up_with(3, &to),
            up_with(3, &from),
        ];
        assert_eq!(requests[..], expected[..requests.len()]);
        (switched, requests)
    }

    #[test]
    fn a_refused_switch_tells_where_it_leaves_the_link() {
        let refused = || Err(io::Error::from(io::ErrorKind::InvalidInput));

        let (switched, requests) = switch_answered(&[Ok(()), Ok(())]);
        assert!(switched.is_ok());
        assert_eq!(requests.len(), 2);

        let (switched, requests) = switch_answered(&[refused()]);
        assert!(matches!(switched, Err(NotSwitched::Untouched(_))));
        assert_eq!(requests.len(), 1, "nothing more once the link stays up");

        let (switched, _) = switch_answered(&[Ok(()), refused(), Ok(())]);
        assert!(matches!(switched, Err(NotSwitched::Back(_))));

        let (switched, _) = switch_answered(&[Ok(()), refused(), refused()]);
        let Err(NotSwitched::Down(e)) = &switched else {
            panic!("neither timing taken: {switched:?}");
        };
        assert!(e.to_string().contains("stays down"), "{e}");
    }
}
