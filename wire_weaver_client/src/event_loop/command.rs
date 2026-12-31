use std::any::Any;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use wire_weaver::DisconnectReason;
use ww_client_server::PathKindOwned;
use ww_si::Millis;

use crate::client::mount_tags::MountBinding;
use crate::client::observe::ObserveRouteHook;
use crate::client::positioned::Shared;
use crate::client::prepared_stream_open::{StreamOpenResult, is_open};
use crate::client::sink::SinkLink;
use crate::error::Overrun;
use crate::{
    SeqTy,
    device_info::ConnectionInfo,
    event_loop::rx_dispatcher::{ResponseSender, StreamUpdateSender},
    tracing::TraceEvent,
};
use ww_stream::StreamCursor;

/// Command for the transport event loop host (USB host, WebSocket client, UDP client).
/// Generated client code uses [Commander](crate::Commander), which sends out Command's.
pub enum Command {
    /// Connect to a device identified by a provided handle.
    /// On success, send a message through connected_tx.
    /// On failure, send a message through failed_tx.
    Connect {
        /// Interface specific handle or device to connect to (e.g., nusb::DeviceInfo for USB)
        handle: Box<dyn Any + Send>,
        /// The user API this client speaks, see [ClientConfig::client_version](crate::ClientConfig::client_version).
        client_version: Box<crate::ClientApi>,
        /// Largest request seq number to use, see [ClientConfig::max_seq](crate::ClientConfig::max_seq).
        max_seq: SeqTy,
        /// The longest message this host takes, [ClientConfig::max_message_len](crate::ClientConfig::max_message_len):
        /// sent in LinkSetup, the transport's buffers are sized for it. A `u32` as on the wire, to keep [Command] small.
        max_message_len: u32,
        /// How long link setup may take, [ClientConfig::link_setup_timeout](crate::ClientConfig::link_setup_timeout).
        /// None - transport's default. Milliseconds, to keep [Command] small.
        link_setup_timeout_ms: Option<std::num::NonZeroU32>,
        /// What the link is reported to, [ClientConfig::tap](crate::ClientConfig::tap); None: no tap.
        tap: Option<crate::tap::TapSource>,
        /// Who this client is, sent in link setup, [ClientConfig::client_meta](crate::ClientConfig::client_meta).
        client_meta: Option<Box<ww_link::ClientMetaOwned>>,
        /// When the link goes (the medium ends, the device sends `Disconnect`, it stops answering), counted and reliable
        /// streams, observed levels and sinks stay for a resume on the next connection, as after
        /// `disconnect().keep_streams()`: set for a connection the client reconnects by itself (CLT-40, through the
        /// ww hub). A disconnect the client asks for still ends them.
        keep_streams_on_loss: bool,
        /// How long the device may be silent, [ClientConfig::peer_timeout](crate::ClientConfig::peer_timeout). None: no
        /// limit.
        peer_timeout: Option<Millis<u32>>,
        /// Connection status sender.
        connected_tx: Option<oneshot::Sender<ConnectionInfo>>,
        /// Before exiting, event loop will return it's command receiver through this channel.
        /// Can be used to re-connect without dropping all command senders client code uses.
        failed_tx: Option<oneshot::Sender<EventLoopResidual>>,
    },

