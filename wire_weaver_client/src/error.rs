use std::fmt::{Debug, Display, Formatter};
use wire_weaver::prelude::DeserializeShrinkWrapOwned;
use ww_client_server::ErrorKindOwned;
use ww_version::{FullVersionOwned, WireVersion};

use crate::DeviceInfo;
use crate::detail::CommonReply;
use exact_units::Bytes;
use wire_weaver::call::ErrorKind as CallErrorKind;
use ww_error::RawCommonErrorOwned;

/// What a device did that ended its link, see [Error::DeviceOverrun].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Overrun {
    /// Sideband alone filled the queue of a plain stream or a sink, or a device sent more introspection data than a
    /// bundle may have.
    #[error(
        "sent more than {limit} events or bytes that can't be dropped on the stream at {path:?}"
    )]
    StreamFlood { path: Vec<u32>, limit: usize },
    /// A reliable stream went on past its window, without an `Ack` that let it.
    #[error("sent on past the window of {window} bytes of the reliable stream at {path:?}")]
    ReliableWindow { path: Vec<u32>, window: usize },
    /// Answers to a running loopback test that it didn't ask for, more than the test's whole window.
    #[error("sent more than {limit} loopback answers the running test didn't ask for")]
    Loopback { limit: u32 },
    /// Answers and sidebands for the ww hub's clients filled the queue between the device's link and the hub (SRV-113).
    #[error("sent more than {limit} bytes ahead of the ww hub that can't be dropped")]
    HubFlood { limit: usize },
}

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("Called a method that required event loop to be running")]
    EventLoopNotRunning,
    #[error("RX dispatcher exited due to previous error, cannot operate without it")]
    RxDispatcherNotRunning,
    #[error("No devices found to connect to{}", describe_not_found(.filters, .unmatched, *.over_rtt))]
    DeviceNotFound {
        /// Human-readable device filters from the config, empty if none
        filters: Vec<String>,
        /// Connected WireWeaver devices that did not pass the filters (debug probes over RTT)
        unmatched: Vec<DeviceInfo>,
        /// The config connects over RTT: no matching debug probe was found
        over_rtt: bool,
    },
    #[error("No transport selected in the client config, use .usb() or another one to select it")]
    NoTransportSelected,
    #[error("Failed to connect to {device}: {reason}")]
    ConnectFailed {
        device: Box<DeviceInfo>,
        reason: String,
    },
    #[error("Timeout")]
    Timeout,
    #[error("LinkSetup was not received from device after several retries")]
    LinkSetupTimeout,
    #[error("shrink_wrap::Error {:?}", .0)]
    ShrinkWrap(wire_weaver::shrink_wrap::Error),
    /// The device's user API is another one than this host's generated client, or on another wire line (EVO-25):
    /// link setup decides on the line, never on the crate version.
    #[error("{}", describe_wire_line(.device, .device_wire.as_ref(), .host, .host_wire, .host_other_wires))]
    IncompatibleDeviceProtocol {
        /// The device's user API crate and version, from its `DeviceInfo`.
        device: Box<FullVersionOwned>,
        /// Wire version of the device's API root, `None` from a device built before it existed.
        device_wire: Option<WireVersion>,
        /// The API crate and version this host's client was generated from.
        host: Box<FullVersionOwned>,
        /// Wire version this host's client was generated from.
        host_wire: WireVersion,
        /// Other wire lines this host speaks ([ClientConfig::speaks](crate::ClientConfig::speaks), EVO-28), empty for
        /// a host with one client.
        host_other_wires: Vec<WireVersion>,
    },
    #[error("The device speaks link {device}, this host link {host}: update the older side")]
    IncompatibleLinkVersion { device: String, host: String },
    /// The device's hello (`DeviceInfo::user_api_wire`, EVO-25) names a wire version that differs from the one its
    /// own introspection bundle (`ApiBundle::wire`) reports: the two always agree on a correctly built device, so
    /// a device reporting them differently is refused before any `#[since]` check or resource comparison trusts
    /// either claim (CLT-61).
    #[error(
        "Connected device {device:?} says wire {hello_wire} in its hello, but its introspection bundle says wire \
         {bundle_wire}: its firmware build is inconsistent"
    )]
    HelloWireMismatch {
        device: Box<FullVersionOwned>,
        /// The wire version from the device's `DeviceInfo` (hello).
        hello_wire: WireVersion,
        /// The wire version from the device's own introspection bundle.
        bundle_wire: WireVersion,
    },
    /// The device's hello (EVO-23) names another generation of a foundation layer: link setup stops there, neither
    /// side can read the other's messages after it. The device in the field is stuck and the host is not, so the
    /// advice is always about the host.
    #[error("{}", describe_generation(.layer, *.device, *.host))]
    IncompatibleGeneration {
        /// `framer`, `link`, `shrink_wrap` or `API model`
        layer: &'static str,
        device: u8,
        host: u8,
    },
    /// The device answered link setup with bytes this host can't read as a hello or `DeviceInfo`: firmware of a
    /// WireWeaver this host doesn't know, or not WireWeaver at all.
    #[error(
        "The device answered link setup in a format this host doesn't know (link message kind {kind}, bytes {}): \
         its firmware speaks another WireWeaver generation, or something else",
        hex(.bytes)
    )]
    UnknownPeerFormat { kind: u8, bytes: Vec<u8> },
    #[error(
        "Connected device {device:?} has {crate_id} at wire {device_wire}, the operation needs {required} or newer"
    )]
    OlderProtocol {
        device: Box<FullVersionOwned>,
        /// The crate whose wire revision is too old on the device: the API's own, or a `ww_stdlib` crate whose trait
        /// declares the resource (EVO-26).
        crate_id: String,
        /// The device's wire version of that crate (EVO-24).
        device_wire: WireVersion,
        /// The `#[since]` along the resource's path the device doesn't have.
        required: WireVersion,
    },
    /// The client's API is on w0, the design line (EVO-41), the device's API hash differs from the client's, and its
    /// introspection data is unavailable: breaks are accepted on w0, so nothing tells whether a resource still means
    /// the same on the device.
    #[error(
        "'{resource}' can't be checked against the connected device, its API is {device:?} on {wire}, the design line: \
         it differs from the client's and its introspection data is unavailable. Enable introspection on the device \
         or build both from the same API"
    )]
    DesignLineUnchecked {
        /// Resource path, e.g. `gpio[].set_high`
        resource: String,
        device: Box<FullVersionOwned>,
        /// The client's wire version, on line 0.
        wire: WireVersion,
    },
    #[error("'{resource}' is not implemented by the connected device, its API is {device:?}")]
    NotImplementedByDevice {
        /// Resource path, e.g. `gpio[].set_high`
        resource: String,
        device: Box<FullVersionOwned>,
    },
    #[error(
        "'{resource}' is incompatible with the connected device, its API is {device:?}: {reason}"
    )]
    IncompatibleResource {
        /// Resource path, e.g. `gpio[].set_high`
        resource: String,
        device: Box<FullVersionOwned>,
        reason: String,
    },
    /// A reconnect (CLT-63) found the device on another wire line than the one this client was connected on (a DFU
    /// to new firmware): its calls assume the old line's resources, so it can't go on. A facade of several lines
    /// picks the new one's client again with
    /// [Commander::reconnect_as](crate::Commander::reconnect_as) instead of plain
    /// `reconnect`, which always ends with this error on a line change.
    #[error(
        "the reconnected device is on wire {new_wire}, this client was connected on wire {old_wire}: its calls \
         would still assume {old_wire}; connect a new client of {new_wire}, or reconnect_as::<_>() on a facade \
         that speaks it. Device: {device:?}"
    )]
    ReconnectedOnAnotherLine {
        device: Box<FullVersionOwned>,
        old_wire: WireVersion,
        new_wire: WireVersion,
    },
    #[error("Submitted a command requiring active connection, when there was none")]
    Disconnected,
    #[error("Remote device returned {}", .0)]
    RemoteError(ww_client_server::ErrorOwned),
    /// The device or a hub answered with a common error (`ww_error::CommonError`, STD-16): an item without an error
    /// type of its own; one with an error type answers [CallError::Common]. `Display` prints a typed detail with
    /// the client's renderer (API-80).
    #[error("Remote device returned {} (common error at {})", .0, .0.site())]
    Common(CommonReply),
    /// A request or reply longer than the link's message limit (CLT-55): the smaller of the host's
    /// ([ClientConfig::max_message_len](crate::ClientConfig::max_message_len)) and the device's. A request is
    /// refused before it is sent, a reply by the device, which then answers with this error instead.
    #[error("{what}{} is over the link's message limit of {limit}", describe_len(*.len))]
    MessageTooBig {
        /// The request or its reply
        what: wire_weaver::call::MessageKind,
        /// Its length, when known (the device doesn't say how long a refused reply was)
        len: Option<usize>,
        limit: crate::MessageLimit,
    },
    /// Too many requests wait for room at the device or for a free seq already (TR-37): this one was not sent.
    #[error("{limit} requests wait to be sent already, this one was not taken")]
    TooManyWaiting {
        /// How many may wait
        limit: usize,
    },
    #[error("All command senders were dropped")]
    CmdTxDropped,
    /// The device sent more than the protocol lets it, or than this host asked for, and more than this host keeps
    /// (CLT-126): the link was closed. A program that reads slowly doesn't get here, its data is dropped and counted.
    #[error("The device {0}: the link was closed")]
    DeviceOverrun(Overrun),
    #[error("Exit command received")]
    ExitRequested,
    #[error("No ping from device")]
    NoPingFromDevice,
    /// A promise of a connection made outside a tokio runtime that was given none
    /// ([Commander::set_promise_runtime](crate::Commander::set_promise_runtime)).
    #[error(
        "No runtime for promises: the connection was made outside tokio and given none with set_promise_runtime"
    )]
    NoPromiseRuntime,
    /// The program had a hold on the level of this call or write, and lost it (SRV-118): the device brought the level
    /// to its safe state, or is about to. Take the level again to go on.
    #[error("{0}")]
    HoldLost(Box<crate::HoldLost>),
    /// The program had armed the level of this call or write, and lost it (SRV-122): the device brought the level to its
    /// safe values, or is about to. Arm the level again to go on.
    #[error("{0}")]
    ArmingLost(Box<crate::ArmingLost>),
    /// The request was built for another API than the one mounted in the slot now (SRV-129): it did nothing, and it is
    /// not sent again. The [MountView](crate::MountView) learns the new API by itself, its
    /// [status](crate::MountView::status) tells when it is known: make the request again from there.
    #[error("{}", describe_mount_changed(.slot, .now.as_deref()))]
    MountChanged {
        /// Path of the slot's level, as the device names it.
        slot: Vec<u32>,
        /// The API mounted there now, `None` while the view learns it.
        now: Option<Box<FullVersionOwned>>,
    },
    /// The request went by its path through a mount slot that runs only what names the API it was built for
    /// (SRV-129), and it named none: nothing was done. Requests of a view of that slot name it, see
    /// [Commander::mount_slot](crate::Commander::mount_slot).
    #[error(
        "mount slot {slot:?} takes only requests that name the API they were built for, nothing was done: make a \
         view of that slot and send the request through it"
    )]
    NeedsMountView {
        /// Path of the slot's level, as the device names it.
        slot: Vec<u32>,
    },
    /// A commit of `#[staged]` values, some written to a module that was replaced since: they went with it, and
    /// nothing was committed (SRV-129). Also after a reconnect, as the device may have started again without them.
    /// Write them again, then commit.
    #[error(
        "nothing committed: the module at mount slot {slot:?} was loaded again, or its device connected again, without the staged values {}",
        .values.join(", ")
    )]
    StagedLost {
        /// Path of the slot's level, as the device names it.
        slot: Vec<u32>,
        /// Names of the lost values in the mounted API, `others` for those past 256.
        values: Vec<String>,
    },
    #[error("Transport specific error: {}", .0)]
    Transport(String),
    #[error("User error: '{}'", .0)]
    User(String),
    #[error("Other error: '{}'", .0)]
    Other(String),
    /// Several devices pass the config's filters, in the order found. A program can let its user choose
    /// ([choice_lines](crate::choice_lines)) and connect again with [ClientConfig::only](crate::ClientConfig::only).
    #[error("{} devices match, only one can be used:{}", .0.len(), describe_choice(.0))]
    AmbiguousDeviceChoice(Vec<DeviceInfo>),
    #[error("Multi request: '{}'", .0)]
    MultiReq(String),
    #[error(
        "Connected with `traits_only()`, only global trait calls are possible, not absolute path '{}'", .0
    )]
    AbsolutePathInTraitsOnly(String),
    /// The ww hub (or another process serving the local socket) answered the preamble with a status but `Ok`.
    #[error("{target}: {why} (ww hub {hub_version})")]
    HubRefused {
        /// The socket and device asked for
        target: String,
        /// The preamble answer's status (`ww_byte_stream::Status`): 1 unknown device, 2 held elsewhere, 3 preamble
        /// version, 4 versions not served, 5 lent
        status: u8,
        /// What it means, with the fix where there is one
        why: String,
        hub_version: String,
    },
    #[error("{what} is not supported by the connected device: {reason}")]
    Unsupported {
        /// What was tried, e.g. `observing properties`
        what: &'static str,
        reason: String,
    },
    /// A facade of several wire lines ([ClientConfig::speaks](crate::ClientConfig::speaks), EVO-28) has no client
    /// of the line the connected device reported (CLT-62), though link setup already limited it to a line the
    /// facade's own config speaks: a bug in the facade's `try_from_cmd`, not something link setup could catch.
    #[error(
        "{client} has no client of {} of {device:?}, though its own config speaks it",
        describe_no_client_line(*.line)
    )]
    NoClientForLine {
        /// `WwClient::try_from_cmd`'s `Self`, by [std::any::type_name]
        client: &'static str,
        /// The connected device's wire line, `None` from a device that didn't report one
        line: Option<WireVersion>,
        device: Box<FullVersionOwned>,
    },
}

