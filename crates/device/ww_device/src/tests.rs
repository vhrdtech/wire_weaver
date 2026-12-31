//! Link core driven by hand with hand-advanced time, and the blocking server against a host
//! simulated with a plain framer. The async server is exercised end-to-end against the real host
//! event loop in `wire_weaver_client`.

extern crate std;
use std::vec;
use std::vec::Vec;

use core::time::Duration;

use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
use wire_weaver::shrink_wrap::{
    BufReader, DeserializeShrinkWrap, Error as ShrinkWrapError, SerializeShrinkWrap, UVlq32,
};
use wire_weaver::{BlockingEventOut, WireWeaverApiBackend};
use ww_client_server::{ErrorKind, Event, EventKind};
use ww_link::{
    ApiHashPair, CompactVersion, DisconnectReason, FullVersion, Hello, Kind, LinkSetup, Message,
    PEER_TIMEOUT_MS, PING_INTERVAL_MS, Role, UsbFraming, WireVersion,
};
use ww_version::Version;

use crate::blocking;
use crate::link::{
    DeviceLink, DownReason, LinkConfig, LinkEvent, Phase, Received, SendError, Transmit,
};
use crate::transport::{RxFramer, TxFramer};
use crate::{GENERIC_ERROR_SEQ, Instant, generic_error_reply, loopback_reply, loopback_seqs};

mod can;
#[cfg(feature = "tx-waits")]
mod can_waits;
mod sessions;
mod uart;
#[cfg(feature = "udp")]
mod udp_server;

const PING: Duration = Duration::from_millis(PING_INTERVAL_MS);
const PEER_TIMEOUT: Duration = Duration::from_millis(PEER_TIMEOUT_MS);
const ACC: Duration = Duration::from_millis(1);

/// The device's wire version in these tests.
const WIRE: WireVersion = WireVersion::new(2, 3);

pub(crate) fn config() -> LinkConfig<'static> {
    LinkConfig::new(
        FullVersion::new("test_api", Version::new(0, 3, 1)),
        WIRE,
        ApiHashPair::empty(),
        Default::default(),
        CompactVersion::new(ww_global_gid(), 0, 2, 0),
    )
}

fn ww_global_gid() -> ww_version::GlobalTypeId {
    ww_version::GlobalTypeId::new(513)
}

/// The host's setup token in these tests.
const TOKEN: u64 = 0x5EED_0000_0000_0001;

pub(crate) fn get_device_info() -> Message<'static> {
    Message::Hello(Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN))
}

/// Transmits in a form that is easy to compare: decoded kind, or None for Flush
#[derive(Debug, PartialEq)]
enum Tx {
    NewSession,
    Msg(Kind, Vec<u8>),
    Flush,
}

fn drain(link: &mut DeviceLink<'_>, now: Instant) -> Vec<Tx> {
    let mut scratch = [0u8; 256];
    let mut out = vec![];
    while let Some(t) = link.poll_transmit(now, &mut scratch) {
        out.push(match t {
            Transmit::NewSession => Tx::NewSession,
            Transmit::Message { kind, bytes } => {
                Tx::Msg(Kind::from_repr(kind).unwrap(), bytes.to_vec())
            }
            // in its frozen frame, alone: no Flush after it
            Transmit::Hello(hello) => Tx::Msg(Kind::Hello, hello.to_bytes().to_vec()),
            Transmit::Flush => Tx::Flush,
        });
    }
    out
}

/// Kinds of the messages sent, None for a Flush; [Tx::NewSession] is left out (see `new_session_before_reply`).
fn kinds(tx: &[Tx]) -> Vec<Option<Kind>> {
    tx.iter()
        .filter_map(|t| match t {
            Tx::Msg(k, _) => Some(Some(*k)),
            Tx::Flush => Some(None),
            Tx::NewSession => None,
        })
        .collect()
}

fn feed<'m>(
    link: &mut DeviceLink<'_>,
    now: Instant,
    msg: &Message<'_>,
    scratch: &'m mut [u8],
) -> Option<Received<'m>> {
    let (kind, payload) = msg.encode(scratch).unwrap();
    // payload may borrow msg for Data, copy into the tail of scratch to get a 'm lifetime
    let len = payload.len();
    let copy: Vec<u8> = payload.to_vec();
    scratch[..len].copy_from_slice(&copy);
    link.handle_message(now, kind, &scratch[..len])
}