    /// Where requests with a `GlobalFull` path go when the device answers `TraitNotFound`: the connection's
    /// resolver, which finds the trait in the device's introspection data and sends them again with its absolute
    /// path (SRV-53). Sent before [Command::Connect], on every connect; without it such requests are answered with
    /// `TraitNotFound`. Sent again once what is known of the device's API was replaced: requests held for that go out
    /// (CLT-81).
    GlobalPaths(Arc<crate::global_paths::GlobalPaths>),
    /// Renderers of the connection's typed common-error details (API-80): the event loop picks a request's by its
    /// path, its common error carries it.
    DetailRenderers(Arc<crate::detail::DetailRenderers>),
    /// The connection's armed levels: the event loop doesn't send a request that waited while its level was lost
    /// (SRV-122).
    Holds(crate::client::hold::state::HoldRegistry),
    /// The device the next [Command::Connect] reaches, as the log lines of its link setup name it. Sent before it on
    /// every connect; without it they name no device.
    Device(Box<str>),
    /// Whether the link goes through the ww hub, for [Commander::connection_state](crate::Commander::connection_state):
    /// sent before [Command::Connect] on every connect of a connection with a keeper. The event loop sets it when a
    /// live handover moves the link to the hub or back (CLT-44, CLT-97).
    Route(Arc<tokio::sync::watch::Sender<bool>>),
    /// Move the link to the ww hub ([Commander::move_to_hub](crate::Commander::move_to_hub), CLT-97): handed over
    /// live where the medium can (CLT-44), let go of otherwise, as when another program asks (CLT-43).
    MoveToHub { done_tx: oneshot::Sender<HubMove> },
    /// Take the device this link reaches through the ww hub into this process with its live link
    /// ([Commander::move_to_direct](crate::Commander::move_to_direct), CLT-98).
    #[cfg(feature = "hub")]
    MoveToDirect(Box<crate::event_loop::live_back::MoveToDirect>),
    /// Give this live link to the program behind the hub's only tunnel to the device (the hub's side of CLT-98):
    /// pause it, let go of the device and answer the paused link's state; or answer why it can't, the link going on.
    #[cfg(feature = "hub")]
    GiveBack {
        done_tx: oneshot::Sender<Result<GaveBack, String>>,
    },

    /// Send ww_client_server Request to a remote device
    SendMessage {
        bytes: Vec<u8>,
        /// If None - the message will be sent with seq = 0
        done_tx: Option<(ResponseSender, Duration)>,
        /// The caller's trace (SRV-47), sent with the timeout as the request's context to a device that reads one.
        trace: Option<wire_weaver::TraceContext>,
    },
    /// Send a request whose answer nobody waits for, though the event loop routes it: a stream's or a sink's
    /// sideband, whose answer goes to the stream by its path. It takes a seq like [Command::SendMessage] with a
    /// response, but its caller going away doesn't cancel it: a `Close` queued behind a slow request still reaches
    /// the device.
    SendDetached {
        bytes: Vec<u8>,
        timeout: Duration,
        trace: Option<wire_weaver::TraceContext>,
    },
    /// Open a counted or reliable stream: send the `StreamOpen` request in `bytes` like [Command::SendMessage], and
    /// route the stream's events to `hook` once the device answered that it is open.
    OpenStream {
        bytes: Vec<u8>,
        done_tx: ResponseSender,
        timeout: Duration,
        hook: Box<StreamOpenHook>,
    },
    /// Subscribe to a stream or property change
    OnStreamEvent {
        path_kind: Box<PathKindOwned>,
        stream_event_tx: StreamUpdateSender,
        /// Notified once the dispatcher routes events on this path to `stream_event_tx`, events received before
        /// that are not delivered.
        registered_tx: oneshot::Sender<()>,
        /// A sink's link, told when the connection goes (`keep_streams` or not)
        sink: Option<Arc<SinkLink>>,
        /// The API in a mount slot that the stream is of (SRV-129)
        mount: MountBinding,
    },

    /// Route `PropertyUpdate` events of a trait level to its observers (CLT-28), on this connection.
    ObserveRoute { hook: Box<ObserveRouteHook> },