impl Error {
    /// Link setup refused the device for what it speaks: another version of the link, of the layers under it or of
    /// the API, or a format this host doesn't know. One side has to be updated, trying again changes nothing.
    pub fn is_incompatible(&self) -> bool {
        self.incompatible().is_some()
    }

    /// Such a refusal once more: the event loop ends with it, and the connect waiting for the link gets it too.
    pub(crate) fn incompatible(&self) -> Option<Error> {
        Some(match self {
            Error::IncompatibleLinkVersion { device, host } => Error::IncompatibleLinkVersion {
                device: device.clone(),
                host: host.clone(),
            },
            Error::IncompatibleGeneration {
                layer,
                device,
                host,
            } => Error::IncompatibleGeneration {
                layer,
                device: *device,
                host: *host,
            },
            Error::IncompatibleDeviceProtocol {
                device,
                device_wire,
                host,
                host_wire,
                host_other_wires,
            } => Error::IncompatibleDeviceProtocol {
                device: device.clone(),
                device_wire: *device_wire,
                host: host.clone(),
                host_wire: *host_wire,
                host_other_wires: host_other_wires.clone(),
            },
            Error::UnknownPeerFormat { kind, bytes } => Error::UnknownPeerFormat {
                kind: *kind,
                bytes: bytes.clone(),
            },
            _ => return None,
        })
    }

