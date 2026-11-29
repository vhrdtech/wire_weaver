//! API of a packet dissector: it sorts the packets of a capture into flows, and a host addresses each flow by what it
//! is (protocol, endpoints, first-seen time) rather than by the index the device happened to give it.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_si::origins::DeviceMicros;
use ww_si::units::Packet;
use ww_si::{Bytes, Fixed, prefix::One};

// --8<-- [start:root]
/// A packet dissector.
#[ww_api_root]
trait Dissector {
    /// Flows in the order the device met them; an index is reused after its flow is removed.
    ww_impl!(flow[]: Flow);
    /// Flows by protocol, endpoints and the time they were first seen.
    keyed!(flow by FlowKey);
    /// Reads the capture again, newest flow first.
    #[effect(edit)]
    fn replay();
    // --8<-- [end:root]
    // --8<-- [start:detector]
    /// Bytes each capture detector has seen.
    property!(ro detector[]: Bytes<u64>);
    /// Detectors by the name they were configured with.
    keyed!(detector by DetectorName<'i>);
    // --8<-- [end:detector]
    // --8<-- [start:root_end]
}
// --8<-- [end:root_end]

// --8<-- [start:flow]
/// One flow of the capture.
#[ww_trait]
trait Flow {
    /// Bytes of every packet of the flow so far.
    property!(ro bytes: Bytes<u64>);
    /// Packets of the flow so far.
    property!(ro packets: Fixed<Packet, One, u32>);
}
// --8<-- [end:flow]

// --8<-- [start:key]
/// What identifies a flow: the same traffic has the same key whatever index it gets.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct FlowKey {
    pub proto: Proto,
    pub src: Endpoint,
    pub dst: Endpoint,
    /// When the device saw the flow's first packet, on its own clock.
    pub first_seen: DeviceMicros<u64>,
}
// --8<-- [end:key]

/// Transport protocol of a flow.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone, Copy), ww_repr = nib)]
pub enum Proto {
    Tcp,
    Udp,
}

/// One end of a flow.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Endpoint {
    /// IPv4 address bytes as the packet carries them, a raw protocol field.
    pub addr: [u8; 4],
    pub port: Port,
}

/// A TCP or UDP port number.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Debug, PartialEq, Eq, Clone, Copy)
)]
pub struct Port(pub u16);

// --8<-- [start:name_key]
/// Name of a capture detector: borrowed on the device, `DetectorNameOwned` where a host keeps it.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, PartialEq, Eq, Clone))]
pub struct DetectorName<'i>(pub &'i str);
// --8<-- [end:name_key]