    /// Send a request serialized elsewhere as it is (the ww hub forwards its clients' requests, SRV-29): `bytes` is a
    /// whole `ww_client_server::Request` whose seq is the [UVlq32Backfill](wire_weaver::shrink_wrap::UVlq32Backfill)
    /// placeholder. The `tag` says whose it is and whether it gets a seq and its answers go to the
    /// [Command::ForwardSink]. Unlike
    /// [Command::SendMessage], nothing is decoded or rewritten (no `GlobalFull` retry, API-20: the request's own
    /// client does that).
    Forward {
        bytes: Vec<u8>,
        tag: ForwardTag,
        /// The seq is freed after this long without the last answer (and the [Forwarded::Failed] goes to the sink)
        timeout: Duration,
        /// Asked at the moment the request would go out, which may be long after this command; None: it always may
        check: Option<ForwardCheck>,
    },
    /// The program behind the forwarded requests of these tags is gone: each [Command::Forward] with a tag in the
    /// range that wasn't sent yet is dropped, a [ForwardTag::Answered] one with [Forwarded::Failed] and
    /// [Error::Disconnected](crate::Error::Disconnected). Sent ones go on. It keeps its place among the commands,
    /// so a request queued after it leaves after all of this is decided.
    ForwardGone { tags: std::ops::RangeInclusive<u64> },
    /// Where [Command::Forward] answers, events nobody asked for (seq 0: stream data, property updates) and loopback
    /// echoes go, raw, instead of to this client's own streams and observers.
    ForwardSink { sink: Box<dyn ForwardSink> },
    /// Send a link `Loopback` message as it is (a client's `ww usb-loopback` through the hub); the echoes go to the
    /// [Command::ForwardSink]. Ignored while a [Command::LoopbackTest] of this client runs.
    ForwardLoopback {
        repeat: u32,
        seq: u32,
        data: Vec<u8>,
    },
    /// A caller stopped waiting for its answer (its future was dropped): rx cancels such requests on a device that
    /// reads `Cancel` (SRV-47).
    CallerGone,
    /// Send what was forwarded so far now, instead of at the end of the device's accumulation window: the clients
    /// whose requests these are flushed (the hub mirrors its clients' flushes).
    ForwardFlush,
    /// The next [Command::Connect] goes on with another program's live link (CLT-44, the hub adopting a direct
    /// holder's link): no link setup, the link is up as soon as the medium is, with this state.
    Adopt { adopted: Box<Adopted> },

    /// Close a device connection and stop the worker task. All outstanding requests will return with Error,
    /// and streams will stop. Use when shutting down the whole application.
    DisconnectAndExit {
        disconnected_tx: Option<oneshot::Sender<()>>,
        reason: DisconnectReason,
    },

    /// Complete outstanding requests (but ignore new ones)? Then, close the device connection but keep the worker task running.
    /// This allows all the outstanding streams to still be valid and continue upon reconnection.
    /// Alternatively, it's also possible to connect to a different device, without other parts noticing.
    DisconnectKeepStreams {
        disconnected_tx: Option<oneshot::Sender<()>>,
        reason: DisconnectReason,
    },

    /// Stop the connection attempt under way, keeping streams as [Command::DisconnectKeepStreams] does: the loop exits
    /// with its residual, an opening medium is dropped at once. Ignored by a loop with no attempt (before
    /// [Command::Connect], or after it exited), so one left in the channel by a loop that exited by itself is harmless
    /// to the next. A connect cancelled half way sends it to take its channel back (CLT-75).
    StopAttempt,

    /// Send a ping to the device now, if the link is up: a medium whose other end is gone may fail on it at once
    /// (`retry_now()` on a running link, CLT-75). Ignored otherwise.
    Ping,

    /// All incoming messages from a device and all outgoing commands will be sent to this channel.
    /// Multiple tracers could be installed.
    RegisterTracer {
        trace_event_tx: mpsc::UnboundedSender<TraceEvent>,
    },

    /// Runs this on the event loop's runtime, connected or not: it starts a task there (the pings of an armed level, SRV-122).
    Run(Box<dyn FnOnce() + Send>),

    /// Report the link to a tap of `tap` from now on, or to none: what [ClientConfig::tap](crate::ClientConfig::tap)
    /// sets at connect, for a link that runs already (the hub taps a device only while a capture of it exists). The
    /// new tap first gets the link's newest session and, once set up, [LinkEvent::LinkReady](ww_tap::LinkEvent); a
    /// tap replaced is dropped. Before [Command::Connect] it replaces the connect's tap.
    SetTap { tap: Option<crate::tap::TapSource> },