    /// A ww hub that lent the device to another program (SRV-32): it comes back, wait and try again.
    pub fn is_lent(&self) -> bool {
        matches!(self, Error::HubRefused { status, .. } if *status == crate::connection_event::STATUS_LENT)
    }
}

fn describe_wire_line(
    device: &FullVersionOwned,
    device_wire: Option<&WireVersion>,
    host: &FullVersionOwned,
    host_wire: &WireVersion,
    host_other_wires: &[WireVersion],
) -> String {
    let (d, h) = (&device.crate_id, &host.crate_id);
    if d != h {
        return format!(
            "The device runs the API {d}, this host's client is generated from {h}: connect with a client of {d}, or a \
             dynamic one"
        );
    }
    let host_at = if host_other_wires.is_empty() {
        format!("this host's client at wire {host_wire}")
    } else {
        let all: Vec<String> = core::iter::once(host_wire)
            .chain(host_other_wires)
            .map(|w| w.to_string())
            .collect();
        format!("this host's clients at wires {}", all.join(", "))
    };
    let lines = || {
        core::iter::once(host_wire)
            .chain(host_other_wires)
            .map(|w| w.line.0)
    };
    match device_wire {
        None => format!(
            "The device's {d} {:?} doesn't say its wire version (firmware from before wire versions), {host_at}: \
             update the device firmware, or connect with a dynamic client",
            device.version
        ),
        Some(dw) if lines().all(|l| dw.line.0 > l) => format!(
            "The device's {d} is at wire {dw}, {host_at}: another wire line, update the host to a client of line {}",
            dw.line.0
        ),
        Some(dw) if lines().all(|l| dw.line.0 < l) => format!(
            "The device's {d} is at wire {dw}, {host_at}: another wire line, use a host that still has a client of \
             line {}, or update the device firmware",
            dw.line.0
        ),
        Some(dw) => format!(
            "The device's {d} is at wire {dw}, {host_at}: another wire line, use a host with a client of line {}",
            dw.line.0
        ),
    }
}

