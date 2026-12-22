//! The CAN interfaces of this PC with their state and bit rates, asked from the kernel over rtnetlink
//! (`RTM_GETLINK`), as `ip -details link` does. Opens no CAN socket and needs no privileges.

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

// `linux/can/netlink.h`
const IFLA_CAN_BITTIMING: u16 = 1;
const IFLA_CAN_STATE: u16 = 4;
const IFLA_CAN_DATA_BITTIMING: u16 = 9;

/// The CAN interfaces of this PC, sorted by name.
pub(crate) fn list() -> io::Result<Vec<CanAdapter>> {
    let mut links = dump()?;
    links.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(links.iter().map(Link::adapter).collect())
}

/// A network interface of type CAN.
#[derive(Debug, PartialEq, Eq)]
struct Link {
    name: String,
    up: bool,
    /// The driver kind: `can` for a controller, `vcan`, `slcan`; empty when it has none
    kind: String,
    /// `enum can_state`
    state: Option<u32>,
    rates: Option<BusBitRates>,
}

impl Link {
    fn adapter(&self) -> CanAdapter {
        let name = &self.name;
        let state = if !self.up {
            let setup = match (self.kind.as_str(), self.rates) {
                ("can", None) => " type can bitrate 500000",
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
            "" | "can" => "SocketCAN interface".to_owned(),
            kind => format!("SocketCAN interface ({kind})"),
        };
        CanAdapter::new(name.as_str(), AdapterRate::OfInterface(self.rates), state).product(product)
    }
}

/// Asks the kernel for every link and keeps the CAN ones.
fn dump() -> io::Result<Vec<Link>> {
    // SAFETY: plain socket(2), the result is checked below.
    let raw = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            // the kernel queues an answer before the request returns: a read never has to wait
            libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_ROUTE,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a socket this function just opened and nothing else owns.
    let mut socket = File::from(unsafe { OwnedFd::from_raw_fd(raw) });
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
    let up = i32_at(body, 8)? & libc::IFF_UP != 0;
    let attributes = body.get(INFO_LEN..)?;
    let name = text(attribute(attributes, libc::IFLA_IFNAME)?);
    let fd = attribute(attributes, libc::IFLA_MTU)
        .and_then(|mtu| u32_at(mtu, 0))
        .and_then(|mtu| usize::try_from(mtu).ok())
        == Some(CANFD_MTU);
    let info = attribute(attributes, libc::IFLA_LINKINFO).unwrap_or_default();
    let can = attribute(info, libc::IFLA_INFO_DATA).unwrap_or_default();
    let rate = |timing| bit_rate(attribute(can, timing)?);
    Some(Link {
        name,
        up,
        kind: attribute(info, libc::IFLA_INFO_KIND)
            .map(text)
            .unwrap_or_default(),
        state: attribute(can, IFLA_CAN_STATE).and_then(|state| u32_at(state, 0)),
        rates: rate(IFLA_CAN_BITTIMING).map(|nominal| BusBitRates {
            nominal,
            data: rate(IFLA_CAN_DATA_BITTIMING).filter(|_| fd),
        }),
    })
}

/// The bit rate a `struct can_bittiming` starts with, `None` when it isn't set.
fn bit_rate(timing: &[u8]) -> Option<BitRate> {
    u32_at(timing, 0).filter(|rate| *rate != 0).map(Fixed::new)
}

/// The payload of the first attribute of type `kind`.
fn attribute(mut attributes: &[u8], kind: u16) -> Option<&[u8]> {
    /// `sizeof(struct rtattr)`
    const ATTRIBUTE_HEADER_LEN: usize = 4;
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

    /// The real kernel answers the request: whichever interfaces this PC has, the dump completes.
    #[test]
    fn the_kernel_answers_the_dump() {
        dump().unwrap();
    }
}