    // RecycleBuffer(Vec<u8>),
    // GetStats,
    /// Link loopback and speed test: round trips, host → device and device → host, `test_duration` each.
    /// Other requests are held until it is done. Progress and results go to `progress_tx`, which is dropped
    /// when the test is over.
    LoopbackTest {
        test_duration: Duration,
        /// Size of each link message (8 bytes of header and data), capped to what both sides accept, which
        /// is also the default.
        packet_size: Option<usize>,
        /// Timeouts and flow control
        params: Box<LoopbackParams>,
        progress_tx: mpsc::UnboundedSender<TestProgress>,
    },
}

impl Command {
    /// The request of a command that sends one built by this client.
    pub(crate) fn request(&self) -> Option<&[u8]> {
        match self {
            Command::SendMessage { bytes, .. }
            | Command::SendDetached { bytes, .. }
            | Command::OpenStream { bytes, .. } => Some(bytes),
            _ => None,
        }
    }

    /// The command isn't sent: `error` answers whoever waits for its answer, and is returned where nobody does.
    pub(crate) fn refuse(self, error: crate::Error) -> Result<(), crate::Error> {
        let done_tx = match self {
            Command::SendMessage {
                done_tx: Some((done_tx, _)),
                ..
            }
            | Command::OpenStream { done_tx, .. } => done_tx,
            _ => return Err(error),
        };
        // a caller that went away needs no answer
        _ = done_tx.send(Err(error));
        Ok(())
    }

    /// Answers a command that came while no event loop runs (between a link that went down and a reconnect, CLT-36):
    /// whatever waits for it gets [Error::Disconnected](crate::Error::Disconnected) at once instead of waiting for
    /// a loop that may never come. A disconnect is done already.
    pub(crate) fn fail_detached(self) {
        let error = crate::Error::Disconnected;
        match self {
            Command::Connect { connected_tx, .. } => {
                if let Some(tx) = connected_tx {
                    _ = tx.send(ConnectionInfo::err(anyhow::anyhow!(error)));
                }
            }
            Command::SendMessage { done_tx, .. } => {
                if let Some((done_tx, _)) = done_tx {
                    _ = done_tx.send(Err(error));
                }
            }
            Command::OpenStream { done_tx, .. } => _ = done_tx.send(Err(error)),
            Command::SendDetached { .. } => {}
            Command::DisconnectAndExit {
                disconnected_tx, ..
            }
            | Command::DisconnectKeepStreams {
                disconnected_tx, ..
            } => {
                if let Some(tx) = disconnected_tx {
                    _ = tx.send(());
                }
            }
            Command::LoopbackTest { progress_tx, .. } => {
                _ = progress_tx.send(TestProgress::FatalError("not connected".into()));
            }
            #[cfg(feature = "hub")]
            Command::GiveBack { done_tx } => _ = done_tx.send(Err("not connected".into())),
            #[cfg(feature = "hub")]
            Command::MoveToDirect(m) => {
                _ = m
                    .done_tx
                    .send(crate::event_loop::live_back::DirectMove::NotLive(
                        "not connected".into(),
                    ))
            }
            Command::Run(start) => {
                if crate::rt::can_spawn().is_ok() {
                    start();
                }
            }
            // dropped: a registration's sender closes, so its waiter sees the event loop gone
            Command::OnStreamEvent { .. }
            | Command::ObserveRoute { .. }
            | Command::Forward { .. }
            | Command::ForwardGone { .. }
            | Command::ForwardSink { .. }
            | Command::ForwardLoopback { .. }
            | Command::ForwardFlush
            | Command::CallerGone
            | Command::Adopt { .. }
            | Command::GlobalPaths(_)
            | Command::DetailRenderers(_)
            | Command::Holds(_)
            | Command::Device(_)
            | Command::Route(_)
            | Command::MoveToHub { .. }
            | Command::StopAttempt
            | Command::Ping
            | Command::RegisterTracer { .. }
            | Command::SetTap { .. } => {}
        }
    }
}