fn describe_generation(layer: &str, device: u8, host: u8) -> String {
    if device > host {
        format!(
            "The device speaks {layer} generation {device}, this host {layer} generation {host}: update the host"
        )
    } else {
        format!(
            "The device speaks {layer} generation {device}, this host only {layer} generation {host}: use a host \
             that still speaks {device}, or update the device firmware"
        )
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn describe_len(len: Option<usize>) -> String {
    len.map(|len| format!(" of {len} bytes"))
        .unwrap_or_default()
}

fn describe_no_client_line(line: Option<WireVersion>) -> String {
    match line {
        Some(line) => format!("wire line {line}"),
        None => "its wire line (not reported)".into(),
    }
}

fn describe_mount_changed(slot: &[u32], now: Option<&FullVersionOwned>) -> String {
    let now = match now {
        Some(now) => format!("{now:?} is mounted there now"),
        None => "the client learns the one mounted there now".into(),
    };
    format!(
        "the request was for another API than the one at mount slot {slot:?}, nothing was done: {now}"
    )
}

fn describe_choice(devices: &[DeviceInfo]) -> String {
    crate::choice_lines(devices)
        .iter()
        .map(|line| format!("\n  {line}"))
        .collect()
}

fn describe_not_found(filters: &[String], unmatched: &[DeviceInfo], over_rtt: bool) -> String {
    let mut s = String::new();
    if !filters.is_empty() {
        s += &format!(" matching: {}", filters.join(", "));
    }
    if over_rtt {
        if unmatched.is_empty() {
            s += "\nNo debug probe found";
        } else {
            s += "\nDebug probes that did not match:";
            for d in unmatched {
                s += &format!("\n  {d}");
            }
        }
        return s;
    }
    if unmatched.is_empty() {
        if filters.is_empty() {
            s += "\nNo connected device reports a WireWeaver API";
        } else {
            s += "\nNo other WireWeaver devices are connected";
        }
    } else {
        s += "\nConnected WireWeaver devices that did not match:";
        for d in unmatched {
            s += &format!("\n  {d}");
        }
    }
    s
}

impl From<wire_weaver::shrink_wrap::Error> for Error {
    fn from(e: wire_weaver::shrink_wrap::Error) -> Self {
        Error::ShrinkWrap(e)
    }
}

// Configures how to handle connection errors
// #[derive(Copy, Clone, PartialEq, Eq)]
// pub enum OnError {
//     /// Exit immediately with an error if no devices found, or an error occurs.
//     ExitImmediately,
//     /// Keep waiting for a device to appear for timeout.
//     ///
//     /// Might be useful in CLI or automated testing applications, giving user some time to connect a device.
//     RetryFor {
//         timeout: Duration,
//         // subsequent_errors: bool,
//     },
//     /// Keep retrying forever for device to appear and later even if device is disconnected,
//     /// all outstanding streams and requests will be held until reconnection.
//     ///
//     /// Might be useful in dashboard-like applications, that must gracefully handle intermittent loss
//     /// of connection.
//     KeepRetrying,
// }

impl Error {
    /// Says only that the link or the event loop is gone, as at any close: nothing about what was asked. A task in the
    /// background that gets it has nothing to warn of, whoever uses the connection is told by its state. What a
    /// transport failed with ([Error::Transport]) isn't one of them.
    pub(crate) fn is_link_gone(&self) -> bool {
        matches!(
            self,
            Error::EventLoopNotRunning
                | Error::RxDispatcherNotRunning
                | Error::Disconnected
                | Error::CmdTxDropped
                | Error::ExitRequested
                | Error::NoPingFromDevice
        )
    }

    /// [Self::is_link_gone] of a failed download, which reads a stream: it also ends with the link.
    pub(crate) fn is_link_gone_in(e: &anyhow::Error) -> bool {
        use crate::{RawStreamEvent, StreamError};
        if let Some(e) = e.downcast_ref::<Error>() {
            return e.is_link_gone();
        }
        match e.downcast_ref::<StreamError>() {
            Some(StreamError::Closed) => true,
            Some(StreamError::UnexpectedEvent(event)) => {
                matches!(event, RawStreamEvent::Disconnected)
            }
            Some(StreamError::Other(e)) => e.is_link_gone(),
            _ => false,
        }
    }
}

impl Error {
    /// The device has no implementation of the called item: its handler returned `Unimplemented`
    /// (`RpcResult`, `GetResult`, `SetResult`), or the device's API doesn't have it ([Error::NotImplementedByDevice],
    /// known locally from introspection), or it says it can't ([Error::Unsupported], known from the connection). For
    /// items without an error type, items with one return [CallError::Unimplemented] instead.
    pub fn is_unimplemented(&self) -> bool {
        match self {
            Error::NotImplementedByDevice { .. } | Error::Unsupported { .. } => true,
            Error::RemoteError(e) => matches!(e.kind, ErrorKindOwned::Unimplemented),
            _ => false,
        }
    }
}

impl Error {
    /// What kind of failure this is for a caller of an API's local trait (SRV-48), see
    /// The common error (`ww_error::CommonError`) the device or the hub answered a call, read or write with
    /// ([ErrorKindOwned::Common]): the item has no error type of its own, else it is
    /// [CallError::Common].
    pub fn common(&self) -> Option<&RawCommonErrorOwned> {
        match self {
            Error::Common(c) => Some(c.common()),
            Error::RemoteError(e) => e.common(),
            _ => None,
        }
    }

    /// The error of one item of a multi request (CLT-15) the device answered with `error`: [Error::Common] with its
    /// typed detail rendered by `renderer` (CLT-93), any other kind as [Error::RemoteError].
    pub(crate) fn from_item(
        error: ww_client_server::ErrorOwned,
        renderer: Option<crate::DetailRenderer>,
    ) -> Error {
        match CommonReply::new(error, renderer) {
            Ok(common) => Error::Common(common),
            Err(error) => Error::RemoteError(error),
        }
    }

    /// Why the server's authorization hook denied the request (SRV-94), when it said ([ErrorKindOwned::Denied]): the
    /// server's text, to escape before a terminal shows it.
    pub fn deny_reason(&self) -> Option<&str> {
        match self {
            Error::RemoteError(e) => match &e.kind {
                ErrorKindOwned::Denied { reason } => reason.as_deref(),
                _ => None,
            },
            _ => None,
        }
    }

    /// [wire_weaver::call::ErrorKind]: an error converts into a [wire_weaver::call::Error] of this kind, kept whole as
    /// its cause.
    pub fn call_kind(&self) -> CallErrorKind {
        use ErrorKindOwned as Remote;
        match self {
            Error::NotImplementedByDevice { .. }
            | Error::Unsupported { .. }
            | Error::NeedsMountView { .. } => CallErrorKind::Unimplemented,
            Error::RemoteError(e) => match &e.kind {
                Remote::Unimplemented
                | Remote::TraitNotFound
                | Remote::BadPath
                | Remote::OperationNotSupported
                | Remote::PathKindNotSupported => CallErrorKind::Unimplemented,
                Remote::BadIndex => CallErrorKind::BadIndex,
                Remote::ExpectedArrayIndexGotNone
                | Remote::ArrayIndexDesFailed
                | Remote::ArgsDesFailed
                | Remote::PathDesFailed
                | Remote::PropertyDesFailed
                | Remote::ResponseSerFailed
                | Remote::ReadPropertyWithSeqZero
                | Remote::UserBytes(_)
                | Remote::UserStr(_)
                | Remote::StreamNoSession
                | Remote::StreamStoreFailed
                | Remote::Unknown(_) => CallErrorKind::Internal,
                Remote::Overloaded | Remote::AtQueueFull => CallErrorKind::Overloaded,
                Remote::Denied { .. } => CallErrorKind::Denied,
                Remote::DeadlineExceeded => CallErrorKind::DeadlineExceeded,
                Remote::Cancelled => CallErrorKind::Cancelled,
                Remote::Internal => CallErrorKind::Internal,
                Remote::Unavailable | Remote::ClockNotLocked | Remote::MountChanged => {
                    CallErrorKind::Unavailable
                }
                Remote::Common(c) => CallErrorKind::of_common(c),
            },
            Error::Common(c) => CallErrorKind::of_common(c.common()),
            Error::Timeout => CallErrorKind::DeadlineExceeded,
            Error::TooManyWaiting { .. } => CallErrorKind::Overloaded,
            Error::EventLoopNotRunning
            | Error::RxDispatcherNotRunning
            | Error::DeviceNotFound { .. }
            | Error::ConnectFailed { .. }
            | Error::LinkSetupTimeout
            | Error::Disconnected
            | Error::CmdTxDropped
            | Error::ExitRequested
            | Error::NoPingFromDevice
            | Error::DeviceOverrun(_)
            | Error::Transport(_)
            | Error::MountChanged { .. }
            | Error::HubRefused { .. } => CallErrorKind::Unavailable,
            Error::NoTransportSelected
            | Error::ShrinkWrap(_)
            | Error::IncompatibleDeviceProtocol { .. }
            | Error::HelloWireMismatch { .. }
            | Error::IncompatibleLinkVersion { .. }
            | Error::IncompatibleGeneration { .. }
            | Error::UnknownPeerFormat { .. }
            | Error::OlderProtocol { .. }
            | Error::IncompatibleResource { .. }
            | Error::DesignLineUnchecked { .. }
            | Error::NoClientForLine { .. }
            | Error::ReconnectedOnAnotherLine { .. }
            | Error::User(_)
            | Error::Other(_)
            | Error::AmbiguousDeviceChoice(_)
            | Error::MultiReq(_)
            | Error::AbsolutePathInTraitsOnly(_)
            // what a device without the hold answers is a common error of a wrong state
            | Error::HoldLost(_)
            | Error::ArmingLost(_)
            | Error::StagedLost { .. }
            | Error::NoPromiseRuntime => CallErrorKind::Internal,
            Error::MessageTooBig { what, len, limit } => {
                let bytes = |n: usize| Bytes::new(u32::try_from(n).unwrap_or(u32::MAX));
                CallErrorKind::MessageTooBig(wire_weaver::call::MessageTooBig::new(
                    *what,
                    len.map(bytes),
                    bytes(limit.agreed()),
                ))
            }
        }
    }
}

/// The client's error as the light error of local traits, kept whole as its cause (downcast it back with
/// [wire_weaver::call::Error::cause]); a common error the device answered with is
/// [call::Error::common](wire_weaver::call::Error::common), the common error its cause, and a denial is a
/// [Denied](wire_weaver::authorize::Denied) with the server's reason, as in the same process
/// ([deny_reason](wire_weaver::call::Error::deny_reason)).
impl From<Error> for wire_weaver::call::Error {
    fn from(e: Error) -> Self {
        if let Error::Common(c) = &e {
            return wire_weaver::call::Error::common(c.to_call());
        }
        if let Some(c) = e.common() {
            return wire_weaver::call::Error::common(c.clone());
        }
        if let Error::RemoteError(remote) = &e
            && let ErrorKindOwned::Denied { reason } = &remote.kind
        {
            let denied = match reason {
                Some(reason) => wire_weaver::authorize::Denied::because(reason.clone()),
                None => wire_weaver::authorize::Denied::new(),
            };
            return wire_weaver::call::Error::from(denied);
        }
        wire_weaver::call::Error::new(e.call_kind(), e)
    }
}

/// The client's [CallError] as the one of local traits: [CallError::Device] is
/// [Api](wire_weaver::call::CallError::Api), [CallError::Common] is
/// [Common](wire_weaver::call::CallError::Common), the others keep their client error as the cause.
impl<E> From<CallError<E>> for wire_weaver::call::CallError<E> {
    fn from(e: CallError<E>) -> Self {
        match e {
            CallError::Device(e) => wire_weaver::call::CallError::Api(e),
            CallError::Common(c) => wire_weaver::call::CallError::Common(c.to_call()),
            CallError::Unimplemented { resource } => wire_weaver::call::CallError::Unimplemented(
                Some(format!("'{resource}' is not implemented by the device").into()),
            ),
            CallError::Client(e) => wire_weaver::call::Error::from(e).into(),
        }
    }
}

/// Error of a call to a method returning `Result<T, E>`, or of a write to a property with an error type.
///
/// `call()`, `blocking_call()`, `write()` and the promises of such items return `Result<T, CallError<E>>`,
/// so one `?` is enough, and a match tells the four outcomes apart.
///
/// `Display` and [source](std::error::Error::source) are transparent: the inner error's text, once.
// --8<-- [start:call_error]
#[derive(Debug)]
pub enum CallError<E> {
    /// The device answered with its error: the `Err(e)` of the method (or of the property write).
    Device(E),
    /// The device (or the hub in front of it) answered with a common error, `ww_error::CommonError`: `Busy`,
    /// `InUse`, `Unsupported`, .. (STD-16). Every item can answer with one; for an item without an error type
    /// of its own it is [Error::common]. A typed detail is its bytes: `typed::<D>()` reads it with the device's
    /// detail type, and `Display` prints it with the client's renderer (API-80).
    Common(CommonReply),
    /// The device has no implementation: its handler returned `Unimplemented` (`RpcResult`, `GetResult`,
    /// `SetResult`), or the device's API doesn't have it (known locally from introspection, no round trip).
    Unimplemented {
        /// Resource name, e.g. `Gpio::set_mode` or `gpio[].set_mode`
        resource: String,
    },
    /// The call didn't go through: link, timeout, disconnect, another framework error.
    Client(Error),
}
// --8<-- [end:call_error]

impl<E> CallError<E> {
    /// Returns the device's error, if the device answered with one.
    pub fn device(&self) -> Option<&E> {
        match self {
            CallError::Device(e) => Some(e),
            _ => None,
        }
    }

    /// The common error the device or the hub answered with.
    pub fn common(&self) -> Option<&RawCommonErrorOwned> {
        match self {
            CallError::Common(c) => Some(c.common()),
            _ => None,
        }
    }

    /// See [CallError::Unimplemented].
    pub fn is_unimplemented(&self) -> bool {
        matches!(self, CallError::Unimplemented { .. })
    }
}

impl<E: Display> Display for CallError<E> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Device(e) => Display::fmt(e, f),
            CallError::Common(c) => Display::fmt(c, f),
            CallError::Unimplemented { resource } => {
                write!(f, "'{resource}' is not implemented by the device")
            }
            CallError::Client(e) => Display::fmt(e, f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for CallError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CallError::Device(e) => e.source(),
            CallError::Common(_) | CallError::Unimplemented { .. } => None,
            CallError::Client(e) => e.source(),
        }
    }
}