/// A host on the device's wire line, or a dynamic one for an empty crate id.
pub(crate) fn link_setup(host_version: FullVersion<'_>) -> Message<'_> {
    let wire = (!host_version.crate_id.is_empty()).then_some(WIRE);
    link_setup_on(host_version, wire)
}

fn link_setup_on(host_version: FullVersion<'_>, wire: Option<WireVersion>) -> Message<'_> {
    Message::LinkSetup(LinkSetup {
        host_user_version: host_version,
        host_max_message_len: 1000,
        token: TOKEN,
        client_meta: None,
        host_user_wire: wire,
        host_model_wire: None,
    })
}

/// Link up at `now`, returns the transmits of link setup.
fn connect(link: &mut DeviceLink<'_>, now: Instant) -> Vec<Tx> {
    let mut scratch = [0u8; 256];
    link.on_transport_up(now);
    assert!(feed(link, now, &get_device_info(), &mut scratch).is_none());
    let mut sent = drain(link, now);
    let host = FullVersion::new("test_api", Version::new(0, 3, 0));
    assert!(feed(link, now, &link_setup(host), &mut scratch).is_none());
    sent.extend(drain(link, now));
    assert_eq!(link.poll_event(), Some(LinkEvent::Up));
    sent
}

/// A host of another generation gets the device's hello alone, and its LinkSetup is refused: the hello names the
/// layer, nothing it can't read follows.
#[test]
fn hello_of_other_generations() {
    let now = Instant::from_millis(100);
    let mut link = DeviceLink::new(config(), 512);
    let mut scratch = [0u8; 256];
    link.on_transport_up(now);
    let mut hello = Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN);
    hello.generations.shrink_wrap += 1;
    feed(&mut link, now, &Message::Hello(hello), &mut scratch);
    let sent = drain(&mut link, now);
    assert_eq!(kinds(&sent), [Some(Kind::Nop), None, Some(Kind::Hello)]);
    let Tx::Msg(_, reply) = &sent[3] else {
        panic!()
    };
    let reply = Hello::from_bytes(reply).unwrap();
    assert_eq!((reply.role, reply.token), (Role::Device, TOKEN));
    let m = reply.generations.mismatch(&hello.generations).unwrap();
    assert_eq!(
        (m.layer, m.ours, m.theirs),
        (ww_link::hello::Layer::ShrinkWrap, 1, 2)
    );

    // a host that goes on anyway is refused
    let host = FullVersion::new("test_api", Version::new(0, 3, 0));
    feed(&mut link, now, &link_setup(host), &mut scratch);
    assert_eq!(
        kinds(&drain(&mut link, now)),
        [Some(Kind::Disconnect), None]
    );
    assert!(!link.is_up());
    // a hello of the same generations then connects as usual
    connect(&mut link, now);
    assert!(link.is_up());
}

#[test]
fn link_setup_sequence() {
    let now = Instant::from_millis(100);
    let mut link = DeviceLink::new(config(), 512);
    assert_eq!(link.phase(), Phase::Down);
    let sent = connect(&mut link, now);
    assert_eq!(
        kinds(&sent),
        [
            Some(Kind::Nop),
            None,
            Some(Kind::Hello),
            Some(Kind::DeviceInfo),
            None,
            Some(Kind::LinkReady),
            None
        ],
        "Nop is flushed alone, control messages are flushed right away"
    );
    let Tx::Msg(_, hello) = &sent[3] else {
        panic!()
    };
    assert_eq!(
        Hello::from_bytes(hello),
        Ok(Hello::new(
            Role::Device,
            ww_client_server::GENERATION,
            TOKEN
        ))
    );
    let Tx::Msg(_, info) = &sent[4] else { panic!() };
    let Message::DeviceInfo(info) = Message::decode(Kind::DeviceInfo as u8, info).unwrap() else {
        panic!()
    };
    assert_eq!(info.dev_max_message_len, 512);
    assert_eq!(info.packet_accumulation_time_us, 1000);
    assert_eq!(info.dev_link_version, ww_link::LINK_VERSION);
    assert_eq!(info.user_api_version.crate_id, "test_api");
    assert_eq!(info.token, TOKEN);
    let Tx::Msg(_, ready) = &sent[6] else {
        panic!()
    };
    assert!(matches!(
        Message::decode(Kind::LinkReady as u8, ready),
        Ok(Message::LinkReady { token: TOKEN })
    ));
    assert!(link.is_up());
    assert_eq!(link.remote_max_message_len(), 1000);
    assert_eq!(link.poll_timeout(), Some(now + PING));
}

#[test]
fn new_session_before_reply() {
    let now = Instant::from_millis(1);
    let mut link = DeviceLink::new(config(), 512);
    let mut scratch = [0u8; 256];
    link.on_transport_up(now);
    feed(&mut link, now, &get_device_info(), &mut scratch);
    // the framer starts a new session before anything of the reply, on every hello
    let sent = drain(&mut link, now);
    assert_eq!(sent[0], Tx::NewSession);
    assert_eq!(sent.iter().filter(|t| **t == Tx::NewSession).count(), 1);
    feed(&mut link, now, &get_device_info(), &mut scratch);
    assert_eq!(drain(&mut link, now)[0], Tx::NewSession);
}

#[test]
fn hosts_without_a_token_or_with_a_stale_one() {
    let now = Instant::from_millis(1);
    let mut link = DeviceLink::new(config(), 512);
    let mut scratch = [0u8; 256];
    link.on_transport_up(now);
    let host = || FullVersion::new("test_api", Version::new(0, 3, 0));

    // a host built before the hello (its token alone): refused with IncompatibleVersion, no DeviceInfo
    link.handle_message(now, Kind::Hello as u8, &[0, 0, 0, 0, 0, 0, 0, 0]);
    let sent = drain(&mut link, now);
    assert_eq!(kinds(&sent), [Some(Kind::Disconnect), None]);
    let Tx::Msg(_, reason) = &sent[0] else {
        panic!()
    };
    assert!(matches!(
        Message::decode(Kind::Disconnect as u8, reason),
        Ok(Message::Disconnect {
            from: Role::Device,
            reason: DisconnectReason::IncompatibleVersion
        })
    ));
    let old_setup = Message::LinkSetup(LinkSetup {
        host_user_version: host(),
        host_max_message_len: 1000,
        token: 0,
        client_meta: None,
        host_user_wire: Some(WIRE),
        host_model_wire: None,
    });
    feed(&mut link, now, &old_setup, &mut scratch);
    assert_eq!(
        kinds(&drain(&mut link, now)),
        [Some(Kind::Disconnect), None]
    );
    assert!(!link.is_up());

    // a LinkSetup of an earlier session (its host restarted and sent a new hello since) is ignored
    feed(&mut link, now, &get_device_info(), &mut scratch);
    drain(&mut link, now);
    let stale = Message::LinkSetup(LinkSetup {
        host_user_version: host(),
        host_max_message_len: 1000,
        token: TOKEN + 1,
        client_meta: None,
        host_user_wire: Some(WIRE),
        host_model_wire: None,
    });
    feed(&mut link, now, &stale, &mut scratch);
    assert!(drain(&mut link, now).is_empty());
    assert!(!link.is_up());
    feed(&mut link, now, &link_setup(host()), &mut scratch);
    assert!(link.is_up());
}

#[test]
fn data_accumulation_ping_and_peer_timeout() {
    let t0 = Instant::from_millis(100);
    let mut link = DeviceLink::new(config(), 512);
    connect(&mut link, t0);
    let mut scratch = [0u8; 64];

    let r = feed(
        &mut link,
        t0,
        &Message::Data {
            channel: 0,
            bytes: &[1, 2, 3],
        },
        &mut scratch,
    );
    assert!(matches!(r, Some(Received::Data(&[1, 2, 3]))));

    // reply written into the framer: flushed after the accumulation window, not before
    link.check_send(10).unwrap();
    link.on_data_written(t0);
    assert_eq!(link.poll_timeout(), Some(t0 + ACC));
    link.handle_timeout(t0 + ACC / 2);
    assert!(drain(&mut link, t0 + ACC / 2).is_empty());
    let t1 = t0 + ACC;
    link.handle_timeout(t1);
    assert_eq!(drain(&mut link, t1), [Tx::Flush]);
    assert_eq!(
        link.poll_timeout(),
        Some(t1 + PING),
        "flush restarts the ping timer"
    );

    let t2 = t1 + PING;
    link.handle_timeout(t2);
    assert_eq!(kinds(&drain(&mut link, t2)), [Some(Kind::DevicePing), None]);

    // peer timeout counts from the last received message, the next ping comes first
    assert_eq!(link.poll_timeout(), Some(t2 + PING));
    assert!(t2 + PING < t0 + PEER_TIMEOUT);
    link.handle_timeout(t0 + PEER_TIMEOUT);
    assert_eq!(
        link.poll_event(),
        Some(LinkEvent::Down(DownReason::PeerTimeout))
    );
    assert_eq!(link.phase(), Phase::Idle);
    assert_eq!(link.poll_timeout(), None);
    assert_eq!(link.check_send(1), Err(SendError::NotConnected));
}

/// A window of zero (SRV-117): what was written is flushed at the next chance to send, no timer is due before the ping.
#[test]
fn a_window_of_zero_flushes_without_a_timer() {
    let t0 = Instant::from_millis(100);
    let mut config = config();
    config.accumulation_time = Duration::ZERO;
    let mut link = DeviceLink::new(config, 512);
    connect(&mut link, t0);
    let t1 = t0 + PING / 2;
    link.on_data_written(t1);
    link.on_data_written(t1);
    assert_eq!(drain(&mut link, t1), [Tx::Flush]);
    assert_eq!(link.poll_timeout(), Some(t1 + PING));
}

/// Bytes of a message still coming in put the peer timeout off, and only them: without more the link ends on time.
#[test]
fn bytes_of_a_message_put_the_peer_timeout_off() {
    let t0 = Instant::from_millis(100);
    let mut link = DeviceLink::new(config(), 512);
    link.on_bytes(t0);
    connect(&mut link, t0);
    let t1 = t0 + PEER_TIMEOUT / 2;
    link.on_bytes(t1);
    link.handle_timeout(t0 + PEER_TIMEOUT);
    assert_eq!(link.phase(), Phase::Up);
    link.handle_timeout(t1 + PEER_TIMEOUT);
    assert_eq!(link.phase(), Phase::Idle);
}

/// A flush with nothing to send leaves the ping timer alone: a node flushes before each message for the bus, and its
/// host would wait up to twice as long for the next ping.
#[test]
fn an_empty_flush_does_not_delay_the_ping() {
    let t0 = Instant::from_millis(100);
    let mut link = DeviceLink::new(config(), 512);
    connect(&mut link, t0);
    assert_eq!(link.poll_timeout(), Some(t0 + PING));
    link.on_flushed(t0 + PING / 2);
    assert_eq!(link.poll_timeout(), Some(t0 + PING));

    // one that sends something restarts it
    let t1 = t0 + PING / 2;
    link.on_data_written(t1);
    link.on_flushed(t1);
    assert_eq!(link.poll_timeout(), Some(t1 + PING));

    // a ping that waits is no flush: it goes out, and its own flush restarts the timer
    let t2 = t1 + PING;
    link.handle_timeout(t2);
    link.on_flushed(t2);
    assert_eq!(kinds(&drain(&mut link, t2)), [Some(Kind::DevicePing), None]);
    assert_eq!(link.poll_timeout(), Some(t2 + PING));
}

/// Link setup decides on the wire line (EVO-25): a host of this API on the same line connects whatever its crate
/// version and wire revision, a host on another line, of another API or without a wire version is refused, and a
/// dynamic host always connects.
#[test]
fn incompatible_and_dynamic_hosts() {
    let now = Instant::from_millis(1);
    let mut link = DeviceLink::new(config(), 512);
    link.on_transport_up(now);
    let mut scratch = [0u8; 256];
    let refused = |link: &mut DeviceLink<'_>| {
        let sent = drain(link, now);
        assert_eq!(kinds(&sent), [Some(Kind::Disconnect), None]);
        let Tx::Msg(_, reason) = &sent[0] else {
            panic!()
        };
        assert!(matches!(
            Message::decode(Kind::Disconnect as u8, reason).unwrap(),
            Message::Disconnect {
                from: Role::Device,
                reason: DisconnectReason::IncompatibleVersion
            }
        ));
        assert_eq!(link.poll_event(), None);
        assert!(!link.is_up());
    };
    let connected = |link: &mut DeviceLink<'_>| {
        assert!(link.is_up());
        assert_eq!(kinds(&drain(link, now)), [Some(Kind::LinkReady), None]);
        assert_eq!(link.poll_event(), Some(LinkEvent::Up));
        link.disconnect(DisconnectReason::RequestByUser);
        drain(link, now);
        link.poll_event();
    };
    let hello = |link: &mut DeviceLink<'_>, scratch: &mut [u8]| {
        feed(link, now, &get_device_info(), scratch);
        drain(link, now);
    };
    // LinkSetup is only taken with the token of a hello before it
    hello(&mut link, &mut scratch);

    // another wire line: refused, whatever the crate version says
    let same_crate = FullVersion::new("test_api", Version::new(0, 3, 1));
    let next_line = Some(WireVersion::new(3, 0));
    assert!(
        feed(
            &mut link,
            now,
            &link_setup_on(same_crate, next_line),
            &mut scratch
        )
        .is_none()
    );
    refused(&mut link);
    hello(&mut link, &mut scratch);
    let older_line = Some(WireVersion::new(1, 7));
    feed(
        &mut link,
        now,
        &link_setup_on(same_crate, older_line),
        &mut scratch,
    );
    refused(&mut link);

    // a host with a generated client but no wire version: built before EVO-25
    hello(&mut link, &mut scratch);
    feed(
        &mut link,
        now,
        &link_setup_on(same_crate, None),
        &mut scratch,
    );
    refused(&mut link);

    // another API on the same line
    hello(&mut link, &mut scratch);
    let other_crate = FullVersion::new("other_api", Version::new(0, 3, 0));
    feed(&mut link, now, &link_setup(other_crate), &mut scratch);
    refused(&mut link);

    // a crate breaking bump on the same wire line (EVO-22: a trailing argument with a default) connects, and so
    // does a newer or older revision: the host checks #[since] itself
    for (crate_version, wire) in [
        (Version::new(0, 4, 0), WireVersion::new(2, 4)),
        (Version::new(1, 0, 0), WireVersion::new(2, 0)),
        (Version::new(0, 3, 0), WireVersion::new(2, 3)),
    ] {
        hello(&mut link, &mut scratch);
        let host = FullVersion::new("test_api", crate_version);
        feed(
            &mut link,
            now,
            &link_setup_on(host, Some(wire)),
            &mut scratch,
        );
        #[cfg(not(all(feature = "brief-link", not(feature = "std"))))]
        assert_eq!(link.peer_version().map(|p| p.wire), Some(Some(wire)));
        #[cfg(all(feature = "brief-link", not(feature = "std")))]
        assert!(link.peer_version().is_none());
        connected(&mut link);
    }

    // host without generated client code, working through introspection
    hello(&mut link, &mut scratch);
    let dynamic = FullVersion::new("", Version::new(0, 1, 0));
    feed(&mut link, now, &link_setup(dynamic), &mut scratch);
    assert!(link.is_up());
    assert_eq!(kinds(&drain(&mut link, now)), [Some(Kind::LinkReady), None]);
}