/// Names a [Command::Forward]: the number is its sender's, for [Command::ForwardGone] and the answers.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ForwardTag {
    /// The request gets a seq, and every event answering it goes to the [Command::ForwardSink] as
    /// [Forwarded::Reply].
    Answered(u64),
    /// The request goes out with seq 0: it is never answered, and never reported as failed.
    Unanswered(u64),
}

impl ForwardTag {
    /// Its number, answered or not.
    pub(crate) fn number(self) -> u64 {
        match self {
            ForwardTag::Answered(number) | ForwardTag::Unanswered(number) => number,
        }
    }
}

/// [Command::GiveBack]'s answer: the paused link, and the forwarded requests still in flight on it.
#[cfg(feature = "hub")]
#[derive(Debug)]
pub struct GaveBack {
    /// The link's and the medium's residual
    pub handover: crate::adopt::HandoverOwned,
    /// Forwarded requests the device hasn't answered yet: device seq and tag
    pub forwards: Vec<(SeqTy, u64)>,
}

/// How a [Command::MoveToHub] went.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HubMove {
    /// The hub goes on with the live link, this program through a tunnel to it.
    Live,
    /// The event loop let go of the device: the keeper reconnects through the hub.
    Released,
    /// The hub didn't take the device: it stays here, the link goes on directly.
    Kept,
}

/// A live link another program held, for [Command::Adopt].
#[derive(Debug)]
pub struct Adopted {
    pub(crate) token: u64,
    pub(crate) device_info: ww_link::DeviceInfoOwned,
    pub(crate) ping_in: Duration,
    pub(crate) last_rx_ago: Duration,
    pub(crate) next_seq: SeqTy,
    pub(crate) in_flight: Vec<SeqTy>,
    pub(crate) full_only: Vec<(u32, u32, u32)>,
    /// Requests of the other program in flight: their answers go to the forward sink with these tags
    pub(crate) forwards: Vec<(SeqTy, u64)>,
    /// How long those wait for their answer at most
    pub(crate) forward_timeout: Duration,
    /// What the medium goes on from, read by the medium alone
    pub(crate) medium: crate::adopt::MediumResidualOwned,
}

impl Adopted {
    /// The event loop goes on with `link` (a residual [checked](crate::adopt::LinkResidualOwned::check) before) over a
    /// medium that goes on from `medium`; `tag` says where the answer to each request in flight goes.
    pub fn new(
        link: &crate::adopt::LinkResidualOwned,
        medium: crate::adopt::MediumResidualOwned,
        tag: impl Fn(SeqTy) -> u64,
        forward_timeout: Duration,
    ) -> Result<Adopted, String> {
        Ok(Adopted {
            token: link.token,
            device_info: link.device_info()?,
            ping_in: Duration::from_millis(link.ping_in_ms.into()),
            last_rx_ago: Duration::from_millis(link.last_rx_ms_ago.into()),
            next_seq: link.next_seq,
            in_flight: link.in_flight.clone(),
            full_only: link
                .full_only
                .iter()
                .map(|t| (t.id, t.major, t.minor))
                .collect(),
            forwards: link.in_flight.iter().map(|s| (*s, tag(*s))).collect(),
            forward_timeout,
            medium,
        })
    }
}

/// Takes what the event loop forwards ([Command::ForwardSink]). Called on the event loop's receive task as each
/// message comes in, so it must not block: route the message, or hand it to a queue with a bound. Dropped when the
/// event loop ends.
pub trait ForwardSink: Send {
    /// An error ends the device's link: the device sent more than the sink keeps. For [Forwarded::Failed], which the
    /// device didn't send, it is ignored.
    fn forward(&mut self, forwarded: Forwarded) -> Result<(), Overrun>;

