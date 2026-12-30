//! Live link handover (CLT-44): what a direct holder's event loop hands to the ww hub so the hub goes on with the
//! same link, the device never seeing a reconnect. A [HandoverOwned] is the link's residual in two parts:
//!
//! - [LinkResidualOwned]: everything about the link itself (token, `DeviceInfo`, seqs, requests in flight, streams,
//!   observed levels, ping timers), the same on every medium: any event loop goes on from it, whichever medium it
//!   runs on;
//! - [MediumResidualOwned]: a kind tag and bytes only the medium of that kind reads (for USB its endpoints and what
//!   its framers hold between frames): the medium that takes the link over decodes them, nothing else looks inside.
//!
//! Both are internal state between two builds of the same `wire_weaver_client` minor ([same_minor]), not a stable
//! wire contract: they may change in any release.

use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::{DeserializeShrinkWrapOwned, SerializeShrinkWrapOwned};
use ww_client_server::extended::ExtendedKindOwned;
use ww_client_server::mount::{ApiTag, MOUNT_LAYERS_MAX};
use ww_client_server::{RequestKindOwned, RequestOwned};

/// This crate's version: a handover is adopted by the same major.minor ([same_minor]).
pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Longest the hub takes over `Adopt::commit` (opening the device, waiting for its claim): it answers within this,
/// an error when the open didn't finish. The holder waits [ADOPT_COMMIT_WAIT] for that answer, so it learns the
/// outcome instead of guessing it, and a hub that dies meanwhile is known by its connection closing.
pub const ADOPT_COMMIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long the holder waits for the hub's answer to `Adopt::commit`: [ADOPT_COMMIT_TIMEOUT] and a second for the
/// answer to arrive.
pub const ADOPT_COMMIT_WAIT: std::time::Duration =
    ADOPT_COMMIT_TIMEOUT.saturating_add(std::time::Duration::from_secs(1));

/// Longest handover accepted: far above a real one (a few kB with every seq in flight).
pub const MAX_SNAPSHOT_LEN: usize = 256 * 1024;
const MAX_PATH_LEN: usize = 64;
const MAX_STREAMS: usize = 4096;
const MAX_LEVELS: usize = 4096;
const MAX_FULL_ONLY: usize = 1024;
/// Largest seq number a residual may carry, as [ClientConfig::max_seq](crate::ClientConfig::max_seq) allows (a seq
/// takes up to 5 bytes on the wire).
const MAX_SEQ: u32 = u32::MAX >> 4;
/// Most requests in flight a residual may carry.
const MAX_IN_FLIGHT: usize = 1 << 16;

/// The holder's link to its device, taken while the link is paused (nothing goes out, nothing is being received):
/// what `Adopt::prepare` takes.
#[derive_shrink_wrap(owned, derive(Clone, Debug, PartialEq))]
pub struct HandoverOwned {
    /// `wire_weaver_client` version of the holder: adopted only by a hub of the same major.minor
    pub client_version: String,
    /// The device's key in the hub (`usb:<vid>:<pid>:<serial>`, `usbsim:<path>`)
    pub key: String,
    pub link: LinkResidualOwned,
    pub medium: MediumResidualOwned,
}

/// The link, without anything of the medium it runs on: any event loop goes on from it.
#[derive_shrink_wrap(owned, derive(Clone, Debug, PartialEq))]
pub struct LinkResidualOwned {
    /// Link setup token of the link
    pub token: u64,
    /// The device's `DeviceInfo` message, as received at link setup
    pub device_info: Vec<u8>,
    /// Milliseconds until the next ping is due
    pub ping_in_ms: u32,
    /// Milliseconds since the device sent anything
    pub last_rx_ms_ago: u32,
    pub next_seq: u32,
    pub max_seq: u32,
    /// Seq numbers in use: requests waiting for their answer, and timed out ones within the late reply window
    pub in_flight: Vec<u32>,
    /// Traits the device only takes with a `GlobalFull` path (API-20): `ww_global` id, major, minor
    pub full_only: Vec<TraitIdOwned>,
    /// Streams the holder has open on the device, by path, without the ones in [Self::streams_in_slots]
    pub streams: Vec<Vec<u32>>,
    /// Observed trait levels: the `Observe` request (seq 0) as last sent for each
    pub observed: Vec<Vec<u8>>,
    /// Streams the holder has open in mount slots that check which API a request was built for (SRV-129): a request
    /// about one without its tags is refused. A hub that doesn't know the field skips it, so a link that needs it is
    /// handed over with `Adopt::prepare_in_slots`, see [HandoverOwned::is_in_slots]
    #[default = Default::default()]
    pub streams_in_slots: Vec<SlotStreamOwned>,
}