/// A config without a wire version (a hub fronting a device that didn't say one): a host with a generated client
/// is refused, a dynamic host connects.
#[test]
fn no_wire_version_of_its_own() {
    let now = Instant::from_millis(1);
    let mut config = config();
    config.user_api_wire = None;
    let mut link = DeviceLink::new(config, 512);
    link.on_transport_up(now);
    let mut scratch = [0u8; 256];
    feed(&mut link, now, &get_device_info(), &mut scratch);
    drain(&mut link, now);
    let host = FullVersion::new("test_api", Version::new(0, 3, 1));
    feed(&mut link, now, &link_setup(host), &mut scratch);
    assert_eq!(
        kinds(&drain(&mut link, now)),
        [Some(Kind::Disconnect), None]
    );
    assert!(!link.is_up());

    feed(&mut link, now, &get_device_info(), &mut scratch);
    drain(&mut link, now);
    let dynamic = FullVersion::new("", Version::new(0, 1, 0));
    feed(&mut link, now, &link_setup(dynamic), &mut scratch);
    assert!(link.is_up());
}

/// The device says its wire version in DeviceInfo, the host's is kept with its crate version.
#[test]
#[cfg_attr(
    all(feature = "brief-link", not(feature = "std")),
    ignore = "brief-link keeps no version of the host"
)]
fn wire_versions_in_link_setup() {
    let now = Instant::from_millis(1);
    let mut link = DeviceLink::new(config(), 512);
    link.on_transport_up(now);
    let mut scratch = [0u8; 256];
    feed(&mut link, now, &get_device_info(), &mut scratch);
    let sent = drain(&mut link, now);
    let info = sent
        .iter()
        .find_map(|t| match t {
            Tx::Msg(Kind::DeviceInfo, bytes) => Some(bytes.clone()),
            _ => None,
        })
        .expect("DeviceInfo after a matching hello");
    let Ok(Message::DeviceInfo(info)) = Message::decode(Kind::DeviceInfo as u8, &info) else {
        panic!()
    };
    assert_eq!(info.user_api_wire, Some(WIRE));

    let host = FullVersion::new("test_api", Version::new(0, 4, 0));
    feed(
        &mut link,
        now,
        &link_setup_on(host, Some(WireVersion::new(2, 5))),
        &mut scratch,
    );
    assert!(link.is_up());
    let peer = link.peer_version().unwrap();
    assert_eq!((peer.minor, peer.wire), (4, Some(WireVersion::new(2, 5))));
}

#[test]
fn stragglers_and_session_changes() {
    let now = Instant::from_millis(1);
    let mut link = DeviceLink::new(config(), 512);
    let mut scratch = [0u8; 256];

    // transport down: nothing is processed
    assert!(feed(&mut link, now, &get_device_info(), &mut scratch).is_none());
    assert!(drain(&mut link, now).is_empty());

    link.on_transport_up(now);
    // data and Disconnect from a previous session are ignored
    assert!(
        feed(
            &mut link,
            now,
            &Message::Data {
                channel: 0,
                bytes: &[1]
            },
            &mut scratch
        )
        .is_none()
    );
    feed(
        &mut link,
        now,
        &Message::Disconnect {
            from: Role::Host,
            reason: DisconnectReason::RequestByUser,
        },
        &mut scratch,
    );
    assert!(drain(&mut link, now).is_empty());
    assert_eq!(link.poll_event(), None);

    connect(&mut link, now);
    // host application restarted without disconnecting
    feed(&mut link, now, &get_device_info(), &mut scratch);
    assert_eq!(
        link.poll_event(),
        Some(LinkEvent::Down(DownReason::NewSession))
    );
    assert_eq!(
        kinds(&drain(&mut link, now)),
        [
            Some(Kind::Nop),
            None,
            Some(Kind::Hello),
            Some(Kind::DeviceInfo),
            None
        ]
    );

    connect(&mut link, now);
    feed(
        &mut link,
        now,
        &Message::Disconnect {
            from: Role::Host,
            reason: DisconnectReason::RequestByUser,
        },
        &mut scratch,
    );
    assert_eq!(
        link.poll_event(),
        Some(LinkEvent::Down(DownReason::Disconnect(
            DisconnectReason::RequestByUser
        )))
    );
    assert!(
        drain(&mut link, now).is_empty(),
        "no Disconnect back to a host that disconnected"
    );

    connect(&mut link, now);
    link.disconnect(DisconnectReason::ApplicationCrash);
    assert_eq!(
        link.poll_event(),
        Some(LinkEvent::Down(DownReason::Local(
            DisconnectReason::ApplicationCrash
        )))
    );
    assert_eq!(
        kinds(&drain(&mut link, now)),
        [Some(Kind::Disconnect), None]
    );

    connect(&mut link, now);
    link.on_transport_down();
    assert_eq!(
        link.poll_event(),
        Some(LinkEvent::Down(DownReason::Transport))
    );
    assert_eq!(link.phase(), Phase::Down);
}

#[test]
fn generic_error() {
    let mut scratch = [0u8; 64];
    let reply = generic_error_reply(&[0x82, 0x2c, 0xAA], &mut scratch).unwrap();
    let event = Event::from_ww_bytes(reply).unwrap();
    assert_eq!(event.seq, UVlq32(300));
    let err = event.result.unwrap_err();
    let s = std::format!("{err:?}");
    assert!(s.contains("ResponseSerFailed"), "{s}");
    assert!(s.contains(&std::format!("{GENERIC_ERROR_SEQ}")), "{s}");

    assert!(
        generic_error_reply(&[0, 0xAA], &mut scratch).is_none(),
        "seq 0 = no reply expected"
    );
    assert!(generic_error_reply(&[0x81], &mut scratch).is_none());
    assert!(
        generic_error_reply(&[1], &mut [0u8; 2]).is_none(),
        "scratch too small"
    );
}

#[test]
fn loopback() {
    let mut scratch = [0u8; 16];
    let (kind, bytes) = loopback_reply(7, &[1, 2, 3], &mut scratch).unwrap();
    let Message::DeviceLoopback { repeat, seq, data } = Message::decode(kind, bytes).unwrap()
    else {
        panic!()
    };
    assert_eq!((repeat, seq, data), (0, 7, &[1u8, 2, 3][..]));
    assert!(loopback_reply(0, &[0; 9], &mut scratch).is_none());

    assert_eq!(loopback_seqs(0, 5).count(), 0);
    assert_eq!(loopback_seqs(1, 5).collect::<Vec<_>>(), [5]);
    assert_eq!(loopback_seqs(3, 5).collect::<Vec<_>>(), [0, 1, 2]);
}

/// Echoes request args back as a Value event, fails on requests starting with 0x4F after seq (its high nibble is the
/// priority, 4 is the default). Requests starting with 0x4E first send an event with seq 0 and the medium as data
/// through the handler's `out`.
struct EchoBackend;

impl WireWeaverApiBackend for EchoBackend {
    type Medium = u8;

    fn process_bytes<'a>(
        &mut self,
        _origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::BlockingEventQueue<'_>,
        medium: u8,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let mut rd = BufReader::new(data);
        let seq = UVlq32(rd.read_uvlq32()?);
        let data = &data[data.len() - rd.bytes_left()..];
        if data.first() == Some(&0x4F) {
            return Err(ShrinkWrapError::OutOfBoundsWriteRawSlice);
        }
        if data.first() == Some(&0x4E) {
            let event = Event {
                seq: UVlq32(0),
                result: Ok(EventKind::Value {
                    data: TailBytes(&[medium]),
                }),
            };
            out.send_event_blocking(&event).unwrap();
        }
        Event {
            seq,
            result: Ok(EventKind::Value {
                data: TailBytes(data),
            }),
        }
        .to_ww_bytes(scratch)
    }

    fn version(&self) -> FullVersion<'_> {
        FullVersion::new("test_api", Version::new(0, 3, 1))
    }
}

#[derive(Default)]
pub(crate) struct Packets(pub(crate) Vec<Vec<u8>>);

impl blocking::PacketSink for &mut Packets {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        self.0.push(packet.to_vec());
        Ok(())
    }
}

impl blocking::LimitWait for &mut Packets {
    /// Nothing to limit: a packet is copied to memory.
    fn limit_wait(&mut self, _until: Option<crate::Instant>) {}

    fn now(&self) -> Option<crate::Instant> {
        None
    }
}

/// Host side: frames messages into packets and de-frames device packets
pub(crate) struct Host {
    pub(crate) tx_buf: [u8; 16],
    pub(crate) rx_buf: [u8; 512],
}