/// Error type of a call, read or write outcome: [Error] for items without an error type, [CallError] for items with one.
/// Implemented by generated client code's error types only, not meant to be implemented by users.
pub trait OutcomeError: Debug + Sized {
    /// Wraps an error of the call itself; `resource` names the called item for [CallError::Unimplemented].
    fn from_client(e: Error, resource: &'static str) -> Self;

    /// The common error the device answered with (STD-16), `None` for any other outcome.
    fn common_error(&self) -> Option<&RawCommonErrorOwned>;
}

/// Decodes a reply to `T` or the error it carries, see [OutcomeError].
pub trait DecodeReply<T>: OutcomeError {
    fn decode_reply(bytes: &[u8]) -> Result<T, Self>;
}

impl OutcomeError for Error {
    fn from_client(e: Error, _resource: &'static str) -> Self {
        e
    }

    fn common_error(&self) -> Option<&RawCommonErrorOwned> {
        self.common()
    }
}

impl<T: DeserializeShrinkWrapOwned> DecodeReply<T> for Error {
    fn decode_reply(bytes: &[u8]) -> Result<T, Self> {
        Ok(T::from_ww_bytes_owned(bytes)?)
    }
}

impl<E: DeserializeShrinkWrapOwned + Debug> OutcomeError for CallError<E> {
    fn from_client(e: Error, resource: &'static str) -> Self {
        match e {
            Error::NotImplementedByDevice { resource, .. } => CallError::Unimplemented { resource },
            Error::Common(c) => CallError::Common(c),
            Error::RemoteError(remote) => match &remote.kind {
                ErrorKindOwned::Unimplemented => CallError::Unimplemented {
                    resource: resource.into(),
                },
                // a property write's user error
                ErrorKindOwned::UserBytes(bytes) => match E::from_ww_bytes_owned(bytes) {
                    Ok(e) => CallError::Device(e),
                    Err(e) => CallError::Client(e.into()),
                },
                ErrorKindOwned::Common(_) => match CommonReply::new(remote, None) {
                    Ok(c) => CallError::Common(c),
                    Err(remote) => CallError::Client(Error::RemoteError(remote)),
                },
                _ => CallError::Client(Error::RemoteError(remote)),
            },
            e => CallError::Client(e),
        }
    }