/// A stream open in a mount slot, see [LinkResidualOwned::streams_in_slots].
#[derive_shrink_wrap(owned, derive(Clone, Debug, PartialEq))]
pub struct SlotStreamOwned {
    pub path: Vec<u32>,
    /// The API of each slot on the way, the outermost first. A path is listed once per API it was opened for: a handle
    /// of a module that is gone may still be around
    pub tags: Vec<ApiTag>,
}

/// What the medium the link ran on leaves for the medium that takes it over: only a medium of `kind` reads `bytes`.
#[derive_shrink_wrap(owned, derive(Clone, Debug, PartialEq, Eq))]
pub struct MediumResidualOwned {
    pub kind: MediumKindOwned,
    pub bytes: Vec<u8>,
}

/// The medium a [MediumResidualOwned] is of.
#[derive_shrink_wrap(owned, derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum MediumKindOwned {
    /// A real USB device (Linux): its interface and endpoints, and what the framers hold between frames
    Usb,
    /// A simulated one on a local socket ([crate::usb_sim]): the same, without endpoints
    UsbSim,
}

impl MediumKindOwned {
    /// The scheme of the device keys of this medium in the hub.
    pub fn scheme(&self) -> Option<&'static str> {
        match self {
            MediumKindOwned::Usb => Some("usb"),
            MediumKindOwned::UsbSim => Some("usbsim"),
            // a medium of a later build
            MediumKindOwned::Unknown(_) => None,
        }
    }
}

#[derive_shrink_wrap(owned, derive(Copy, Clone, Debug, PartialEq, Eq))]
pub struct TraitIdOwned {
    pub id: u32,
    pub major: u32,
    pub minor: u32,
}

/// A random non-zero-most-of-the-time id (an adoption's), from the same sources as a link setup token.
pub fn random_id() -> u64 {
    crate::event_loop::core::new_setup_token()
}

/// Whether a hub built with `wire_weaver_client` `hub_version` may adopt a link of `holder_version`: the same
/// major.minor (the residual is internal state, see the module docs).
pub fn same_minor(holder_version: &str, hub_version: &str) -> bool {
    match (
        semver::Version::parse(holder_version),
        semver::Version::parse(hub_version),
    ) {
        (Ok(a), Ok(b)) => a.major == b.major && a.minor == b.minor,
        _ => false,
    }
}

impl HandoverOwned {
    pub fn encode(&self) -> Result<Vec<u8>, crate::Error> {
        Ok(self.to_ww_bytes_owned()?)
    }

    /// Decodes a handover another process sent and checks every size and count in it ([Self::check]).
    pub fn decode(bytes: &[u8]) -> Result<HandoverOwned, String> {
        if bytes.len() > MAX_SNAPSHOT_LEN {
            return Err(format!("handover of {} bytes", bytes.len()));
        }
        let h = HandoverOwned::from_ww_bytes_owned(bytes).map_err(|e| format!("{e:?}"))?;
        h.check()?;
        Ok(h)
    }

    /// Whether the link has streams or observed levels in mount slots that check which API a request was built for: a
    /// hub that doesn't know them would lose them, so only one that does may take the link (SRV-129).
    pub fn is_in_slots(&self) -> bool {
        !self.link.streams_in_slots.is_empty()
            || self.link.observed.iter().any(|request| is_in_slot(request))
    }

    /// Bounds both residuals, see [LinkResidualOwned::check] and [MediumResidualOwned::check].
    pub fn check(&self) -> Result<(), String> {
        self.link.check()?;
        self.medium.check()
    }
}