impl Host {
    pub(crate) fn packets(&mut self, messages: &[Message<'_>]) -> Vec<Vec<u8>> {
        let mut tx = TxFramer::<UsbFraming>::new(&mut self.tx_buf);
        let mut out = vec![];
        let mut scratch = [0u8; 256];
        for m in messages {
            let (kind, payload) = m.encode(&mut scratch).unwrap();
            loop {
                let done = tx.write(kind, payload).unwrap();
                if !done {
                    let len = tx.flush();
                    out.push(tx.buf()[..len].to_vec());
                } else {
                    break;
                }
            }
            let len = tx.flush();
            out.push(tx.buf()[..len].to_vec());
        }
        out
    }

    pub(crate) fn messages(&mut self, packets: &[Vec<u8>]) -> Vec<(Kind, Vec<u8>)> {
        let mut rx = RxFramer::<UsbFraming>::new(&mut self.rx_buf);
        let mut out = vec![];
        for p in packets {
            rx.stage(p).unwrap();
            loop {
                rx.reassemble();
                let Some((kind, m)) = rx.message() else { break };
                out.push((Kind::from_repr(kind).unwrap(), m.to_vec()));
            }
        }
        out
    }
}

#[test]
fn blocking_server() {
    const PACKET: usize = 16;
    let mut tx_frame = [0u8; PACKET];
    let mut rx = crate::RxBuffer::<PACKET, 128>::new();
    let mut scratch = [0u8; 128];
    let mut event_scratch = [0u8; 128];
    let mut sent = Packets::default();
    let mut host = Host {
        tx_buf: [0; 16],
        rx_buf: [0; 512],
    };
    let mut backend = EchoBackend;
    let mut now = Instant::from_millis(10);
    {
        let mut server = blocking::Server::new(
            config(),
            &mut sent,
            &mut tx_frame,
            rx.assembly_buf(PACKET),
            &mut scratch,
            &mut event_scratch,
        )
        .with_medium(7u8);
        assert_eq!(server.link().max_message_len(), 128);
        server.on_transport_up(now);
        let host_version = FullVersion::new("test_api", Version::new(0, 3, 0));
        let mut event = None;
        for p in host.packets(&[Message::Nop, get_device_info(), link_setup(host_version)]) {
            event = server.on_packet(now, &p, &mut backend).or(event);
        }
        assert_eq!(event, Some(LinkEvent::Up));
        assert_eq!(server.link().config().accumulation_time, ACC);

        // two requests in one go, the second one longer than a packet
        let long: Vec<u8> = [2u8].into_iter().chain(0..40).collect();
        for p in host.packets(&[
            Message::Data {
                channel: 0,
                bytes: &[1, 0x4A],
            },
            Message::Data {
                channel: 0,
                bytes: &long,
            },
            Message::Data {
                channel: 0,
                bytes: &[3, 0x4F],
            },
            // handler sends an event before replying
            Message::Data {
                channel: 0,
                bytes: &[4, 0x4E],
            },
        ]) {
            server.on_packet(now, &p, &mut backend);
        }
        // replies are held back until the accumulation window ends
        now = now + ACC;
        assert_eq!(server.poll_timeout(), Some(now));
        server.poll(now);

        // stream update from the main loop
        let update = Event {
            seq: UVlq32(0),
            result: Ok(EventKind::Value {
                data: TailBytes(&[0x55]),
            }),
        };
        server.sink(now).send_event_blocking(&update).unwrap();
        now = now + ACC;
        server.poll(now);

        server.disconnect(now, DisconnectReason::RequestByUser);
        assert!(!server.is_up());
    }
    let received = host.messages(&sent.0);
    let kinds: Vec<Kind> = received.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        kinds,
        [
            Kind::Nop,
            Kind::Hello,
            Kind::DeviceInfo,
            Kind::LinkReady,
            Kind::Data2,
            Kind::Data2,
            Kind::Data2,
            Kind::Data2,
            Kind::Data2,
            Kind::Data2,
            Kind::Disconnect
        ]
    );
    let events: Vec<Event<'_>> = received[4..10]
        .iter()
        .map(|(_, bytes)| Event::from_ww_bytes(bytes).unwrap())
        .collect();
    assert_eq!(events[0].seq, UVlq32(1));
    assert!(matches!(&events[0].result, Ok(EventKind::Value { data }) if data.0 == [0x4A]));
    assert_eq!(events[1].seq, UVlq32(2));
    assert!(matches!(&events[1].result, Ok(EventKind::Value { data }) if data.0.len() == 40));
    assert_eq!(
        events[2].seq,
        UVlq32(3),
        "generic error for a request the backend failed on"
    );
    assert!(matches!(
        &events[2].result,
        Err(e) if std::format!("{e:?}").contains("ResponseSerFailed")
    ));
    assert_eq!(events[3].seq, UVlq32(0), "event from the handler");
    assert!(
        matches!(&events[3].result, Ok(EventKind::Value { data }) if data.0 == [7]),
        "handler sees the medium"
    );
    assert_eq!(events[4].seq, UVlq32(4));
    assert!(matches!(&events[4].result, Ok(EventKind::Value { data }) if data.0 == [0x4E]));
    assert_eq!(events[5].seq, UVlq32(0), "event from the main loop");
    let _ = ErrorKind::ResponseSerFailed;
}

/// A packet sink that is not `Send`, as one sharing its packets through an `Rc`.
struct SharedPackets(std::rc::Rc<core::cell::RefCell<Packets>>);

impl blocking::PacketSink for SharedPackets {
    type Error = ();
    type Framing = UsbFraming;

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
        self.0.borrow_mut().0.push(packet.to_vec());
        Ok(())
    }
}

impl blocking::LimitWait for SharedPackets {
    /// Nothing to limit: a packet is copied to memory.
    fn limit_wait(&mut self, _until: Option<crate::Instant>) {}

    fn now(&self) -> Option<crate::Instant> {
        None
    }
}

/// A sync server's events go to a sink that need not be `Send` (SRV-66): compiling is the check, the rest shows the
/// event and the reply arrive.
#[test]
fn blocking_server_takes_a_sink_that_is_not_send() {
    const PACKET: usize = 16;
    let mut tx_frame = [0u8; PACKET];
    let mut rx = crate::RxBuffer::<PACKET, 128>::new();
    let mut scratch = [0u8; 128];
    let mut event_scratch = [0u8; 128];
    let sent = std::rc::Rc::new(core::cell::RefCell::new(Packets::default()));
    let mut host = Host {
        tx_buf: [0; 16],
        rx_buf: [0; 512],
    };
    let mut backend = EchoBackend;
    let mut now = Instant::from_millis(10);
    let mut server = blocking::Server::new(
        config(),
        SharedPackets(sent.clone()),
        &mut tx_frame,
        rx.assembly_buf(PACKET),
        &mut scratch,
        &mut event_scratch,
    )
    .with_medium(7u8);
    server.on_transport_up(now);
    let host_version = FullVersion::new("test_api", Version::new(0, 3, 0));
    for p in host.packets(&[Message::Nop, get_device_info(), link_setup(host_version)]) {
        server.on_packet(now, &p, &mut backend);
    }
    assert!(server.is_up());
    for p in host.packets(&[Message::Data {
        channel: 0,
        bytes: &[4, 0x4E],
    }]) {
        server.on_packet(now, &p, &mut backend);
    }
    now = now + ACC;
    server.poll(now);
    let received = host.messages(&sent.borrow().0);
    let events: Vec<Event<'_>> = received
        .iter()
        .filter(|(kind, _)| *kind == Kind::Data2)
        .map(|(_, bytes)| Event::from_ww_bytes(bytes).unwrap())
        .collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].seq, UVlq32(0), "the handler's event first");
    assert_eq!(events[1].seq, UVlq32(4), "then the reply");
}

#[test]
fn rx_buffer() {
    let mut rx = crate::RxBuffer::<64, 1000>::new();
    assert_eq!(rx.assembly_buf(64).len(), 1064);
    // smaller actual packet (e.g., bulk endpoint capped), max message stays the same
    assert_eq!(rx.assembly_buf(32).len(), 1032);
    assert_eq!(
        rx.assembly_buf(128).len(),
        1064,
        "clamped to MAX_PACKET_LEN"
    );
    // whole range is usable
    rx.assembly_buf(64).fill(0xAA);
    assert!(rx.assembly_buf(64).iter().all(|b| *b == 0xAA));
}

/// Stream transport over an in-memory byte pipe that hands out bytes in arbitrary small pieces,
/// like an RTT down channel or UART would.
mod stream {
    extern crate std;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::vec;
    use std::vec::Vec;

    use core::cell::RefCell;

    use ww_framer::traits::{ByteTail, NopChecksum};
    use ww_link::{RttChecksum, RttHead, RttTail};

    use crate::transport::{
        MessageRx, MessageTx, StreamRx, StreamSink, StreamSource, StreamTx, stream_overhead,
    };

    #[derive(Clone, Default)]
    struct Pipe {
        bytes: Rc<RefCell<VecDeque<u8>>>,
        /// Longest read served at once
        read_chunk: usize,
    }

    impl StreamSink for Pipe {
        type Error = ();
        async fn write_all(&mut self, bytes: &[u8]) -> Result<(), ()> {
            self.bytes.borrow_mut().extend(bytes);
            Ok(())
        }
    }