    /// The device went past a bound, of this sink or of the client's own (CLT-126): its link ends, and the sink is
    /// dropped soon. Does nothing unless overridden.
    fn overrun(&mut self, _: &Overrun) {}

    /// The [Command::Forward] with `tag` goes out with the device seq `seq`: its [Forwarded::Reply]s and
    /// [Forwarded::Failed] carry the same tag. Called once per forwarded request that expects an answer, as it is
    /// handed to the link, whether or not an answer ever comes. Does nothing unless overridden.
    fn sent(&mut self, _tag: u64, _seq: SeqTy) {}
}

#[cfg(test)]
impl ForwardSink for mpsc::UnboundedSender<Forwarded> {
    fn forward(&mut self, forwarded: Forwarded) -> Result<(), Overrun> {
        _ = self.send(forwarded);
        Ok(())
    }
}

/// Whether a [Command::Forward] may still go out, see [Command::Forward::check]. With an error the request is dropped,
/// and an answered one gets it with [Forwarded::Failed]. It runs in the event loop: it must not block.
pub type ForwardCheck = Box<dyn Fn() -> Result<(), crate::Error> + Send + Sync>;

/// What the event loop hands to a [Command::ForwardSink].
#[derive(Debug)]
pub enum Forwarded {
    /// An event answering the [Command::Forward] with `tag`, with the seq the device used. `last`: the request is
    /// answered (a value, `Written`, an error or a sideband), the events before it carried stream data under its seq
    /// (introspection).
    Reply {
        tag: u64,
        event: Vec<u8>,
        last: bool,
    },
    /// An event with seq 0: stream data or sideband, a stream item, a property update.
    Event(Vec<u8>),
    /// Payload of a `Loopback` link message from the device.
    Loopback(Vec<u8>),
    /// The [Command::Forward] with `tag` got no (last) answer: not sent (too long for the device, malformed, refused by
    /// its [ForwardCheck]), timed out or the link went down.
    Failed { tag: u64, error: crate::Error },
}

/// Where the events of a counted or reliable stream go once it is open, see [Command::OpenStream].
#[doc(hidden)]
pub struct StreamOpenHook {
    pub(crate) shared: Arc<Shared>,
    /// Resumed from here
    pub(crate) resume: Option<StreamCursor>,
    /// Whether the answer says the stream is open (the stream function returned `Ok`)
    pub(crate) is_open: fn(&[u8]) -> bool,
    /// A compressed stream (API-55) whose device declares a codec this host doesn't know: close it and open it
    /// again with `raw`
    pub(crate) raw_reopen: Option<Box<RawReopen>>,
}

/// What a [StreamOpenHook] sends when the device answers the open with a codec this host can't decode
/// (`StreamCodec::Unknown`, API-55): a close, then the same open with `raw` set.
#[derive(Debug)]
pub(crate) struct RawReopen {
    /// The stream's close sideband, a request without a reply
    pub(crate) close: Vec<u8>,
    /// The open request again, with `raw`
    pub(crate) open_raw: Vec<u8>,
    /// Timeout of the open sent again
    pub(crate) timeout: Duration,
}

impl Debug for StreamOpenHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamOpenHook")
            .field("path", &self.shared.lock().path)
            .field("resume", &self.resume)
            .finish()
    }
}

impl StreamOpenHook {
    pub(crate) fn new<R: StreamOpenResult>(
        shared: Arc<Shared>,
        resume: Option<StreamCursor>,
        raw_reopen: Option<Box<RawReopen>>,
    ) -> Self {
        StreamOpenHook {
            shared,
            resume,
            is_open: is_open::<R>,
            raw_reopen,
        }
    }
}