/// Whether `request` says for which API in a mount slot it was built.
fn is_in_slot(request: &[u8]) -> bool {
    let Ok(request) = RequestOwned::from_ww_bytes_owned(request) else {
        return false;
    };
    matches!(&request.kind, RequestKindOwned::Extended { op }
        if matches!(**op, ExtendedKindOwned::InMount { .. }))
}

/// Open streams as [LinkResidualOwned::streams] and [LinkResidualOwned::streams_in_slots] list them, from their paths
/// and tags.
#[cfg_attr(
    not(feature = "hub"),
    allow(dead_code, reason = "only used with the `hub` feature")
)]
pub(crate) fn split_streams(
    open: Vec<(Vec<u32>, Vec<ApiTag>)>,
) -> (Vec<Vec<u32>>, Vec<SlotStreamOwned>) {
    let (mut streams, mut in_slots) = (vec![], vec![]);
    for (path, tags) in open {
        match tags.is_empty() {
            true => streams.push(path),
            false => in_slots.push(SlotStreamOwned { path, tags }),
        }
    }
    (streams, in_slots)
}

impl LinkResidualOwned {
    /// The device's `DeviceInfo`.
    pub fn device_info(&self) -> Result<ww_link::DeviceInfoOwned, String> {
        ww_link::DeviceInfoOwned::from_ww_bytes_owned(&self.device_info)
            .map_err(|e| format!("device info: {e:?}"))
    }

    /// Bounds every size and count against the device's `DeviceInfo`, so that a residual from another process can't
    /// make the hub allocate much or hold state the link can't have.
    pub fn check(&self) -> Result<(), String> {
        let info = self.device_info()?;
        if info.token != self.token || self.token == 0 {
            return Err("token doesn't match the device info".into());
        }
        if self.max_seq == 0 || self.max_seq > MAX_SEQ {
            return Err(format!("max seq {}", self.max_seq));
        }
        if self.next_seq == 0 || self.next_seq > self.max_seq {
            return Err(format!("next seq {}", self.next_seq));
        }
        if self.in_flight.len() > (self.max_seq as usize).min(MAX_IN_FLIGHT) {
            return Err(format!("{} seqs in flight", self.in_flight.len()));
        }
        let mut seen = std::collections::HashSet::new();
        for seq in &self.in_flight {
            if *seq == 0 || *seq > self.max_seq || !seen.insert(*seq) {
                return Err(format!("seq {seq} in flight"));
            }
        }
        if self.full_only.len() > MAX_FULL_ONLY {
            return Err(format!("{} full-path traits", self.full_only.len()));
        }
        let in_slots = &self.streams_in_slots;
        let mut paths = self.streams.iter().chain(in_slots.iter().map(|s| &s.path));
        if self.streams.len().saturating_add(in_slots.len()) > MAX_STREAMS
            || paths.any(|p| p.len() > MAX_PATH_LEN)
        {
            return Err("too many streams, or a path too long".into());
        }
        if let Some(stream) = in_slots
            .iter()
            .find(|s| s.tags.is_empty() || s.tags.len() > MOUNT_LAYERS_MAX)
        {
            return Err(format!(
                "a stream in {} mount slots at {:?}",
                stream.tags.len(),
                stream.path
            ));
        }
        if self.observed.len() > MAX_LEVELS
            || self
                .observed
                .iter()
                .any(|r| r.len() > info.dev_max_message_len as usize + 5)
        {
            return Err(
                "too many observed levels, or a request longer than the device takes".into(),
            );
        }
        Ok(())
    }
}

impl MediumResidualOwned {
    /// Has the medium of [Self::kind] decode and bound its bytes: an error for a medium this build doesn't have.
    /// A partial message is bounded only by the wire's `u32` here: the medium bounds it by the host's limit when it
    /// takes the link over.
    pub fn check(&self) -> Result<(), String> {
        #[cfg(any(feature = "usb", feature = "local_socket"))]
        let max_message_len = u32::MAX as usize;
        match self.kind {
            #[cfg(feature = "usb")]
            MediumKindOwned::Usb => {
                crate::usb::UsbResidualOwned::decode(self, max_message_len).map(drop)
            }
            #[cfg(feature = "local_socket")]
            MediumKindOwned::UsbSim => {
                crate::usb_sim::UsbSimResidualOwned::decode(self, max_message_len).map(drop)
            }
            ref kind => Err(format!("a medium this build doesn't have: {kind:?}")),
        }
    }