    impl StreamSource for Pipe {
        type Error = ();
        async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
            let mut bytes = self.bytes.borrow_mut();
            if bytes.is_empty() {
                return Err(());
            }
            let n = buf.len().min(self.read_chunk).min(bytes.len());
            for b in buf[..n].iter_mut() {
                *b = bytes.pop_front().unwrap();
            }
            Ok(n)
        }
        async fn wait_connected(&mut self) {}
    }

    type Tx<'a> = StreamTx<'a, Pipe, RttHead, RttChecksum, RttTail>;
    type Rx<'a> = StreamRx<'a, Pipe, RttHead, RttChecksum, RttTail>;
    /// ww_link enables all length forms of U2Head, so the longest head is 5 bytes
    const OVERHEAD: usize = stream_overhead::<RttHead, RttChecksum, RttTail>();

    fn block<T>(f: impl Future<Output = T>) -> T {
        embassy_futures::block_on(f)
    }

    fn drain(rx: &mut Rx<'_>) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        while block(rx.wait_message()).is_ok() {
            let (_, kind, bytes) = rx.message().unwrap();
            out.push((kind, bytes.to_vec()));
            rx.consume();
        }
        assert_eq!(rx.message(), None);
        out
    }

    #[test]
    fn overhead_and_max_message_len() {
        assert_eq!(OVERHEAD, 5);
        assert_eq!(stream_overhead::<RttHead, NopChecksum, ByteTail<0>>(), 6);
        let mut buf = [0u8; 64 + OVERHEAD];
        let rx = Rx::new(Pipe::default(), &mut buf);
        assert_eq!(rx.max_message_len(), 64);
    }

    #[test]
    fn messages_are_packed_and_cut_at_any_byte() {
        let messages: [(u8, &[u8]); 4] = [
            (0, &[1, 2, 3]),
            (5, &[]),
            (0, &(0..40).collect::<Vec<u8>>()),
            (255, &[9, 8, 7, 6, 5]),
        ];
        for read_chunk in [1, 2, 3, 7, 64] {
            let pipe = Pipe {
                read_chunk,
                ..Pipe::default()
            };
            let mut tx_buf = [0u8; 64];
            let mut tx = Tx::new(pipe.clone(), &mut tx_buf);
            for (kind, m) in messages {
                block(tx.write_message(kind, wire_weaver::Priority::NORMAL, m)).unwrap();
            }
            // nothing goes out until flushed or the chunk is full
            assert!(pipe.bytes.borrow().is_empty());
            block(tx.flush()).unwrap();

            let mut rx_buf = [0u8; 43];
            let mut rx = Rx::new(pipe.clone(), &mut rx_buf);
            let got = drain(&mut rx);
            assert_eq!(got.len(), messages.len(), "read_chunk = {read_chunk}");
            for (g, e) in got.iter().zip(messages) {
                assert_eq!((g.0, g.1.as_slice()), e, "read_chunk = {read_chunk}");
            }
        }
    }

    #[test]
    fn chunk_full_sends_and_never_splits() {
        let pipe = Pipe {
            read_chunk: 64,
            ..Pipe::default()
        };
        let mut tx_buf = [0u8; 16];
        let mut tx = Tx::new(pipe.clone(), &mut tx_buf);
        // 2 byte head (len > 7) + 10 bytes
        block(tx.write_message(0, wire_weaver::Priority::NORMAL, &[0xAA; 10])).unwrap();
        assert!(pipe.bytes.borrow().is_empty());
        // 2 + 10 more do not fit, the first chunk goes out as is
        block(tx.write_message(0, wire_weaver::Priority::NORMAL, &[0xBB; 10])).unwrap();
        assert_eq!(pipe.bytes.borrow().len(), 12);
        block(tx.flush()).unwrap();
        assert_eq!(pipe.bytes.borrow().len(), 24);
        // does not fit even into an empty chunk
        assert_eq!(
            block(tx.write_message(0, wire_weaver::Priority::NORMAL, &[0xCC; 15])),
            Err(crate::transport::FramedError::Framing)
        );
        assert_eq!(pipe.bytes.borrow().len(), 24);

        let mut rx_buf = [0u8; 10 + OVERHEAD];
        let mut rx = Rx::new(pipe, &mut rx_buf);
        let got = drain(&mut rx);
        assert_eq!(got, [(0, vec![0xAA; 10]), (0, vec![0xBB; 10])]);
    }

    #[test]
    fn oversized_message_is_dropped() {
        let pipe = Pipe {
            read_chunk: 5,
            ..Pipe::default()
        };
        let mut tx_buf = [0u8; 64];
        let mut tx = Tx::new(pipe.clone(), &mut tx_buf);
        block(tx.write_message(0, wire_weaver::Priority::NORMAL, &[0xEE; 30])).unwrap();
        block(tx.write_message(1, wire_weaver::Priority::NORMAL, &[1, 2])).unwrap();
        block(tx.flush()).unwrap();

        // rx accepts up to 16 byte messages: the 30 byte one is skipped. There is no delimiter to
        // re-synchronize on, so what follows is garbage until the stream goes quiet and is reset,
        // i.e., a host must never send more than the device advertised.
        let mut rx_buf = [0u8; 16 + OVERHEAD];
        let mut rx = Rx::new(pipe.clone(), &mut rx_buf);
        assert_eq!(drain(&mut rx), []);
        rx.reset();
        block(tx.write_message(2, wire_weaver::Priority::NORMAL, &[3, 4])).unwrap();
        block(tx.flush()).unwrap();
        assert_eq!(drain(&mut rx), [(2, vec![3, 4])]);
    }

    /// The hello goes outside the framer on a stream (EVO-23): a host whose framer is of another generation (made-up
    /// generation 2 bytes around its hello) still has its hello read, at any read size, also when this framer has
    /// already cut some of the hello's bytes into junk; before a hello of this
    /// build, what an earlier session left (half a message) is dropped and what follows the hello is read; the
    /// device's hello goes out as the frozen bytes after what the framer held.
    #[test]
    fn hello_outside_the_framer() {
        use ww_link::{Hello, Kind, Role};
        let mut gen2 = Hello::new(Role::Host, 1, 0x55);
        gen2.generations.framer = 2;
        let this = Hello::new(Role::Host, 1, 0x56);
        for read_chunk in [1, 2, 5, 64] {
            let pipe = Pipe {
                read_chunk,
                ..Pipe::default()
            };
            {
                let mut bytes = pipe.bytes.borrow_mut();
                bytes.extend([0xF7, 0x01, 0x02]);
                bytes.extend(ww_link::hello::rtt::frame(&gen2));
                bytes.extend([0xF7, 0x03, 0x04]);
                // half of a 20 byte message of an earlier session (2 byte head), then this build's hello
                bytes.extend([0x08, 20, 1, 2, 3]);
                bytes.extend(ww_link::hello::rtt::frame(&this));
            }
            let mut tx_buf = [0u8; 64];
            let mut tx = Tx::new(pipe.clone(), &mut tx_buf);
            block(tx.write_message(0, wire_weaver::Priority::NORMAL, &[1, 2, 3])).unwrap();
            block(tx.flush()).unwrap();
            let mut rx_buf = [0u8; 64 + OVERHEAD];
            let mut rx = Rx::new(pipe.clone(), &mut rx_buf);
            let got = drain(&mut rx);
            // the generation 2 bytes may be cut into messages of this framer, which the link ignores before setup;
            // both hellos come whole, and only what follows the last one after it
            let hellos: Vec<_> = got
                .iter()
                .filter(|(k, _)| *k == Kind::Hello as u8)
                .map(|(_, b)| b.clone())
                .collect();
            assert_eq!(
                hellos,
                [gen2.to_bytes().to_vec(), this.to_bytes().to_vec()],
                "read_chunk = {read_chunk}"
            );
            assert_eq!(
                got.last(),
                Some(&(0, vec![1, 2, 3])),
                "read_chunk = {read_chunk}"
            );
            assert_eq!(
                got[got.len() - 2].0,
                Kind::Hello as u8,
                "read_chunk = {read_chunk}"
            );
        }

        let pipe = Pipe::default();
        let mut tx_buf = [0u8; 64];
        let mut tx = Tx::new(pipe.clone(), &mut tx_buf);
        let device = Hello::new(Role::Device, 1, 0x56);
        block(tx.write_message(Kind::Nop as u8, wire_weaver::Priority::NORMAL, &[])).unwrap();
        block(tx.write_hello(&device)).unwrap();
        let mut expected = vec![0x30, 0x30];
        expected.extend(ww_link::hello::rtt::frame(&device));
        assert_eq!(
            pipe.bytes.borrow().iter().copied().collect::<Vec<_>>(),
            expected
        );
    }
}

/// Async server with in-memory message transports: replies to default priority requests wait for the accumulation
/// window, a lone one as well; an urgent request's reply, immediate or deferred, is flushed at once (CLT-50, SRV-42).
mod async_server {
    use super::*;
    use crate::server::{Clock, Ready, Server};
    use crate::transport::{MessageRx, MessageTx};
    use core::cell::{Cell, RefCell};
    use core::task::Poll;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use wire_weaver::{EventOut, WireWeaverAsyncApiBackend};

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub(super) enum Out {
        Message(Kind),
        Flush,
    }

    type Queue = Rc<RefCell<VecDeque<(u8, Vec<u8>)>>>;
    type Log = Rc<RefCell<Vec<Out>>>;