    fn common_error(&self) -> Option<&RawCommonErrorOwned> {
        self.common()
    }
}

impl<T, E> DecodeReply<T> for CallError<E>
where
    T: DeserializeShrinkWrapOwned,
    E: DeserializeShrinkWrapOwned + Debug,
{
    fn decode_reply(bytes: &[u8]) -> Result<T, Self> {
        match Result::<T, E>::from_ww_bytes_owned(bytes) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => Err(CallError::Device(e)),
            Err(e) => Err(CallError::Client(e.into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_weaver::prelude::SerializeShrinkWrap;
    use ww_error::{Detail, DetailOwned};

    fn remote(kind: ww_client_server::ErrorKind<'_>) -> Error {
        Error::RemoteError(
            ww_client_server::Error::new(1, kind)
                .make_owned()
                .expect("a test error has no typed value"),
        )
    }

    #[test]
    fn unimplemented_from_device_and_compat() {
        type E = CallError<u8>;
        let e = E::from_client(remote(ww_client_server::ErrorKind::Unimplemented), "T::m");
        assert!(matches!(&e, CallError::Unimplemented { resource } if resource == "T::m"));
        assert!(remote(ww_client_server::ErrorKind::Unimplemented).is_unimplemented());

        let not_on_device = || Error::NotImplementedByDevice {
            resource: "t.m".into(),
            device: Box::new(FullVersionOwned::new(
                "d".into(),
                ww_version::VersionOwned::new(0, 1, 0),
            )),
        };
        assert!(not_on_device().is_unimplemented());
        let e = E::from_client(not_on_device(), "T::m");
        assert!(matches!(&e, CallError::Unimplemented { resource } if resource == "t.m"));

        let e = E::from_client(Error::Timeout, "T::m");
        assert!(matches!(e, CallError::Client(Error::Timeout)));
        assert!(!Error::Timeout.is_unimplemented());
    }

    #[test]
    fn user_bytes_of_a_write_are_the_device_error() {
        let mut buf = [0u8; 8];
        let bytes = 7u8.to_ww_bytes(&mut buf).unwrap();
        let kind = ww_client_server::ErrorKind::UserBytes(
            wire_weaver::shrink_wrap::RefVec::new_bytes(bytes),
        );
        let e = CallError::<u8>::from_client(remote(kind), "T::p");
        assert!(matches!(e, CallError::Device(7)), "{e:?}");
    }

    #[test]
    fn common_error_of_a_call_or_write() {
        let in_use = || {
            ww_client_server::ErrorKind::Common(ww_error::CommonError::InUse {
                by: Detail::text("alice"),
            })
        };
        let owned = ww_error::CommonErrorOwned::InUse {
            by: DetailOwned::text("alice"),
        };
        let e = CallError::<u8>::from_client(remote(in_use()), "T::m");
        assert_eq!(e.common(), Some(&owned));
        assert_eq!(e.to_string(), "In use by alice");
        // an item without an error type: the client error carries it
        let e = remote(in_use());
        assert_eq!(e.common(), Some(&owned));
        assert_eq!(
            e.to_string(),
            "Remote device returned In use by alice (common error at item site 1 (decode))"
        );
        assert_eq!(e.call_kind(), CallErrorKind::Common);
        assert_eq!(
            remote(ww_client_server::ErrorKind::Common(
                ww_error::CommonError::Busy
            ))
            .call_kind(),
            CallErrorKind::Overloaded
        );
        let light = wire_weaver::call::Error::from(e);
        assert_eq!(light.common_error(), Some(&owned));
        let light: wire_weaver::call::CallError<u8> =
            CallError::<u8>::Common(owned.clone().into()).into();
        assert_eq!(light.common(), Some(&owned));
    }

    #[test]
    fn decode_reply_splits_the_result() {
        let mut buf = [0u8; 8];
        let ok = Result::<u8, u8>::Ok(3)
            .to_ww_bytes(&mut buf)
            .unwrap()
            .to_vec();
        assert!(matches!(CallError::<u8>::decode_reply(&ok), Ok(3u8)));
        let err = Result::<u8, u8>::Err(4)
            .to_ww_bytes(&mut buf)
            .unwrap()
            .to_vec();
        assert!(matches!(
            <CallError<u8> as DecodeReply<u8>>::decode_reply(&err),
            Err(CallError::Device(4))
        ));
    }

    #[test]
    fn into_the_call_errors_of_local_traits() {
        use wire_weaver::call;
        let e = call::Error::from(Error::Timeout);
        assert_eq!(e.kind(), call::ErrorKind::DeadlineExceeded);
        assert!(matches!(
            e.cause().unwrap().downcast_ref::<Error>(),
            Some(Error::Timeout)
        ));
        let e = call::Error::from(remote(ww_client_server::ErrorKind::Unimplemented));
        assert_eq!(e.kind(), call::ErrorKind::Unimplemented);
        assert_eq!(
            call::Error::from(Error::Disconnected).kind(),
            call::ErrorKind::Unavailable
        );

        let e: call::CallError<u8> = CallError::Device(5).into();
        assert!(matches!(e, call::CallError::Api(5)));
        let e: call::CallError<u8> = CallError::<u8>::Unimplemented {
            resource: "T::m".into(),
        }
        .into();
        assert!(e.is_unimplemented());
        assert_eq!(e.to_string(), "'T::m' is not implemented by the device");
        let e: call::CallError<u8> = CallError::<u8>::Client(Error::Disconnected).into();
        assert!(matches!(e, call::CallError::Unavailable(Some(_))));
    }

    #[test]
    fn a_link_that_is_gone_is_told_from_a_failure() {
        use crate::{RawStreamEvent, StreamError};
        let gone = [
            Error::Disconnected.into(),
            Error::EventLoopNotRunning.into(),
            StreamError::Closed.into(),
            StreamError::UnexpectedEvent(RawStreamEvent::Disconnected).into(),
            StreamError::Other(Error::Disconnected).into(),
        ];
        for e in &gone {
            assert!(Error::is_link_gone_in(e), "{e}");
        }
        let failed = [
            Error::Timeout.into(),
            Error::Transport("not encoded".into()).into(),
            remote(ww_client_server::ErrorKind::Unavailable).into(),
            StreamError::Other(Error::Timeout).into(),
            anyhow::anyhow!("not decoded"),
        ];
        for e in &failed {
            assert!(!Error::is_link_gone_in(e), "{e}");
        }
    }

    #[test]
    fn display_is_transparent() {
        let e = CallError::<std::fmt::Error>::Client(Error::Timeout);
        assert_eq!(e.to_string(), "Timeout");
        let e = CallError::<u8>::Unimplemented {
            resource: "T::m".into(),
        };
        assert_eq!(e.to_string(), "'T::m' is not implemented by the device");
    }
}