    /// The bytes, if they are of `kind`.
    #[cfg_attr(
        not(any(feature = "usb", feature = "local_socket")),
        allow(
            dead_code,
            reason = "only used with the `usb` or `local_socket` features"
        )
    )]
    pub(crate) fn of(&self, kind: MediumKindOwned) -> Result<&[u8], String> {
        if self.kind == kind {
            Ok(&self.bytes)
        } else {
            Err(format!(
                "a {:?} medium can't take the link of a {:?} one",
                kind, self.kind
            ))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::client::mount_tags::tests::tag;
    use ww_version::{ApiHashPair, CompactVersion, FullVersion, GlobalTypeId, Version};

    pub(crate) fn link() -> LinkResidualOwned {
        let info = ww_link::DeviceInfo {
            dev_link_version: ww_link::LINK_VERSION,
            api_model_version: CompactVersion::new(GlobalTypeId::new(513), 0, 2, 0),
            user_api_version: FullVersion::new("test", Version::new(0, 1, 3)),
            hash: ApiHashPair::empty(),
            dev_max_message_len: 512,
            packet_accumulation_time_us: 500,
            token: 7,
            image_facts: Default::default(),
            user_api_wire: Some(ww_version::WireVersion::new(1, 0)),
            request_context: false,
            rx_frames: 0,
        };
        LinkResidualOwned {
            token: 7,
            device_info: info.make_owned().to_ww_bytes_owned().unwrap(),
            ping_in_ms: 1000,
            last_rx_ms_ago: 3,
            next_seq: 5,
            max_seq: 1024,
            in_flight: vec![3, 4],
            full_only: vec![],
            streams: vec![vec![1, 2]],
            observed: vec![],
            streams_in_slots: vec![],
        }
    }

    /// The link residual as builds before SRV-129 have it.
    #[derive_shrink_wrap(owned, derive(Clone, Debug, PartialEq))]
    struct LinkResidualBeforeOwned {
        token: u64,
        device_info: Vec<u8>,
        ping_in_ms: u32,
        last_rx_ms_ago: u32,
        next_seq: u32,
        max_seq: u32,
        in_flight: Vec<u32>,
        full_only: Vec<TraitIdOwned>,
        streams: Vec<Vec<u32>>,
        observed: Vec<Vec<u8>>,
    }

    fn before() -> LinkResidualBeforeOwned {
        let l = link();
        LinkResidualBeforeOwned {
            token: l.token,
            device_info: l.device_info,
            ping_in_ms: l.ping_in_ms,
            last_rx_ms_ago: l.last_rx_ms_ago,
            next_seq: l.next_seq,
            max_seq: l.max_seq,
            in_flight: l.in_flight,
            full_only: l.full_only,
            streams: l.streams,
            observed: l.observed,
        }
    }

    pub(crate) fn handover(link: LinkResidualOwned) -> HandoverOwned {
        HandoverOwned {
            client_version: CLIENT_VERSION.into(),
            key: "usbsim:/tmp/dev.sock".into(),
            link,
            medium: MediumResidualOwned {
                kind: MediumKindOwned::UsbSim,
                bytes: vec![],
            },
        }
    }

    /// An `Observe` request as [LinkResidualOwned::observed] keeps it, in the slots with `tags`.
    pub(crate) fn observe(tags: &[ApiTag]) -> Vec<u8> {
        let cfg = Box::new(ww_client_server::observe::ObserveRequestOwned {
            entries: vec![],
            patch: false,
            budget: None,
        });
        let kind = RequestKindOwned::Observe { cfg };
        let request = RequestOwned {
            seq: wire_weaver::shrink_wrap::UVlq32Backfill(0),
            priority: ww_client_server::Priority::NORMAL.to_wire(),
            context: None,
            path_kind: ww_client_server::PathKindOwned::Absolute { path: vec![] },
            kind: tags
                .iter()
                .rev()
                .fold(kind, |kind, tag| kind.in_mount(*tag)),
        };
        request.to_ww_bytes_owned().unwrap()
    }

    /// Without slots a holder and a hub meet as before, whichever of the two is the older build.
    #[test]
    fn a_link_without_slots_is_read_by_builds_before_and_after() {
        let new = LinkResidualOwned::from_ww_bytes_owned(&before().to_ww_bytes_owned().unwrap());
        assert_eq!(new.unwrap(), link());
        let old =
            LinkResidualBeforeOwned::from_ww_bytes_owned(&link().to_ww_bytes_owned().unwrap());
        assert_eq!(old.unwrap(), before());
        assert!(!handover(link()).is_in_slots());
    }

    #[test]
    fn streams_in_slots_are_listed_with_their_tags() {
        let (one, two) = (tag(1), tag(2));
        let open = vec![
            (vec![7], vec![]),
            (vec![0, 1, 2], vec![one]),
            (vec![0, 1, 2], vec![two]),
        ];
        let (streams, streams_in_slots) = split_streams(open);
        let in_slot = |tag| SlotStreamOwned {
            path: vec![0, 1, 2],
            tags: vec![tag],
        };
        assert_eq!(streams, [vec![7]]);
        assert_eq!(streams_in_slots, [in_slot(one), in_slot(two)]);

        let l = LinkResidualOwned {
            streams,
            streams_in_slots,
            ..link()
        };
        l.check().unwrap();
        let read = LinkResidualOwned::from_ww_bytes_owned(&l.to_ww_bytes_owned().unwrap());
        assert_eq!(read.unwrap(), l);
        assert!(handover(l).is_in_slots());
    }

    #[test]
    fn an_observed_level_in_a_slot_needs_a_hub_that_knows_slots() {
        let observes = |request| {
            handover(LinkResidualOwned {
                observed: vec![request],
                ..link()
            })
        };
        assert!(!observes(observe(&[])).is_in_slots());
        assert!(observes(observe(&[tag(1)])).is_in_slots());
    }

    #[test]
    fn link_round_trip_and_bounds() {
        let l = link();
        assert_eq!(
            LinkResidualOwned::from_ww_bytes_owned(&l.to_ww_bytes_owned().unwrap()).unwrap(),
            l
        );
        l.check().unwrap();
        let bad = |f: &dyn Fn(&mut LinkResidualOwned)| {
            let mut l = link();
            f(&mut l);
            l.check().unwrap_err()
        };
        bad(&|l| l.in_flight.push(3));
        bad(&|l| l.in_flight.push(2000));
        bad(&|l| l.next_seq = 0);
        bad(&|l| l.token = 8);
        bad(&|l| l.streams.push(vec![0; 65]));
        let in_slot = |path: Vec<u32>, tags| SlotStreamOwned { path, tags };
        bad(&|l| l.streams_in_slots = vec![in_slot(vec![0; 65], vec![tag(1)])]);
        bad(&|l| l.streams_in_slots = vec![in_slot(vec![1], vec![])]);
        bad(&|l| l.streams_in_slots = vec![in_slot(vec![1], vec![tag(1); MOUNT_LAYERS_MAX + 1])]);
        bad(&|l| l.streams_in_slots = vec![in_slot(vec![1], vec![tag(1)]); MAX_STREAMS]);
        bad(&|l| l.device_info.truncate(3));
        bad(&|l| l.max_seq = u32::MAX);
        assert!(same_minor("0.5.1", "0.5.7"));
        assert!(!same_minor("0.5.1", "0.6.0"));
        assert!(!same_minor("x", "0.5.0"));
    }

    #[test]
    fn a_medium_reads_only_its_own_bytes() {
        let m = MediumResidualOwned {
            kind: MediumKindOwned::Usb,
            bytes: vec![1, 2, 3],
        };
        assert_eq!(m.of(MediumKindOwned::Usb).unwrap(), &[1, 2, 3]);
        assert!(m.of(MediumKindOwned::UsbSim).is_err());
        let later = MediumResidualOwned {
            kind: MediumKindOwned::Unknown(9),
            bytes: vec![],
        };
        assert!(later.check().is_err());
        assert!(HandoverOwned::decode(&[0; 3]).is_err());
    }
}