    fn push(queue: &Queue, m: &Message<'_>) {
        let mut scratch = [0u8; 256];
        let (kind, payload) = m.encode(&mut scratch).unwrap();
        queue.borrow_mut().push_back((kind, payload.to_vec()));
    }

    struct Rx {
        queue: Queue,
        current: Option<(u8, Vec<u8>)>,
    }

    impl MessageRx for Rx {
        type Error = ();
        type Key = ();

        async fn wait_message(&mut self) -> Result<(), ()> {
            if self.current.is_none() {
                let next = self.queue.borrow_mut().pop_front();
                match next {
                    Some(m) => self.current = Some(m),
                    None => core::future::pending::<()>().await,
                }
            }
            Ok(())
        }

        fn message(&self) -> Option<((), u8, &[u8])> {
            self.current.as_ref().map(|(k, m)| ((), *k, m.as_slice()))
        }

        fn consume(&mut self) {
            self.current = None;
        }

        async fn wait_connected(&mut self) {}

        fn reset(&mut self) {}

        fn max_message_len(&self) -> usize {
            128
        }
    }

    struct Tx(Log);

    impl MessageTx for Tx {
        type Error = ();
        type Key = ();
        type PeerState = ();

        fn switch_to(&mut self, _to: (), _state: ()) {}

        async fn write_message(
            &mut self,
            kind: u8,
            _priority: wire_weaver::Priority,
            _message: &[u8],
        ) -> Result<(), ()> {
            self.0
                .borrow_mut()
                .push(Out::Message(Kind::from_repr(kind).unwrap()));
            Ok(())
        }

        async fn flush(&mut self) -> Result<(), ()> {
            self.0.borrow_mut().push(Out::Flush);
            Ok(())
        }

        fn reset(&mut self) {}
    }

    pub(super) struct FixedClock(pub(super) Instant);

    impl Clock for FixedClock {
        fn now(&self) -> Instant {
            self.0
        }

        async fn wait_until(&self, _at: Instant) {
            core::future::pending::<()>().await
        }
    }

    /// Echoes the request (seq and args) back as the reply.
    pub(super) struct Echo;

    impl WireWeaverAsyncApiBackend for Echo {
        type Medium = ();
        type Lock = wire_weaver::CriticalSectionRawMutex;

        async fn process_bytes<'a>(
            &mut self,
            _origin: &wire_weaver::CallContext,
            _out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
            _medium: (),
            data: &[u8],
            scratch: &'a mut [u8],
        ) -> Result<&'a [u8], ShrinkWrapError> {
            scratch[..data.len()].copy_from_slice(data);
            Ok(&scratch[..data.len()])
        }

        fn version(&self) -> FullVersion<'_> {
            FullVersion::new("test_api", Version::new(0, 3, 1))
        }
    }

    /// Handle everything that is ready now, without any timer firing.
    fn run_ready(server: &mut Server<'_, Tx, Rx, FixedClock>) {
        loop {
            let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) else {
                return;
            };
            embassy_futures::block_on(server.handle(ready, &mut Echo));
        }
    }

    /// Each reply takes 2 ms to write: twice the accumulation window, a fifth of a loopback turn.
    struct SlowTx {
        log: Log,
        now: Rc<Cell<Instant>>,
    }

    impl MessageTx for SlowTx {
        type Error = ();
        type Key = ();
        type PeerState = ();

        fn switch_to(&mut self, _to: (), _state: ()) {}

        async fn write_message(
            &mut self,
            kind: u8,
            _priority: wire_weaver::Priority,
            _message: &[u8],
        ) -> Result<(), ()> {
            self.now
                .set(Instant::from_micros(self.now.get().as_micros() + 2000));
            self.log
                .borrow_mut()
                .push(Out::Message(Kind::from_repr(kind).unwrap()));
            Ok(())
        }

        async fn flush(&mut self) -> Result<(), ()> {
            Ok(())
        }

        fn reset(&mut self) {}
    }

    struct SharedClock(Rc<Cell<Instant>>);

    impl Clock for SharedClock {
        fn now(&self) -> Instant {
            self.0.get()
        }

        /// As embassy-time's `Timer`: pending at its first poll, also when `at` has passed.
        async fn wait_until(&self, at: Instant) {
            embassy_futures::yield_now().await;
            if self.0.get() < at {
                core::future::pending::<()>().await
            }
        }
    }

    /// Two servers in one task, as a device with USB and a network has them, take turns at being asked first. One has
    /// a message ready at every turn. The other's reply still goes out when its accumulation window is over: a timer
    /// that is pending at its first poll would lose every turn to the message (SRV-111).
    #[test]
    #[cfg_attr(
        all(feature = "brief-link", not(feature = "std")),
        ignore = "brief-link ignores loopback tests"
    )]
    fn a_busy_server_does_not_hold_up_the_flush_of_another() {
        let now = Rc::new(Cell::new(Instant::from_millis(10)));
        let (busy_queue, queue) = (Queue::default(), Queue::default());
        let log = Log::default();
        let (mut scratch, mut event_scratch) = ([[0u8; 128]; 2], [[0u8; 128]; 2]);
        let [busy_scratch, scratch] = &mut scratch;
        let [busy_event_scratch, event_scratch] = &mut event_scratch;
        let rx = |queue: &Queue| Rx {
            queue: queue.clone(),
            current: None,
        };
        let busy_tx = SlowTx {
            log: Log::default(),
            now: now.clone(),
        };
        let mut busy = Server::new(
            config(),
            busy_tx,
            rx(&busy_queue),
            SharedClock(now.clone()),
            busy_scratch,
            busy_event_scratch,
        );
        let mut server = Server::new(
            config(),
            Tx(log.clone()),
            rx(&queue),
            SharedClock(now),
            scratch,
            event_scratch,
        );
        for queue in [&busy_queue, &queue] {
            push(queue, &get_device_info());
            push(
                queue,
                &link_setup(FullVersion::new("test_api", Version::new(0, 3, 0))),
            );
        }
        while let Poll::Ready(ready) = embassy_futures::poll_once(busy.wait()) {
            embassy_futures::block_on(busy.handle(ready, &mut Echo));
        }
        while let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) {
            embassy_futures::block_on(server.handle(ready, &mut Echo));
        }
        assert!(busy.is_up() && server.is_up());
        log.borrow_mut().clear();

        for seq in 0..100 {
            let data = &[1, 2, 3];
            push(
                &busy_queue,
                &Message::Loopback {
                    repeat: 1,
                    seq,
                    data,
                },
            );
        }
        push(
            &queue,
            &Message::Data {
                channel: 0,
                bytes: &[1, 0xA],
            },
        );
        let mut turns = 0;
        while log.borrow().last() != Some(&Out::Flush) {
            turns += 1;
            assert!(turns <= 4, "no flush in 4 turns: {:?}", log.borrow());
            embassy_futures::block_on(async {
                use embassy_futures::select::{Either, select};
                if turns % 2 == 0 {
                    match select(server.wait(), busy.wait()).await {
                        Either::First(ready) => server.handle(ready, &mut Echo).await,
                        Either::Second(ready) => busy.handle(ready, &mut Echo).await,
                    }
                } else {
                    match select(busy.wait(), server.wait()).await {
                        Either::First(ready) => busy.handle(ready, &mut Echo).await,
                        Either::Second(ready) => server.handle(ready, &mut Echo).await,
                    }
                }
            });
        }
        assert_eq!(*log.borrow(), [Out::Message(Kind::Data2), Out::Flush]);
    }

    /// A long loopback batch is answered over several turns, so another server of the same task is served in between
    /// (SRV-110); every reply is sent once, and the host's next message is answered after them. A transport that
    /// comes up again in the middle starts with nothing sent.
    #[test]
    #[cfg_attr(
        all(feature = "brief-link", not(feature = "std")),
        ignore = "brief-link ignores loopback tests"
    )]
    fn loopback_batch_leaves_turns() {
        let queue = Queue::default();
        let log = Log::default();
        let now = Rc::new(Cell::new(Instant::from_millis(10)));
        let mut scratch = [0u8; 128];
        let mut event_scratch = [0u8; 128];
        let rx = Rx {
            queue: queue.clone(),
            current: None,
        };
        let tx = SlowTx {
            log: log.clone(),
            now: now.clone(),
        };
        let clock = SharedClock(now);
        let mut server = Server::new(config(), tx, rx, clock, &mut scratch, &mut event_scratch);
        // the replies of each turn, until nothing is ready or `turns_max` were taken
        let turns = |server: &mut Server<'_, SlowTx, Rx, SharedClock>, turns_max: usize| {
            let mut turns = Vec::new();
            while turns.len() < turns_max
                && let Poll::Ready(ready) = embassy_futures::poll_once(server.wait())
            {
                embassy_futures::block_on(server.handle(ready, &mut Echo));
                turns.push(core::mem::take(&mut *log.borrow_mut()));
            }
            turns
        };
        let setup = |queue: &Queue| {
            push(queue, &get_device_info());
            push(
                queue,
                &link_setup(FullVersion::new("test_api", Version::new(0, 3, 0))),
            );
        };
        setup(&queue);
        turns(&mut server, usize::MAX);
        assert!(server.is_up());

        let batch = Message::Loopback {
            repeat: 12,
            seq: 7,
            data: &[1, 2, 3],
        };
        let request = Message::Data {
            channel: 0,
            bytes: &[1, 0xA],
        };
        push(&queue, &batch);
        push(&queue, &request);
        let replies: Vec<_> = turns(&mut server, usize::MAX)
            .into_iter()
            .filter(|turn| !turn.is_empty())
            .collect();
        let loopback = Out::Message(Kind::DeviceLoopback);
        let expected = [
            vec![loopback; 5],
            vec![loopback; 5],
            vec![loopback; 2],
            vec![Out::Message(Kind::Data2)],
        ];
        assert_eq!(replies, expected);

        push(&queue, &batch);
        turns(&mut server, 2);
        embassy_futures::block_on(server.handle(Ready::transport_down(), &mut Echo));
        server.rx_mut().consume();
        setup(&queue);
        push(&queue, &batch);
        let replies = turns(&mut server, usize::MAX).concat();
        assert_eq!(replies.iter().filter(|out| **out == loopback).count(), 12);
    }

    #[test]
    fn replies_flushed_by_priority() {
        let queue = Queue::default();
        let log = Log::default();
        let mut scratch = [0u8; 128];
        let mut event_scratch = [0u8; 128];
        let rx = Rx {
            queue: queue.clone(),
            current: None,
        };
        let mut server = Server::new(
            config(),
            Tx(log.clone()),
            rx,
            FixedClock(Instant::from_millis(10)),
            &mut scratch,
            &mut event_scratch,
        );
        push(&queue, &get_device_info());
        push(
            &queue,
            &link_setup(FullVersion::new("test_api", Version::new(0, 3, 0))),
        );
        run_ready(&mut server);
        assert!(server.is_up());
        log.borrow_mut().clear();

        // seq, then the 3-bit priority and the reserved bit (the high nibble of the next byte, EVO-76)
        let normal = (wire_weaver::Priority::NORMAL.level() << 5) | 0xA;
        let urgent = (wire_weaver::Priority::URGENT.level() << 5) | 0xB;
        // the highest batched level with the reserved bit set: still batched, the bit is ignored
        let batched_reserved = (3 << 5) | 0x10 | 0xA;

        // default priority, a lone request or back to back: the replies wait for the window
        for bytes in [
            &[1u8, normal][..],
            &[2, normal],
            &[3, normal],
            &[4, batched_reserved],
        ] {
            push(&queue, &Message::Data { channel: 0, bytes });
            run_ready(&mut server);
        }
        assert_eq!(*log.borrow(), [Out::Message(Kind::Data2); 4]);
        log.borrow_mut().clear();

        // an urgent request: its reply goes out at once, with what waited
        push(
            &queue,
            &Message::Data {
                channel: 0,
                bytes: &[5, urgent],
            },
        );
        run_ready(&mut server);
        assert_eq!(*log.borrow(), [Out::Message(Kind::Data2), Out::Flush]);
        log.borrow_mut().clear();

        // an event from the main loop waits for the accumulation window
        embassy_futures::block_on(server.send(&[0, 0x55])).unwrap();
        run_ready(&mut server);
        assert_eq!(*log.borrow(), [Out::Message(Kind::Data2)]);
        log.borrow_mut().clear();

        // deferred replies (generated `_send_return`) from outside `handle`: by the request's priority, to the
        // session of the request
        let connection = server.link().connection(0);
        let reply = |scratch: &mut [u8]| {
            scratch[..2].copy_from_slice(&[5, 0x77]);
            Ok(2)
        };
        embassy_futures::block_on(server.sink().send_reply_with(
            wire_weaver::Route::reply(wire_weaver::Priority::NORMAL, connection),
            reply,
        ))
        .unwrap();
        assert_eq!(*log.borrow(), [Out::Message(Kind::Data2)]);
        embassy_futures::block_on(server.sink().send_reply_with(
            wire_weaver::Route::reply(wire_weaver::Priority::URGENT, connection),
            reply,
        ))
        .unwrap();
        assert_eq!(
            *log.borrow(),
            [
                Out::Message(Kind::Data2),
                Out::Message(Kind::Data2),
                Out::Flush
            ]
        );
        log.borrow_mut().clear();

        // and the firmware can flush itself what waits
        embassy_futures::block_on(server.sink().send_reply_with(
            wire_weaver::Route::reply(wire_weaver::Priority::NORMAL, connection),
            reply,
        ))
        .unwrap();
        embassy_futures::block_on(server.sink().sink.flush()).unwrap();
        assert_eq!(*log.borrow(), [Out::Message(Kind::Data2), Out::Flush]);
    }

    /// A clock set by the test, whose timers fire once it has passed them.
    struct TestClock(Rc<core::cell::Cell<Instant>>);

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            self.0.get()
        }

        async fn wait_until(&self, at: Instant) {
            core::future::poll_fn(|_| {
                if self.0.get() >= at {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
            .await
        }
    }

    /// `wait_until` returns `Due` at the user's time, before the link's own deadline, and leaves the link alone
    #[test]
    fn wait_until_returns_due() {
        let queue = Queue::default();
        let log = Log::default();
        let mut scratch = [0u8; 128];
        let mut event_scratch = [0u8; 128];
        let now = Rc::new(core::cell::Cell::new(Instant::from_millis(10)));
        let rx = Rx {
            queue: queue.clone(),
            current: None,
        };
        let mut server = Server::new(
            config(),
            Tx(log.clone()),
            rx,
            TestClock(now.clone()),
            &mut scratch,
            &mut event_scratch,
        );
        push(&queue, &get_device_info());
        push(
            &queue,
            &link_setup(FullVersion::new("test_api", Version::new(0, 3, 0))),
        );
        while let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) {
            assert!(!ready.is_due());
            embassy_futures::block_on(server.handle(ready, &mut Echo));
        }
        assert!(server.is_up());
        log.borrow_mut().clear();

        let at = Instant::from_micros(10_500);
        assert!(embassy_futures::poll_once(server.wait_until(Some(at))).is_pending());
        now.set(at);
        let Poll::Ready(ready) = embassy_futures::poll_once(server.wait_until(Some(at))) else {
            panic!("not due");
        };
        assert!(ready.is_due());
        assert_eq!(
            embassy_futures::block_on(server.handle(ready, &mut Echo)),
            None
        );
        assert!(log.borrow().is_empty());
        assert!(server.is_up());

        // a time already past is due at once; None waits as wait() does
        assert!(
            embassy_futures::poll_once(server.wait_until(Some(Instant::from_millis(1)))).is_ready()
        );
        assert!(embassy_futures::poll_once(server.wait_until(None)).is_pending());
    }
}