pub struct EventLoopResidual {
    pub cmd_rx: mpsc::Receiver<Command>,
    // dispatcher_tx: mpsc::
    /// If event loop spawned, but failed to connect, keep this around for eventual re-connect.
    /// (Only if not exiting on error)
    pub connected_tx: Option<oneshot::Sender<ConnectionInfo>>,
    pub result: anyhow::Result<EventLoopExitReason>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EventLoopExitReason {
    CommanderDropped,
    DisconnectCommand,
    DisconnectKeepStreamsCommand,
    /// The other side sent `Disconnect` with this reason
    DisconnectFromDevice(DisconnectReason),
    /// Another program asked this direct holder to hand the device to the ww hub (CLT-43): streams are kept, the
    /// client reconnects through the hub.
    HandedToHub,
    /// This hub's link was given to the program behind its tunnel (CLT-98): the device is that program's now.
    GivenBack,
}

const _: () = {
    // was 56, then 64 until Connect took the tap, 72 until it took the client meta, 80 until keep_streams_on_loss,
    // 88 until a timed request's caller hears that it waits (API-66); max_message_len fits next to link_setup_timeout_ms
    assert!(size_of::<Command>() <= 96);
};

/// Tunables of [Command::LoopbackTest], [Default] has the values `ww usb-loopback` uses unless told otherwise.
/// Counts of 0 are taken as 1, [LoopbackParams::rx_batch] at least 2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopbackParams {
    /// An expected echo (round trip, marker or batch reply) that did not come back for this long is lost.
    pub echo_timeout: Duration,
    /// Give up after this many echo timeouts in a row: the device does not answer at all.
    pub timeouts_in_a_row: u32,
    /// Host → device: messages between two echoed markers.
    pub marker_every: u32,
    /// Host → device: markers in flight at most, the host waits for echoes beyond that.
    pub markers_in_flight: u32,
    /// Device → host: messages the device sends for one request (`repeat`).
    pub rx_batch: u32,
    /// Device → host: requests in flight at most.
    pub batches_in_flight: u32,
}

impl Default for LoopbackParams {
    fn default() -> Self {
        LoopbackParams {
            echo_timeout: Duration::from_millis(500),
            timeouts_in_a_row: 3,
            marker_every: 32,
            markers_in_flight: 2,
            rx_batch: 64,
            batches_in_flight: 2,
        }
    }
}

impl LoopbackParams {
    /// Counts the test can work with: `repeat = 1` keeps the request's seq, so a batch is 2 at least.
    pub(crate) fn normalized(self) -> Self {
        LoopbackParams {
            echo_timeout: self.echo_timeout,
            timeouts_in_a_row: self.timeouts_in_a_row.max(1),
            marker_every: self.marker_every.max(1),
            markers_in_flight: self.markers_in_flight.max(1),
            rx_batch: self.rx_batch.max(2),
            batches_in_flight: self.batches_in_flight.max(1),
        }
    }
}

/// Progress of [Command::LoopbackTest]. Stages are `loopback`, `tx_speed` (host → device) and `rx_speed`
/// (device → host).
#[derive(Debug)]
pub enum TestProgress {
    TestStarted(&'static str),
    /// Stage name and how much of its time is over, 0.0 to 1.0
    Completion(&'static str, f32),
    TestCompleted(&'static str),
    /// The test is aborted.
    FatalError(String),
    /// Result of the `loopback` stage.
    LoopbackReport {
        /// Round trips started
        tx_count: u64,
        per_s: f32,
        lost_count: u64,
        data_corrupted_count: u64,
    },
    /// Result of the `tx_speed` and `rx_speed` stages.
    SpeedReport {
        name: &'static str,
        /// Messages sent (`tx_speed`) or received (`rx_speed`)
        count: u64,
        per_s: f32,
        /// Link message bytes (header and data), without framing overhead
        bytes_per_s: f32,
        /// `rx_speed` only: replies missing in the sequence
        lost_count: u64,
        /// `rx_speed` only
        data_corrupted_count: u64,
    },
}

impl Command {
    pub fn disconnect_and_exit(reason: DisconnectReason) -> (Self, oneshot::Receiver<()>) {
        let (tx, rx) = oneshot::channel();
        let cmd = Command::DisconnectAndExit {
            disconnected_tx: Some(tx),
            reason,
        };
        (cmd, rx)
    }
}