#[test]
#[cfg_attr(
    all(feature = "brief-link", not(feature = "std")),
    ignore = "brief-link keeps nothing of the host"
)]
fn peer_meta_from_link_setup() {
    let now = Instant::from_millis(0);
    let mut link = DeviceLink::new(config(), 512);
    link.on_transport_up(now);
    let mut scratch = [0u8; 512];
    assert!(link.peer_meta().is_none());
    feed(&mut link, now, &get_device_info(), &mut scratch);
    drain(&mut link, now);
    let long_name = "a-program-with-a-very-long-name-that-gets-cut";
    let setup = Message::LinkSetup(LinkSetup {
        host_user_version: FullVersion::new("test_api", Version::new(0, 3, 0)),
        host_max_message_len: 1000,
        token: TOKEN,
        host_user_wire: Some(WIRE),
        client_meta: Some(ww_link::ClientMeta {
            program: long_name,
            app_version: "1.2.3",
            label: "",
            kind: ww_link::ClientKind::Gui,
            pid: 99,
            user: "roman",
            host: "pc1",
            purpose: None,
            instance_id: 5,
        }),
        host_model_wire: None,
    });
    feed(&mut link, now, &setup, &mut scratch);
    assert!(link.is_up());
    let meta = link.peer_meta().expect("host sent its meta");
    assert_eq!(
        meta.program.as_str(),
        &long_name[..crate::link::PeerMeta::STR_LEN]
    );
    assert_eq!(meta.user.as_str(), "roman");
    assert_eq!(meta.host.as_str(), "pc1");
    assert_eq!(meta.kind, Some(ww_link::ClientKind::Gui));
    assert_eq!((meta.pid, meta.instance_id), (99, 5));
}

/// The hello goes outside the framer both ways (EVO-23): a host whose framer is of another generation (here a
/// made-up generation 2 head the device's framer can't read) still gets the device's hello in its frozen frame and
/// nothing else, so it can name the framer as what differs. A hello of the same generations then starts a new
/// session as before: what the framer held of the previous one (half a split message) is dropped.
#[test]
fn hello_outside_the_framer() {
    const PACKET: usize = 64;
    let mut tx_frame = [0u8; PACKET];
    let mut rx = crate::RxBuffer::<PACKET, 256>::new();
    let mut scratch = [0u8; 128];
    let mut event_scratch = [0u8; 128];
    let mut sent = Packets::default();
    let mut backend = EchoBackend;
    let now = Instant::from_millis(10);
    let mut server = blocking::Server::new(
        config(),
        &mut sent,
        &mut tx_frame,
        rx.assembly_buf(PACKET),
        &mut scratch,
        &mut event_scratch,
    )
    .with_medium(7u8);
    server.on_transport_up(now);

    // a framer generation 2 host: its hello in the frozen frame, then a frame of its own making
    let mut gen2 = Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN);
    gen2.generations.framer = 2;
    server.on_packet(now, &ww_link::hello::usb::frame(&gen2), &mut backend);
    server.on_packet(now, &[0xF7, 0x01, 0x02, 0x03, 0x04], &mut backend);
    assert!(!server.is_up());

    // half a split message of an earlier session, then a hello of this build: a new session
    let long = [7u8; 100];
    let mut host_tx = [0u8; PACKET];
    let mut tx = TxFramer::<UsbFraming>::new(&mut host_tx);
    assert_eq!(tx.write(Kind::Data0 as u8, &long), Ok(false));
    let len = tx.flush();
    server.on_packet(now, &host_tx[..len], &mut backend);
    let hello = Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN + 1);
    server.on_packet(now, &ww_link::hello::usb::frame(&hello), &mut backend);
    let mut host = Host {
        tx_buf: [0; 16],
        rx_buf: [0; 512],
    };
    let setup = Message::LinkSetup(LinkSetup {
        host_user_version: FullVersion::new("test_api", Version::new(0, 3, 0)),
        host_max_message_len: 1000,
        token: TOKEN + 1,
        client_meta: None,
        host_user_wire: Some(WIRE),
        host_model_wire: None,
    });
    let mut event = None;
    for p in host.packets(&[setup]) {
        event = server.on_packet(now, &p, &mut backend).or(event);
    }
    assert_eq!(event, Some(LinkEvent::Up));

    // the device's packets: Nop, its hello alone in the frozen frame (no DeviceInfo for the generation 2 host);
    // then Nop, hello, DeviceInfo, LinkReady for the second one
    let device = |token| {
        ww_link::hello::usb::frame(&Hello::new(
            Role::Device,
            ww_client_server::GENERATION,
            token,
        ))
        .to_vec()
    };
    assert_eq!(sent.0[1], device(TOKEN));
    assert_eq!(sent.0[3], device(TOKEN + 1));
    let kinds: Vec<Kind> = host.messages(&sent.0).iter().map(|(k, _)| *k).collect();
    assert_eq!(
        kinds,
        [
            Kind::Nop,
            Kind::Hello,
            Kind::Nop,
            Kind::Hello,
            Kind::DeviceInfo,
            Kind::LinkReady
        ]
    );
}

/// A request a backend rewrote into a mount slot (SRV-82) goes on from the end of the scratch, the rest for the reply;
/// none, an empty one or one outside of the scratch leaves the request as it is.
#[test]
fn a_request_into_a_mount_moves_to_the_end_of_scratch() {
    let request = [9u8, 9];
    let mut scratch = [0u8; 8];
    let into = crate::into_mount(&request, &mut scratch, |_, buf| {
        buf[..3].copy_from_slice(&[1, 2, 3]);
        Ok(Some(&buf[..3]))
    });
    assert_eq!(into.request, [1, 2, 3]);
    assert_eq!(into.scratch.len(), 5);
    assert!(!into.is_too_long);
    static FOREIGN: [u8; 2] = [7, 7];
    for rewrite in [None, Some(0), Some(1), Some(2)] {
        let mut scratch = [0u8; 8];
        let into = crate::into_mount(&request, &mut scratch, |_, buf| match rewrite {
            None => Ok(None),
            Some(0) => Ok(Some(&buf[..0])),
            Some(1) => Ok(Some(&FOREIGN[..])),
            Some(_) => Err(ShrinkWrapError::OutOfBoundsWriteRawSlice),
        });
        assert_eq!(into.request, request);
        assert_eq!(into.scratch.len(), 8);
        assert_eq!(into.is_too_long, rewrite == Some(2));
    }
}

/// [EchoBackend] whose `global_into_mount` takes the request `[6, 0x4A]` into a mount as `[6, 0x4C, 0x4D]` (SRV-82).
struct Rerouting;

impl WireWeaverApiBackend for Rerouting {
    type Medium = u8;

    fn process_bytes<'a>(
        &mut self,
        origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::BlockingEventQueue<'_>,
        medium: u8,
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        EchoBackend.process_bytes(origin, out, medium, data, scratch)
    }

    fn version(&self) -> FullVersion<'_> {
        EchoBackend.version()
    }

    fn global_into_mount<'b>(
        &self,
        request: &[u8],
        buf: &'b mut [u8],
    ) -> Result<Option<&'b [u8]>, ShrinkWrapError> {
        if request == [6, 0x4B] {
            return Err(ShrinkWrapError::OutOfBoundsWriteRawSlice);
        }
        if request != [6, 0x4A] {
            return Ok(None);
        }
        let rewritten = buf
            .get_mut(..3)
            .ok_or(ShrinkWrapError::OutOfBoundsWriteRawSlice)?;
        rewritten.copy_from_slice(&[6, 0x4C, 0x4D]);
        Ok(Some(rewritten))
    }
}

/// The blocking server asks the backend for a request into a mount before dispatch (SRV-82).
#[test]
fn blocking_server_routes_a_global_path_into_a_mount() {
    const PACKET: usize = 16;
    let mut tx_frame = [0u8; PACKET];
    let mut rx = crate::RxBuffer::<PACKET, 128>::new();
    let mut scratch = [0u8; 128];
    let mut event_scratch = [0u8; 128];
    let mut sent = Packets::default();
    let mut host = Host {
        tx_buf: [0; 16],
        rx_buf: [0; 512],
    };
    let mut backend = Rerouting;
    let mut now = Instant::from_millis(10);
    {
        let mut server = blocking::Server::new(
            config(),
            &mut sent,
            &mut tx_frame,
            rx.assembly_buf(PACKET),
            &mut scratch,
            &mut event_scratch,
        )
        .with_medium(7u8);
        server.on_transport_up(now);
        let host_version = FullVersion::new("test_api", Version::new(0, 3, 0));
        for p in host.packets(&[Message::Nop, get_device_info(), link_setup(host_version)]) {
            server.on_packet(now, &p, &mut backend);
        }
        let requests = [
            Message::Data {
                channel: 0,
                bytes: &[6, 0x4A],
            },
            Message::Data {
                channel: 0,
                bytes: &[1, 0x4A],
            },
            Message::Data {
                channel: 0,
                bytes: &[6, 0x4B],
            },
        ];
        for p in host.packets(&requests) {
            server.on_packet(now, &p, &mut backend);
        }
        now = now + ACC;
        server.poll(now);
    }
    let received = host.messages(&sent.0);
    let events: Vec<Event<'_>> = received
        .iter()
        .filter(|(kind, _)| *kind == Kind::Data2)
        .map(|(_, bytes)| Event::from_ww_bytes(bytes).unwrap())
        .collect();
    assert_eq!(events.len(), 3);
    let error = events[2].result.as_ref().expect_err("it doesn't fit");
    assert_eq!(
        error.err_seq(),
        ww_client_server::err_seq::MOUNT_REQUEST_TOO_LONG
    );
    assert_eq!(events[0].seq, UVlq32(6));
    assert!(
        matches!(&events[0].result, Ok(EventKind::Value { data }) if data.0 == [0x4C, 0x4D]),
        "the rewritten request"
    );
    assert!(matches!(&events[1].result, Ok(EventKind::Value { data }) if data.0 == [0x4A]));
}

/// Packets of several senders, each tagged with its key, read in the order queued.
struct KeyedSource {
    packets: std::collections::VecDeque<(u8, Vec<u8>)>,
}

impl crate::PacketSource for KeyedSource {
    type Error = ();
    type Framing = UsbFraming;
    type Key = u8;

    fn max_packet_len(&self) -> usize {
        8
    }

    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, u8), ()> {
        let (key, packet) = self.packets.pop_front().ok_or(())?;
        buf[..packet.len()].copy_from_slice(&packet);
        Ok((packet.len(), key))
    }

    async fn wait_connected(&mut self) {}
}

/// 8-byte packets of `message` from one sender.
fn packets_of(user_kind: u8, message: &[u8]) -> Vec<Vec<u8>> {
    let mut buf = [0u8; 8];
    let mut tx = TxFramer::<UsbFraming>::new(&mut buf);
    let mut packets = Vec::new();
    while !tx.write(user_kind, message).unwrap() {
        let len = tx.flush();
        packets.push(tx.buf()[..len].to_vec());
    }
    let len = tx.flush();
    packets.push(tx.buf()[..len].to_vec());
    packets
}

#[test]
fn keyed_source_reassembles_interleaved_senders() {
    use crate::transport::{FramedRx, MessageRx};

    let a: Vec<u8> = (0..20).collect();
    let b: Vec<u8> = (100..120).collect();
    let (pa, pb) = (packets_of(5, &a), packets_of(6, &b));
    assert!(pa.len() > 1, "the message is split");
    let mut packets = std::collections::VecDeque::new();
    for i in 0..pa.len().max(pb.len()) {
        if let Some(p) = pa.get(i) {
            packets.push_back((1, p.clone()));
        }
        if let Some(p) = pb.get(i) {
            packets.push_back((2, p.clone()));
        }
    }
    let mut assembly = [0u8; 2 * 32 + 8];
    let mut rx: FramedRx<'_, KeyedSource, ww_tap::NoTap, RxFramer<'_, UsbFraming, u8, 2>> =
        FramedRx::with_slots(KeyedSource { packets }, &mut assembly, 32);
    assert_eq!(rx.max_message_len(), 32);
    let mut got = Vec::new();
    while embassy_futures::block_on(rx.wait_message()).is_ok() {
        let (_, kind, message) = rx.message().expect("a message is ready");
        got.push((kind, message.to_vec()));
        rx.consume();
    }
    got.sort();
    assert_eq!(got, vec![(5, a), (6, b)]);
    assert_eq!(rx.slot_stats(), ww_framer::SlotStats::default());
}
