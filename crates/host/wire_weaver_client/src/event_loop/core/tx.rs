//! Tx half: commands in, link messages out. Owns link setup retries, the frame accumulation
//! window, pings and seq allocation.

use crate::rt::StdInstant as Instant;
use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use anyhow::anyhow;
use tracing::{debug, error, info, trace, warn};
use wire_weaver::Priority;
use wire_weaver::grow::GrowBuffer;
use ww_client_core::{LinkTx, SeqNumbers, SetupTimeout, Timed, Transmit};
use ww_client_server::ww_si::Micros;
use ww_link::{DisconnectReason, LinkSetup, Message, Role};
use ww_version::{ApiHashOwned, FullVersionOwned, VersionOwned};

use super::frame_window::FrameWindow;
use super::loopback::{LOOPBACK_HEADER_LEN, LoopbackTest, Status, TestOut};
use super::send_queue::{SendQueue, waiting_priority};
use super::{FullRetry, ToRx, ToTx, is_due};
use crate::DEFAULT_MAX_MESSAGE_LEN;
use crate::client::hold::state::HoldRegistry;
use crate::detail::{DetailRenderer, DetailRenderers};
use crate::event_loop::DeviceHandle;
use crate::event_loop::command::{
    Adopted, Command, EventLoopExitReason, EventLoopResidual, ForwardCheck, ForwardTag, HubMove,
    LoopbackParams, StreamOpenHook, TestProgress,
};
use crate::event_loop::commander::DeviceFacts;
use crate::event_loop::rx_dispatcher::ResponseSender;
use crate::event_loop::transport::FramesOf;
use crate::global_paths::{AbsoluteRetry, GlobalPaths};
use crate::tap::{ClientTap, LinkEvents};
use crate::tracing::TraceEvent;
use crate::{Error, SeqTy};
use std::sync::Arc;

/// Largest seq number that is serialized into 1 byte.
#[cfg(test)]
const SEQ_CYCLE_MAX: SeqTy = 127;

/// Requests that wait for a seq or for room at the device at once; more are refused with [Error::TooManyWaiting].
const WAITING_MAX: usize = 1024;

pub(crate) enum TxInput {
    Command(Command),
    /// All command senders were dropped, disconnect and exit.
    CommanderDropped,
    /// Transport requested via [TxOutput::Connect] is open.
    TransportUp,
    /// Transport could not be opened or a write failed.
    TransportError(String),
    FromRx(ToTx),
    /// In response to [TxCore::poll_timeout] deadline.
    Timer,
    /// The device was handed to the ww hub live (CLT-44) but this program couldn't go on through it: exit as
    /// [TxInput::HandToHub] does, without a `Disconnect` (the device's link is the hub's now).
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    HandedOff,
    /// Another program asked this direct holder to hand the device to the ww hub (CLT-43,
    /// [MessageTx::handover_requested](crate::event_loop::transport::MessageTx::handover_requested)): let go of it
    /// as `disconnect().keep_streams()` does, exiting with [EventLoopExitReason::HandedToHub].
    HandToHub,
    /// The link was given to the program behind the ww hub's tunnel (CLT-98, [Command::GiveBack]): exit without a
    /// `Disconnect`, the device's link is that program's now.
    #[cfg_attr(
        not(feature = "hub"),
        expect(dead_code, reason = "only used with the `hub` feature")
    )]
    GaveBack,
}

pub(crate) enum TxOutput {
    /// Open a transport to the device behind this handle (from [Command::Connect]), its buffers taking messages up
    /// to the host's limit, then feed [TxInput::TransportUp] or [TxInput::TransportError].
    Connect(DeviceHandle, ClientTap, usize),
    /// Link message to write into the framer. Frames that fill up along the way are sent right away,
    /// a partially filled one is kept until [TxOutput::Flush].
    Send {
        kind: u8,
        /// The request's, [ww_link::CONTROL_PRIORITY] for the link's own messages.
        priority: Priority,
        message: Vec<u8>,
    },
    /// Send the current frame now, even if not full. No-op when there is nothing pending.
    Flush,
    ToRx(ToRx),
    /// Send a request with a `GlobalFull` path again with the trait's absolute path, from the device's introspection
    /// data ([GlobalPaths::resend_absolute], SRV-53).
    ResolveAbsolute(Arc<GlobalPaths>, Box<AbsoluteRetry>),
    /// Flush and send all preceding messages, close the transport and stop.
    /// [TxCore::into_residual] returns what a wrapper should hand back to the client.
    Exit(anyhow::Result<EventLoopExitReason>),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// No transport, waiting for [Command::Connect]
    Idle,
    /// Exited (or connect failed); this core is done and a new event loop must be started to connect again
    Exited,
    /// [TxOutput::Connect] emitted, waiting for the transport
    Connecting,
    /// Sending the hello until rx reports DeviceInfo
    Hello,
    /// LinkSetup sent, waiting for rx to report LinkReady
    LinkSetup,
    /// Data can be exchanged
    Up,
    /// The link stays, nothing goes out (CLT-44: the medium is about to be handed over): requests are held, no pings
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    Paused,
}

enum Flow {
    Continue,
    Exit(EventLoopExitReason),
}

/// Request bytes and where to report the response, see [TxCore::held_until_up].
type HeldMessage = (Vec<u8>, Waiter, Option<Box<StreamOpenHook>>);

/// A request that waits for a seq or for room at the device, see [TxCore::waiting].
struct WaitingRequest {
    message: HeldMessage,
    /// The wait counts towards the request's timeout: it fails then, sent or not
    deadline: Instant,
}

/// The device came back with an API whose facts aren't published yet (CLT-81), see [crate::api_gate].
struct NewApi {
    hash: ApiHashOwned,
    /// What the requests until then were built for
    before: Arc<DeviceFacts>,
}

/// A request that waits for the facts of a [NewApi].
struct HeldForApi {
    message: HeldMessage,
    /// The wait counts towards the timeout of a request that is answered
    deadline: Option<Instant>,
}

/// Whether `request` asks for the introspection data of the device's own API, as learning it does.
fn asks_for_api(request: &[u8]) -> bool {
    use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
    use ww_client_server::{PathKind, Request, RequestKind};
    Request::from_ww_bytes(request).is_ok_and(|request| {
        matches!(request.kind, RequestKind::Introspect)
            && matches!(&request.path_kind, PathKind::Absolute { path } if path.is_empty())
    })
}

/// A [Command::LoopbackTest] waiting for the link to come up.
struct HeldLoopback {
    duration: Duration,
    packet_size: Option<usize>,
    params: LoopbackParams,
    progress_tx: tokio::sync::mpsc::UnboundedSender<TestProgress>,
}

/// Who waits for the answer to a request.
enum Waiter {
    /// Nobody: sent with seq 0
    NoReply,
    /// A client call, with its timeout and the caller's trace (SRV-47)
    Response(ResponseSender, Duration, Option<wire_weaver::TraceContext>),
    /// [Command::Forward]: the forward sink, if it is answered (seq 0 otherwise), and whether it may still go out. The
    /// request goes out as it is.
    Forward(ForwardTag, Duration, Option<ForwardCheck>),
}

impl From<Option<(ResponseSender, Duration)>> for Waiter {
    fn from(done_tx: Option<(ResponseSender, Duration)>) -> Self {
        match done_tx {
            Some((done_tx, timeout)) => Waiter::Response(done_tx, timeout, None),
            None => Waiter::NoReply,
        }
    }
}

impl Waiter {
    fn expects_reply(&self) -> bool {
        matches!(
            self,
            Waiter::Response(..) | Waiter::Forward(ForwardTag::Answered(_), ..)
        )
    }

    /// A [Command::Forward] with a tag in `tags`.
    fn is_forward_of(&self, tags: &std::ops::RangeInclusive<u64>) -> bool {
        matches!(self, Waiter::Forward(tag, ..) if tags.contains(&tag.number()))
    }

    fn timeout(&self) -> Duration {
        match self {
            Waiter::NoReply => Duration::ZERO,
            Waiter::Response(_, timeout, _) | Waiter::Forward(_, timeout, _) => *timeout,
        }
    }

    fn set_timeout(&mut self, left: Duration) {
        match self {
            Waiter::NoReply => {}
            Waiter::Response(_, timeout, _) | Waiter::Forward(_, timeout, _) => *timeout = left,
        }
    }

    /// The caller gave up: its future is dropped.
    fn is_gone(&self) -> bool {
        matches!(self, Waiter::Response(done_tx, ..) if done_tx.is_closed())
    }

    /// The request won't go out: tell whoever waits.
    fn fail(self, error: Error, output: &mut VecDeque<TxOutput>) {
        match self {
            Waiter::Response(done_tx, ..) => _ = done_tx.send(Err(error)),
            Waiter::Forward(ForwardTag::Answered(tag), ..) => {
                output.push_back(TxOutput::ToRx(ToRx::ForwardFailed { tag, error }))
            }
            Waiter::NoReply | Waiter::Forward(ForwardTag::Unanswered(_), ..) => {}
        }
    }
}

/// Whether a request may still go out: a level can be lost while it waits, one this client armed or one the sender of a
/// [Command::Forward] knows of, and a commit can lose its staged values with the link.
fn may_go_out(holds: &HoldRegistry, bytes: &[u8], waiter: &Waiter) -> Result<(), Error> {
    match waiter {
        Waiter::Forward(_, _, check) => check.as_ref().map_or(Ok(()), |check| check()),
        Waiter::NoReply => holds.allow_waiting(bytes),
        Waiter::Response(done_tx, ..) => {
            holds.allow_waiting(bytes)?;
            done_tx.may_go()
        }
    }
}

pub(crate) struct TxCore {
    /// Where the connection is, with the stages around the link itself: no medium yet, exited
    phase: Phase,
    /// What the link sends by itself, and when
    link: LinkTx<Instant>,
    output: VecDeque<TxOutput>,
    scratch: GrowBuffer,
    /// Link events into the link's tap
    events: LinkEvents,
    /// [Command::RegisterTracer] before the link exists, subscribed at connect
    pending_tracers: Vec<tokio::sync::mpsc::UnboundedSender<TraceEvent>>,
    /// [Command::SetTap] before the link exists, in place of the connect's tap
    pending_tap: Option<Option<crate::tap::TapSource>>,
    /// The device's `DeviceInfo` bytes, for the session once the link is up
    device_info: Vec<u8>,

    exited_tx: Option<tokio::sync::oneshot::Sender<EventLoopResidual>>,
    /// From a disconnect command, notified by the wrapper once the transport is closed, see [Self::take_disconnected_tx]
    disconnected_tx: Option<tokio::sync::oneshot::Sender<()>>,
    client_version: Option<crate::ClientApi>,
    /// [Command::Connect::client_meta]
    client_meta: Option<Box<ww_link::ClientMetaOwned>>,
    /// [Command::Device]
    device: Box<str>,
    /// Link setup token of the current connection, see [super::new_setup_token]; the link has it once it starts
    token: u64,
    /// From DeviceInfo: the longest message the device takes
    device_max_message_len: usize,
    /// [Command::Connect]`::max_message_len`, sent in LinkSetup: the longest message this host takes. Requests
    /// longer than the smaller of the two are refused ([MessageLimit](crate::MessageLimit), CLT-55).
    host_max_message_len: usize,

    /// Transport's default, [Command::Connect] can override it
    link_setup_timeout: Duration,

    // Seq allocation
    next_seq: SeqTy,
    pub(crate) max_seq: SeqTy,
    in_flight: HashSet<SeqTy>,
    /// The room the requests in flight take at the device
    window: FrameWindow,
    /// `ww_global` id, major and minor version of traits the device answered `TraitNotFound` to with a compact
    /// path: their requests go out with a `GlobalFull` path on this connection (API-20)
    full_only: HashSet<(u32, u32, u32)>,
    /// Where requests with a `GlobalFull` path go when the device answers `TraitNotFound` (SRV-53), from
    /// [Command::GlobalPaths]; None: they are answered with it.
    global_paths: Option<Arc<GlobalPaths>>,
    /// Renderers of typed common-error details by request path (API-80), from [Command::DetailRenderers].
    detail_renderers: Option<Arc<DetailRenderers>>,
    /// The program's holds, from [Command::Holds]
    holds: HoldRegistry,

    /// Messages sent while link setup is in progress, sent out once the link is up.
    /// RxCore reports the connection to the user before LinkReady reaches tx, so the first
    /// requests can legitimately arrive here a bit early.
    /// Also messages sent while a loopback test runs, sent out once it is done.
    held_until_up: SendQueue<HeldMessage>,
    /// Set from link setup until the facts of the device's API are published
    new_api: Option<NewApi>,
    /// Requests that came while [Self::new_api] is set
    held_for_api: SendQueue<HeldForApi>,
    /// The device reads request contexts (SRV-47, `DeviceInfo::request_context`): calls carry their deadline and
    /// trace.
    request_context: bool,
    /// Requests that wait for a seq number to be freed or for room at the device (TR-37), sent by priority as these
    /// come back (CLT-52). While one waits and the link can send, there is none for the next one.
    waiting: SendQueue<WaitingRequest>,
    /// The receivers of [Command::SendDetached] requests not answered yet: kept here, so that rx doesn't take their
    /// caller for gone and cancel them. Dropped once answered (or timed out).
    detached: Vec<crate::event_loop::rx_dispatcher::ResponseReceiver>,

    /// Running [Command::LoopbackTest], only while the link is up
    loopback: Option<LoopbackTest>,
    /// [Command::LoopbackTest] that came during link setup, started once the link is up (rx reports the connection
    /// to the user before LinkReady reaches tx)
    loopback_held: Option<HeldLoopback>,
    /// [Command::Adopt]: the next connection goes on with this link
    adopt: Option<Box<Adopted>>,
    /// [Command::Route]: set by [Self::relink], the link goes through the ww hub now
    route: Option<std::sync::Arc<tokio::sync::watch::Sender<bool>>>,
    /// [Command::MoveToHub]s waiting for the move, answered by [Self::moved]
    moves: Vec<tokio::sync::oneshot::Sender<HubMove>>,
    /// [Command::GiveBack] waiting for the tx task, [Self::take_give_back]
    #[cfg(feature = "hub")]
    give_back: Option<GiveBackDone>,
    /// [Command::MoveToDirect] waiting for the tx task, [Self::take_move_to_direct]
    #[cfg(feature = "hub")]
    move_to_direct: Option<Box<MoveToDirect>>,
    /// Since [Self::taken_back], until rx answers [ToTx::Rekeyed]: [ToTx::Freed] names tunnel seqs, not the device's
    rekeying: bool,
}

/// Where [Command::GiveBack] is answered.
#[cfg(feature = "hub")]
pub(crate) type GiveBackDone =
    tokio::sync::oneshot::Sender<Result<crate::event_loop::command::GaveBack, String>>;
#[cfg(feature = "hub")]
use crate::event_loop::live_back::{DirectMove, MoveToDirect};

/// What [TxCore::link_part] gives for the link residual (CLT-44).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "hub"),
    allow(dead_code, reason = "only used with the `hub` feature")
)]
pub(crate) struct TxPart {
    pub token: u64,
    pub device_info: Vec<u8>,
    pub ping_in: Duration,
    pub next_seq: SeqTy,
    pub max_seq: SeqTy,
    pub in_flight: Vec<SeqTy>,
    pub full_only: Vec<(u32, u32, u32)>,
}

/// Put the call's terms on `request` (SRV-47): what is left of its `timeout` as the deadline, and `trace`. A request
/// that can't be read is left as it is.
fn with_context(
    request: &mut Vec<u8>,
    timeout: Duration,
    trace: Option<wire_weaver::TraceContext>,
) {
    use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, SerializeShrinkWrapOwned, UNib32};
    let Ok(mut owned) =
        ww_client_server::Request::from_ww_bytes(request).and_then(|request| request.make_owned())
    else {
        return;
    };
    let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    owned.context = Some(Box::new(ww_client_server::RequestContext {
        trace,
        deadline: Some(ww_client_server::ww_si::Millis::new(UNib32(millis))),
        forwarded_for: None,
        principal: None,
    }));
    if let Ok(bytes) = owned.to_ww_bytes_owned() {
        *request = bytes;
    }
}

fn link_setup<'a>(
    client: &'a crate::ClientApi,
    host_max_message_len: usize,
    token: u64,
    meta: Option<&'a ww_link::ClientMetaOwned>,
) -> Message<'a> {
    Message::LinkSetup(LinkSetup {
        host_user_version: client.version.as_ref(),
        host_max_message_len: host_max_message_len.try_into().unwrap_or(u32::MAX),
        token,
        client_meta: meta.map(crate::client_meta::as_wire),
        host_user_wire: client.wire,
        host_model_wire: Some(ww_client_server::WIRE_VERSION),
    })
}

/// The payload of a link message, encoded in `scratch`, which grows to it up to its limit.
fn encoded(scratch: &mut GrowBuffer, msg: &Message<'_>) -> Result<Vec<u8>, ww_link::Error> {
    let mut payload = Vec::new();
    scratch
        .write(|buf| {
            // the one error of `encode`: a longer buffer may do
            let (_, bytes) = msg
                .encode(buf)
                .map_err(|_| wire_weaver::shrink_wrap::Error::OutOfBoundsWriteRawSlice)?;
            payload = bytes.to_vec();
            Ok(bytes.len())
        })
        .map_err(|_| ww_link::Error::ScratchTooSmall)?;
    Ok(payload)
}

impl TxCore {
    /// `link_setup_timeout` is the transport's default, see [Transport::link_setup_timeout].
    pub fn new(link_setup_timeout: Duration) -> Self {
        TxCore {
            phase: Phase::Idle,
            link: LinkTx::new(),
            output: VecDeque::new(),
            scratch: GrowBuffer::new(DEFAULT_MAX_MESSAGE_LEN),
            events: LinkEvents::default(),
            pending_tracers: Vec::new(),
            pending_tap: None,
            device_info: Vec::new(),
            exited_tx: None,
            disconnected_tx: None,
            client_version: None,
            client_meta: None,
            device: "the device".into(),
            token: 0,
            device_max_message_len: DEFAULT_MAX_MESSAGE_LEN,
            host_max_message_len: DEFAULT_MAX_MESSAGE_LEN,
            link_setup_timeout,
            next_seq: 1,
            max_seq: crate::DEFAULT_MAX_SEQ,
            in_flight: HashSet::new(),
            window: FrameWindow::default(),
            full_only: HashSet::new(),
            global_paths: None,
            detail_renderers: None,
            holds: HoldRegistry::default(),
            held_until_up: SendQueue::default(),
            new_api: None,
            held_for_api: SendQueue::default(),
            request_context: false,
            waiting: SendQueue::default(),
            detached: Vec::new(),
            loopback: None,
            loopback_held: None,
            adopt: None,
            route: None,
            moves: Vec::new(),
            #[cfg(feature = "hub")]
            give_back: None,
            #[cfg(feature = "hub")]
            move_to_direct: None,
            rekeying: false,
        }
    }

    /// Stops sending (CLT-44): what accumulated goes out first (the wrapper writes and flushes the outputs), then
    /// requests are held and pings stop until [Self::resume] or [Self::relink]. False when the link isn't up or a
    /// loopback test runs: it can't be paused then.
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    pub fn pause(&mut self, now: Instant) -> bool {
        if self.phase != Phase::Up || self.loopback.is_some() {
            return false;
        }
        self.link.pause(now);
        self.try_send_link_messages();
        self.phase = Phase::Paused;
        true
    }

    /// The paused link goes on over the same medium (a handover that didn't happen): held requests go out.
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    pub fn resume(&mut self, now: Instant) {
        if self.phase != Phase::Paused {
            return;
        }
        self.link.resume(now);
        self.phase = Phase::Up;
        self.release_held(now);
    }

    /// The paused link goes on over another medium, to the ww hub that adopted the device (CLT-44): a new link setup
    /// with the hub, keeping seqs, requests in flight and what waits for them; held requests go out once it is up.
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    pub fn relink(&mut self, now: Instant) {
        if self.phase != Phase::Paused {
            return;
        }
        if let Some(route) = &self.route {
            route.send_replace(true);
        }
        self.token = super::new_setup_token();
        self.output
            .push_back(TxOutput::ToRx(ToRx::Relink { token: self.token }));
        self.phase = Phase::Connecting;
        if let Err(e) = self.on_transport_up(now) {
            warn!("the hello to the ww hub is not sent: {e}");
        }
    }

    /// A [Command::MoveToHub] waits: the tx task hands the link to the hub as if another program asked.
    pub fn move_asked(&self) -> bool {
        !self.moves.is_empty()
    }

    /// Answers the [Command::MoveToHub]s waiting: a handover, asked for by them or by another program, went `how`.
    pub fn moved(&mut self, how: HubMove) {
        for done_tx in self.moves.drain(..) {
            _ = done_tx.send(how);
        }
    }

    /// The [Command::GiveBack] waiting, for the tx task to give the link away (CLT-98).
    #[cfg(feature = "hub")]
    pub fn take_give_back(&mut self) -> Option<GiveBackDone> {
        self.give_back.take()
    }

    /// The [Command::MoveToDirect] waiting, for the tx task to take the link back from the hub (CLT-98).
    #[cfg(feature = "hub")]
    pub fn take_move_to_direct(&mut self) -> Option<Box<MoveToDirect>> {
        self.move_to_direct.take()
    }

    /// The paused link goes on directly to the device, over a medium that took the ww hub's link over (CLT-98): the
    /// hub's token, seqs in flight and limits; requests waiting under tunnel seqs wait under the device's (`map`:
    /// tunnel seq to device seq). Held requests go out now.
    #[cfg(feature = "hub")]
    pub fn taken_back(
        &mut self,
        now: Instant,
        link: &crate::adopt::LinkResidualOwned,
        device_info: ww_link::DeviceInfoOwned,
        map: std::collections::HashMap<SeqTy, SeqTy>,
    ) {
        assert!(
            self.phase == Phase::Paused,
            "a link is taken back while paused only"
        );
        info!(
            "took the live link back from the ww hub (token {:#x})",
            link.token
        );
        self.token = link.token;
        self.device_info = link.device_info.clone();
        self.link.restore(
            now,
            link.token,
            Micros::new(device_info.packet_accumulation_time_us),
            Duration::from_millis(link.ping_in_ms.into()),
        );
        self.device_max_message_len = device_info.dev_max_message_len as usize;
        self.request_context = device_info.request_context;
        self.window.set_room(device_info.rx_frames);
        self.next_seq = link.next_seq.clamp(1, self.max_seq.max(1));
        self.in_flight = link.in_flight.iter().copied().collect();
        self.window.clear();
        self.full_only = link
            .full_only
            .iter()
            .map(|t| (t.id, t.major, t.minor))
            .collect();
        self.phase = Phase::Up;
        if let Some(route) = &self.route {
            route.send_replace(false);
        }
        let mapped: std::collections::HashSet<SeqTy> = map.values().copied().collect();
        let late = link
            .in_flight
            .iter()
            .copied()
            .filter(|s| !mapped.contains(s))
            .collect();
        self.rekeying = true;
        self.output
            .push_back(TxOutput::ToRx(ToRx::TakenBack(Box::new(
                super::TakenBack {
                    token: link.token,
                    device_info,
                    last_rx_ago: Duration::from_millis(link.last_rx_ms_ago.into()),
                    map,
                    late,
                },
            ))));
        self.release_held(now);
    }

    /// How the medium that opened counts frames, see [MessageTx::frames_of](crate::event_loop::transport::MessageTx).
    pub fn set_frames_of(&mut self, frames_of: Option<FramesOf>) {
        self.window.set_frames_of(frames_of);
    }

    /// The waiting requests go out, without those that are too late or that nobody waits for anymore.
    fn send_waiting(&mut self, now: Instant) {
        self.drop_waiting(now);
        self.send_fitting(now);
    }

    /// Drops the waiting requests whose timeout ended, which fail, and those whose caller went away.
    fn drop_waiting(&mut self, now: Instant) {
        let gone = self
            .waiting
            .extract(|request| is_due(Some(request.deadline), now) || request.message.1.is_gone());
        for WaitingRequest { message, .. } in gone {
            debug!("a waiting request timed out or its caller went away, not sent");
            message.1.fail(Error::Timeout, &mut self.output);
        }
    }

    /// When the first waiting request times out.
    fn waiting_due(&self) -> Option<Instant> {
        self.waiting.iter().map(|request| request.deadline).min()
    }

    /// The waiting requests go out, by priority, as far as seqs are free and the device has room. One that doesn't
    /// fit holds back the ones after it, or it would never go.
    fn send_fitting(&mut self, now: Instant) {
        while self.phase == Phase::Up && self.loopback.is_none() {
            let Some(next) = self.waiting.peek_mut() else {
                return;
            };
            if let Err(lost) = may_go_out(&self.holds, &next.message.0, &next.message.1) {
                debug!("not sent: {lost}");
                if let Some(request) = self.waiting.pop() {
                    request.message.1.fail(lost, &mut self.output);
                }
                continue;
            }
            // the device and rx get what the wait left of it
            let left = next.deadline.saturating_duration_since(now);
            next.message.1.set_timeout(left);
            let before = self.next_seq;
            let Some(seq) = self.next_seq() else {
                return;
            };
            if !self.has_room_for_next(seq) {
                self.in_flight.remove(&seq);
                // not to `seq`: one above the cycle would take the counter out of it
                self.next_seq = before;
                return;
            }
            if let Some(request) = self.waiting.pop() {
                self.send_with_seq(now, seq, request.message);
            }
        }
    }

    /// Whether the device has room for the next waiting request, sent with `seq` (TR-37).
    fn has_room_for_next(&self, seq: SeqTy) -> bool {
        if !self.window.limits() {
            return true;
        }
        let Some(request) = self.waiting.peek() else {
            return true;
        };
        let (bytes, waiter, _) = &request.message;
        let mut bytes = bytes.clone();
        // one that can't be sent takes no room
        self.seal(seq, &mut bytes, waiter).is_err() || self.window.fits(&bytes)
    }

    /// The paused link's state, for the link residual (CLT-44).
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    /// The longest message this host takes, as sent in LinkSetup.
    pub fn host_max_message_len(&self) -> usize {
        self.host_max_message_len
    }

    /// This host's and the device's limits; the link's is the smaller one.
    pub fn message_limit(&self) -> crate::MessageLimit {
        crate::MessageLimit {
            host: self.host_max_message_len,
            device: self.device_max_message_len,
        }
    }

    /// The link's state for the residual a hub keeps across a reconnect (CLT-44).
    #[cfg(any(feature = "hub", test))]
    pub fn link_part(&self) -> TxPart {
        let mut in_flight: Vec<SeqTy> = self.in_flight.iter().copied().collect();
        in_flight.sort_unstable();
        let mut full_only: Vec<_> = self.full_only.iter().copied().collect();
        full_only.sort_unstable();
        TxPart {
            token: self.token,
            device_info: self.device_info.clone(),
            ping_in: self.link.ping_in(),
            next_seq: self.next_seq,
            max_seq: self.max_seq,
            in_flight,
            full_only,
        }
    }

    fn release_held(&mut self, now: Instant) {
        if let Some(t) = self.loopback_held.take() {
            self.start_loopback_test(now, t.duration, t.packet_size, t.params, t.progress_tx);
        }
        self.send_held(now);
    }

    /// Hands on what was held, by priority; a loopback test that just started holds it again.
    fn send_held(&mut self, now: Instant) {
        let mut held = std::mem::take(&mut self.held_until_up);
        while let Some((bytes, done_tx, hook)) = held.pop() {
            self.on_send_message(now, bytes, done_tx, hook);
        }
        // what waited for a seq when the link was paused or the test started
        self.send_waiting(now);
    }

    pub fn handle(&mut self, now: Instant, input: TxInput) {
        let r = match input {
            TxInput::Command(cmd) => self.on_command(now, cmd),
            TxInput::CommanderDropped => {
                info!("all command senders were dropped, exiting");
                self.send_disconnect(DisconnectReason::CommanderDropped);
                Ok(Flow::Exit(EventLoopExitReason::CommanderDropped))
            }
            TxInput::TransportUp => self
                .on_transport_up(now)
                .map(|()| Flow::Continue)
                .map_err(Into::into),
            TxInput::TransportError(e) => {
                self.events.error(&e);
                Err(anyhow!(Error::Transport(e)))
            }
            TxInput::FromRx(msg) => self.on_from_rx(now, msg),
            TxInput::Timer => self.on_timer(now),
            TxInput::HandedOff => {
                warn!(
                    "the ww hub has the device, but the tunnel to it failed: reconnecting through it"
                );
                self.output.push_back(TxOutput::ToRx(ToRx::KeepStreams));
                self.events.disconnected("handed to the ww hub", true);
                self.phase = Phase::Exited;
                Ok(Flow::Exit(EventLoopExitReason::HandedToHub))
            }
            TxInput::GaveBack => {
                info!("gave the live link to the program behind the ww hub's tunnel");
                self.events
                    .disconnected("given to the program behind the tunnel", false);
                self.phase = Phase::Exited;
                Ok(Flow::Exit(EventLoopExitReason::GivenBack))
            }
            TxInput::HandToHub => {
                info!(
                    "handing the device to the ww hub (keeping streams for the reconnect through it)"
                );
                self.output.push_back(TxOutput::ToRx(ToRx::KeepStreams));
                self.events.disconnected("handed to the ww hub", true);
                self.send_disconnect(DisconnectReason::RequestByUser);
                Ok(Flow::Exit(EventLoopExitReason::HandedToHub))
            }
        };
        match r {
            Ok(Flow::Continue) => {}
            Ok(Flow::Exit(reason)) => self.exit(Ok(reason), true),
            Err(e) => self.exit(Err(e), true),
        }
    }

    pub fn poll_output(&mut self) -> Option<TxOutput> {
        self.output.pop_front()
    }

    /// Earliest instant at which [TxInput::Timer] should be fed, None if nothing is scheduled.
    /// Feed pending [TxInput::FromRx] messages before the timer: deadlines (e.g. loopback echo timeouts) count on
    /// them.
    pub fn poll_timeout(&self) -> Option<Instant> {
        match self.phase {
            Phase::Hello | Phase::LinkSetup => self.link.poll_timeout(),
            Phase::Up => [
                self.link.poll_timeout(),
                self.loopback.as_ref().map(|t| t.poll_timeout()),
                self.waiting_due(),
                self.held_for_api_due(),
            ]
            .into_iter()
            .flatten()
            .min(),
            Phase::Idle | Phase::Exited | Phase::Connecting | Phase::Paused => None,
        }
    }

    /// Sender from a disconnect command, if that is why tx exited. Must only be notified after the transport
    /// is closed: user code is waiting on it to re-connect, possibly to the same device.
    pub fn take_disconnected_tx(&mut self) -> Option<tokio::sync::oneshot::Sender<()>> {
        self.disconnected_tx.take()
    }

    /// Everything the client needs after [TxOutput::Exit] to report the result or re-connect later.
    /// `connected_tx` is returned by [super::RxCore::into_connected_tx] if it was not consumed.
    pub fn into_residual(
        self,
        cmd_rx: tokio::sync::mpsc::Receiver<Command>,
        connected_tx: Option<tokio::sync::oneshot::Sender<crate::device_info::ConnectionInfo>>,
        result: anyhow::Result<EventLoopExitReason>,
    ) -> (
        Option<tokio::sync::oneshot::Sender<EventLoopResidual>>,
        EventLoopResidual,
    ) {
        (
            self.exited_tx,
            EventLoopResidual {
                cmd_rx,
                connected_tx,
                result,
            },
        )
    }

    // Inputs

    fn on_command(&mut self, now: Instant, cmd: Command) -> anyhow::Result<Flow> {
        match cmd {
            Command::Connect {
                handle,
                client_version,
                max_seq,
                max_message_len,
                link_setup_timeout_ms,
                tap,
                client_meta,
                keep_streams_on_loss,
                peer_timeout,
                connected_tx,
                failed_tx,
            } => {
                if self.phase != Phase::Idle {
                    // proper way to re-connect to the same device, or another one, is to tear down this event loop
                    // then take the residual and start a new one, sending a connect command there
                    let why = if self.phase == Phase::Exited {
                        "event loop already exited, start a new one to connect again"
                    } else {
                        "already connected"
                    };
                    warn!("ignoring Connect: {why}");
                    if let Some(tx) = connected_tx {
                        _ = tx.send(crate::device_info::ConnectionInfo::err(anyhow!(why)));
                    }
                    return Ok(Flow::Continue);
                }
                self.exited_tx = failed_tx;
                self.max_seq = max_seq;
                let max_message_len = max_message_len as usize;
                self.host_max_message_len = max_message_len;
                // link messages (link setup, loopback) are encoded here, at most what the host takes
                self.scratch = GrowBuffer::new(max_message_len);
                if let Some(ms) = link_setup_timeout_ms {
                    self.link_setup_timeout = Duration::from_millis(ms.get().into());
                }
                self.client_version = Some(*client_version.clone());
                self.client_meta = client_meta;
                self.token = super::new_setup_token();
                self.phase = Phase::Connecting;
                let tap = self.pending_tap.take().unwrap_or(tap);
                let link = ClientTap::new(tap.as_ref());
                link.know_armings(self.holds.arming_paths());
                for tx in self.pending_tracers.drain(..) {
                    link.add_tracer(tx);
                }
                self.events.set(link.clone());
                // an adopted link: the medium goes on where the other program's stopped, from what it left
                let handle = match self.adopt.as_mut() {
                    Some(a) => Box::new(crate::event_loop::transport::Adopting {
                        handle,
                        medium: crate::adopt::MediumResidualOwned {
                            kind: a.medium.kind.clone(),
                            bytes: std::mem::take(&mut a.medium.bytes),
                        },
                    }),
                    None => handle,
                };
                self.output
                    .push_back(TxOutput::Connect(handle, link.clone(), max_message_len));
                // rx needs these to check DeviceInfo and to report the connection
                self.output.push_back(TxOutput::ToRx(ToRx::TransportUp {
                    client_version,
                    host_max_message_len: max_message_len,
                    token: self.token,
                    connected_tx,
                    link,
                    keep_streams_on_loss,
                    peer_timeout,
                    holds: self.holds.clone(),
                }));
            }
            Command::RegisterTracer { trace_event_tx } => match self.events.link() {
                Some(link) => link.add_tracer(trace_event_tx),
                None => self.pending_tracers.push(trace_event_tx),
            },
            Command::SetTap { tap } => match self.events.link() {
                Some(link) => link.set_tap(tap.as_ref()),
                None => self.pending_tap = Some(tap),
            },
            Command::DisconnectKeepStreams {
                disconnected_tx,
                reason,
            } => {
                info!("disconnecting on user request (but keeping streams ready for re-use)");
                self.disconnected_tx = disconnected_tx;
                return Ok(self.exit_keeping_streams(reason, "client request"));
            }
            Command::Ping => {
                if self.phase == Phase::Up {
                    trace!("sending ping on request");
                    self.link.ping(now);
                    self.send_link_messages()?;
                }
            }
            Command::StopAttempt => {
                if matches!(self.phase, Phase::Idle | Phase::Exited) {
                    // left in the channel by an attempt whose loop exited by itself: nothing here to stop
                    debug!("ignoring StopAttempt: no connection under way");
                    return Ok(Flow::Continue);
                }
                debug!("connection attempt stopped (keeping streams)");
                return Ok(
                    self.exit_keeping_streams(DisconnectReason::RequestByUser, "attempt stopped")
                );
            }
            Command::DisconnectAndExit {
                disconnected_tx,
                reason,
            } => {
                info!("disconnecting and stopping event loop on user request");
                self.events.disconnected("client request", false);
                self.send_disconnect(reason);
                self.disconnected_tx = disconnected_tx;
                return Ok(Flow::Exit(EventLoopExitReason::DisconnectCommand));
            }
            Command::Run(start) => start(),
            Command::GlobalPaths(paths) => {
                self.global_paths = Some(paths);
                self.on_facts_published(now);
            }
            Command::DetailRenderers(renderers) => self.detail_renderers = Some(renderers),
            Command::Holds(holds) => self.holds = holds,
            Command::Device(device) => self.device = device,
            Command::Route(route) => self.route = Some(route),
            #[cfg(feature = "hub")]
            Command::GiveBack { done_tx } => {
                if self.phase != Phase::Up || self.give_back.is_some() {
                    _ = done_tx.send(Err(format!("the link is {:?}", self.phase)));
                } else {
                    self.give_back = Some(done_tx);
                }
            }
            #[cfg(feature = "hub")]
            Command::MoveToDirect(m) => {
                if self.route.as_ref().is_some_and(|r| !*r.borrow()) {
                    _ = m.done_tx.send(DirectMove::Already);
                } else if self.phase != Phase::Up || self.move_to_direct.is_some() {
                    _ = m
                        .done_tx
                        .send(DirectMove::NotLive(format!("the link is {:?}", self.phase)));
                } else {
                    self.move_to_direct = Some(m);
                }
            }
            Command::MoveToHub { done_tx } => {
                if self.route.as_ref().is_some_and(|r| *r.borrow()) {
                    _ = done_tx.send(HubMove::Live);
                } else {
                    self.moves.push(done_tx);
                }
            }
            Command::SendMessage {
                bytes,
                done_tx,
                trace,
            } => {
                let waiter = match done_tx {
                    Some((done_tx, timeout)) => Waiter::Response(done_tx, timeout, trace),
                    None => Waiter::NoReply,
                };
                self.on_send_message(now, bytes, waiter, None);
            }
            Command::SendDetached {
                bytes,
                timeout,
                trace,
            } => {
                let (done_tx, done_rx) = tokio::sync::oneshot::channel();
                self.forget_answered_detached();
                self.detached.push(done_rx);
                self.on_send_message(
                    now,
                    bytes,
                    Waiter::Response(done_tx.into(), timeout, trace),
                    None,
                );
            }
            Command::Forward {
                bytes,
                tag,
                timeout,
                check,
            } => {
                let waiter = Waiter::Forward(tag, timeout, check);
                self.on_send_message(now, bytes, waiter, None);
                // not sent (too long, not up): nothing waits
                self.link.hold();
            }
            Command::ForwardGone { tags } => {
                let waiting = self
                    .waiting
                    .extract(|request| request.message.1.is_forward_of(&tags))
                    .into_iter()
                    .map(|request| request.message);
                let held = self
                    .held_until_up
                    .extract(|message| message.1.is_forward_of(&tags));
                for (_, waiter, _) in waiting.chain(held) {
                    waiter.fail(Error::Disconnected, &mut self.output);
                }
                // one of them may have held back others that fit
                self.send_waiting(now);
            }
            Command::Adopt { adopted } => {
                if self.phase == Phase::Idle {
                    self.adopt = Some(adopted);
                } else {
                    warn!("ignoring Adopt: already connected");
                }
            }
            Command::ForwardSink { sink } => {
                self.output
                    .push_back(TxOutput::ToRx(ToRx::ForwardSink(sink)));
            }
            Command::CallerGone => {
                // sent already: rx cancels it
                self.output.push_back(TxOutput::ToRx(ToRx::CallerGone));
                self.held_until_up.extract(|message| message.1.is_gone());
                self.held_for_api.extract(|held| held.message.1.is_gone());
                self.send_waiting(now);
            }
            Command::ForwardFlush => {
                if self.link.is_unflushed() {
                    self.flush(now);
                }
            }
            Command::ForwardLoopback { repeat, seq, data } => {
                if self.phase == Phase::Up && self.loopback.is_none() {
                    self.send(&Message::Loopback {
                        repeat,
                        seq,
                        data: &data,
                    })?;
                    self.written(now);
                    self.link.hold();
                } else {
                    debug!("forwarded loopback while not up or a test runs, dropping");
                }
            }
            Command::OpenStream {
                bytes,
                done_tx,
                timeout,
                hook,
            } => {
                self.on_send_message(
                    now,
                    bytes,
                    Waiter::Response(done_tx, timeout, None),
                    Some(hook),
                );
            }
            Command::OnStreamEvent {
                path_kind,
                stream_event_tx,
                registered_tx,
                sink,
                mount,
            } => {
                self.output.push_back(TxOutput::ToRx(ToRx::OnStreamEvent {
                    path_kind,
                    stream_event_tx,
                    registered_tx,
                    sink,
                    mount,
                }));
            }
            Command::ObserveRoute { hook } => {
                self.output
                    .push_back(TxOutput::ToRx(ToRx::ObserveRoute { hook }));
            }
            Command::LoopbackTest {
                test_duration,
                packet_size,
                params,
                progress_tx,
            } => self.start_loopback_test(now, test_duration, packet_size, *params, progress_tx),
        }
        Ok(Flow::Continue)
    }

    /// Drop the receivers of the [Command::SendDetached] requests that were answered, timed out or failed.
    fn forget_answered_detached(&mut self) {
        self.detached.retain_mut(|done_rx| {
            matches!(
                done_rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            )
        });
    }

    fn on_send_message(
        &mut self,
        now: Instant,
        bytes: Vec<u8>,
        done_tx: Waiter,
        hook: Option<Box<StreamOpenHook>>,
    ) {
        if matches!(
            self.phase,
            Phase::Connecting | Phase::Hello | Phase::LinkSetup | Phase::Paused
        ) || self.loopback.is_some()
        {
            trace!("holding SendMessage until link is up and no loopback test runs");
            self.held_until_up
                .push(waiting_priority(&bytes), (bytes, done_tx, hook));
            return;
        }
        if self.phase != Phase::Up {
            warn!("ignoring SendMessage while disconnected");
            done_tx.fail(Error::Disconnected, &mut self.output);
            return;
        }
        if self.new_api.is_some() && !asks_for_api(&bytes) {
            return self.hold_for_api(now, (bytes, done_tx, hook));
        }
        if let Err(lost) = may_go_out(&self.holds, &bytes, &done_tx) {
            debug!("not sent: {lost}");
            done_tx.fail(lost, &mut self.output);
            return;
        }
        if !done_tx.expects_reply() {
            return self.send_with_seq(now, 0, (bytes, done_tx, hook));
        }
        self.drop_waiting(now);
        if self.waiting.len() >= WAITING_MAX {
            warn!("{WAITING_MAX} requests wait to be sent already, refusing another one");
            let error = Error::TooManyWaiting { limit: WAITING_MAX };
            done_tx.fail(error, &mut self.output);
            return;
        }
        // with others already waiting no seq is free, it takes its place among them; where frames count, it may be
        // a shorter one that goes first and fits
        let may_go = self.waiting.is_empty() || self.window.limits();
        let request = WaitingRequest {
            deadline: now + done_tx.timeout(),
            message: (bytes, done_tx, hook),
        };
        let priority = waiting_priority(&request.message.0);
        self.waiting.push(priority, request);
        if may_go {
            self.send_fitting(now);
        }
        if !self.waiting.is_empty() {
            trace!("all seq numbers in flight or no room at the device, the request waits");
        }
    }

    /// Keeps a request until the facts of the device's new API are published.
    fn hold_for_api(&mut self, now: Instant, message: HeldMessage) {
        let (bytes, waiter, _) = &message;
        let is_answered = waiter.expects_reply();
        if is_answered && self.held_for_api.len() >= WAITING_MAX {
            warn!("{WAITING_MAX} requests wait for the device's new API, refusing another one");
            let error = Error::TooManyWaiting { limit: WAITING_MAX };
            message.1.fail(error, &mut self.output);
            return;
        }
        trace!("holding a request until the device's new API is known");
        let deadline = is_answered.then(|| now + waiter.timeout());
        let priority = waiting_priority(bytes);
        self.held_for_api
            .push(priority, HeldForApi { message, deadline });
    }

    /// The facts of the device's API were replaced: the requests held for them go out, those that don't hold on it
    /// fail. All of them came before, so they were built for the API before.
    fn on_facts_published(&mut self, now: Instant) {
        let Some(gate) = self.global_paths.as_ref().map(|paths| paths.gate().clone()) else {
            return;
        };
        let Some(facts) = gate.now() else {
            return;
        };
        let known = &facts.connected_device.user_api_hash.no_docs;
        // told of an earlier link otherwise
        let Some(NewApi { before, .. }) = self.new_api.take_if(|new| new.hash == *known) else {
            return;
        };
        let check = |bytes: &[u8]| gate.check(&before, &facts, bytes);
        for (bytes, waiter, _) in self
            .held_until_up
            .extract(|message| check(&message.0).is_err())
        {
            if let Err(e) = check(&bytes) {
                debug!("not sent: {e}");
                waiter.fail(e, &mut self.output);
            }
        }
        self.drop_held_for_api(now);
        let mut held = std::mem::take(&mut self.held_for_api);
        while let Some(HeldForApi { message, deadline }) = held.pop() {
            let (bytes, mut waiter, hook) = message;
            if let Err(e) = check(&bytes) {
                debug!("not sent: {e}");
                waiter.fail(e, &mut self.output);
                continue;
            }
            if let Some(deadline) = deadline {
                waiter.set_timeout(deadline.saturating_duration_since(now));
            }
            self.on_send_message(now, bytes, waiter, hook);
        }
    }

    /// Fails the requests held for the device's new API whose timeout ended.
    fn drop_held_for_api(&mut self, now: Instant) {
        for held in self.held_for_api.extract(|held| is_due(held.deadline, now)) {
            debug!("a request timed out before the device's new API was known, not sent");
            held.message.1.fail(Error::Timeout, &mut self.output);
        }
    }

    /// When the first request held for the device's new API times out.
    fn held_for_api_due(&self) -> Option<Instant> {
        self.held_for_api.iter().filter_map(|h| h.deadline).min()
    }

    /// Puts `seq` and the call's terms on a request, as it goes out, and gives what to send instead when the device
    /// doesn't know its trait. Fails for one that can't be sent.
    fn seal(
        &self,
        seq: SeqTy,
        bytes: &mut Vec<u8>,
        waiter: &Waiter,
    ) -> Result<Option<Box<FullRetry>>, Error> {
        // the call's terms go on the request only for a device that said it reads them: an older one, a firmware
        // too, would take the context's flag for the reserved bit and misread the rest (SRV-47)
        if self.request_context
            && let Waiter::Response(_, timeout, trace) = waiter
        {
            with_context(bytes, *timeout, *trace);
        }
        let retry = match waiter {
            Waiter::Forward(..) => None,
            _ => self.global_retry(bytes),
        };
        // NOTE: this is the only use of Request in this crate, a bit unfortunate to mix it in here, but otherwise
        // every CommandSender have to get a unique seq number somehow and previous implementation that was doing that
        // was much uglier and had limitations (see the last use of it at git sha: 0113fa4)
        // Requests are serialized with a 5-byte seq placeholder, drop the part of it not needed for this seq.
        let trimmed_len = ww_client_server::Request::set_seq(bytes, seq)
            .map(|trimmed| trimmed.len())
            .map_err(|e| Error::Other(format!("malformed request: {e:?}")))?;
        bytes.drain(..bytes.len() - trimmed_len);
        let limit = self.message_limit();
        if bytes.len() > limit.agreed() {
            return Err(Error::MessageTooBig {
                what: wire_weaver::call::MessageKind::Request,
                len: Some(bytes.len()),
                limit,
            });
        }
        Ok(retry)
    }

    /// Sends a request with `seq` in its place (0: no answer expected), or fails it and frees `seq`.
    fn send_with_seq(&mut self, now: Instant, seq: SeqTy, (mut bytes, done_tx, hook): HeldMessage) {
        let retry = match self.seal(seq, &mut bytes, &done_tx) {
            Ok(retry) => retry,
            Err(error) => {
                warn!("{error}, dropping");
                self.in_flight.remove(&seq);
                done_tx.fail(error, &mut self.output);
                return;
            }
        };
        if done_tx.expects_reply() {
            self.window.sent(seq, &bytes);
        }
        // read once seq is in its place: in the placeholder's zeros it would be misread
        let priority = ww_client_server::Request::peek_priority(&bytes).unwrap_or_default();
        // Expect goes out before the request bytes, so rx knows about the seq before the answer can arrive
        match done_tx {
            Waiter::Response(done_tx, timeout, _) => {
                let detail = self.detail_renderer(&bytes);
                self.output.push_back(TxOutput::ToRx(ToRx::Expect {
                    seq,
                    done_tx,
                    timeout,
                    priority,
                    hook,
                    retry,
                    detail,
                }))
            }
            Waiter::Forward(ForwardTag::Answered(tag), timeout, _) => self
                .output
                .push_back(TxOutput::ToRx(ToRx::ExpectForward { seq, tag, timeout })),
            Waiter::NoReply | Waiter::Forward(ForwardTag::Unanswered(_), ..) => {}
        }
        self.output.push_back(TxOutput::Send {
            kind: ww_link::Kind::Data0 as u8,
            priority,
            message: bytes,
        });
        match priority.is_urgent() {
            // an urgent request (CLT-50) doesn't wait for the window, it takes what accumulated before it along
            true => self.flush(now),
            false => self.written(now),
        }
    }

    /// Renderer of the typed common-error details of the request in `bytes`: its API's (API-80).
    fn detail_renderer(&self, bytes: &[u8]) -> Option<DetailRenderer> {
        use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
        let renderers = self.detail_renderers.as_ref().filter(|r| r.any())?;
        let req = ww_client_server::Request::from_ww_bytes(bytes).ok()?;
        renderers.for_path(&req.path_kind)
    }

    /// What to do with a request with a global trait path when the device answers `TraitNotFound`, see [FullRetry].
    ///
    /// A request with a `GlobalCompact` path (API-20) goes out with the trait's `GlobalFull` path instead when the
    /// device answered `TraitNotFound` to its id before on this connection; otherwise the full form is returned, for
    /// rx to send again on `TraitNotFound`. A request with a `GlobalFull` path is kept as it is, for the connection's
    /// [GlobalPaths] to send again with an absolute path (SRV-53). None for other requests, for ids the registry
    /// doesn't name a trait with, and for `GlobalFull` paths on a connection without [GlobalPaths].
    fn global_retry(&self, bytes: &mut Vec<u8>) -> Option<Box<FullRetry>> {
        use wire_weaver::shrink_wrap::{DeserializeShrinkWrap, SerializeShrinkWrapOwned};
        use ww_client_server::{PathKind, PathKindOwned, Request};
        let req = Request::from_ww_bytes(bytes).ok()?;
        let (gid, path_from_trait) = match &req.path_kind {
            PathKind::GlobalCompact {
                gid,
                path_from_trait,
            } => (gid, path_from_trait),
            PathKind::GlobalFull { .. } if self.global_paths.is_some() => {
                return Some(Box::new(FullRetry {
                    compact: None,
                    bytes: bytes.clone(),
                }));
            }
            _ => return None,
        };
        let compact_id = gid.gid.id.0;
        let entry = ww_global::entry(compact_id)
            .filter(|e| e.kind == ww_global::EntryKind::Trait && e.retired.is_none())?;
        let (crate_name, Some(trait_name)) = entry.split() else {
            return None;
        };
        let mut full = req.make_owned().ok()?;
        full.seq = wire_weaver::prelude::UVlq32Backfill(0);
        full.path_kind = PathKindOwned::GlobalFull {
            gid: FullVersionOwned::new(
                crate_name.into(),
                VersionOwned::new(gid.major.0, gid.minor.0, gid.patch.0),
            ),
            trait_name: trait_name.into(),
            path_from_trait: path_from_trait.iter().collect::<Result<_, _>>().ok()?,
        };
        let full = full.to_ww_bytes_owned().ok()?;
        let compact = (compact_id, gid.major.0, gid.minor.0);
        if self.full_only.contains(&compact) {
            *bytes = full;
            None
        } else {
            Some(Box::new(FullRetry {
                compact: Some(compact),
                bytes: full,
            }))
        }
    }

    /// This connection's link setup token.
    #[cfg(test)]
    pub(crate) fn token(&self) -> u64 {
        self.token
    }

    fn on_transport_up(&mut self, now: Instant) -> Result<(), Error> {
        if self.phase != Phase::Connecting {
            warn!("unexpected TransportUp in {:?}", self.phase);
            return Ok(());
        }
        debug!("transport up");
        if let Some(a) = self.adopt.take() {
            self.adopted(now, *a);
            return Ok(());
        }
        self.phase = Phase::Hello;
        self.link.start(now, self.token, self.link_setup_timeout);
        self.send_link_messages()
    }

    /// The medium of an adopted link is up: so is the link, as the other program left it.
    fn adopted(&mut self, now: Instant, a: Adopted) {
        info!("adopted a live link (token {:#x})", a.token);
        self.token = a.token;
        self.device_info =
            wire_weaver::shrink_wrap::SerializeShrinkWrapOwned::to_ww_bytes_owned(&a.device_info)
                .unwrap_or_default();
        self.link.restore(
            now,
            a.token,
            Micros::new(a.device_info.packet_accumulation_time_us),
            a.ping_in,
        );
        self.device_max_message_len = a.device_info.dev_max_message_len as usize;
        self.request_context = a.device_info.request_context;
        self.window.set_room(a.device_info.rx_frames);
        self.next_seq = a.next_seq.clamp(1, self.max_seq.max(1));
        self.in_flight = a.in_flight.into_iter().collect();
        self.window.clear();
        self.full_only = a.full_only.into_iter().collect();
        self.phase = Phase::Up;
        self.events.link_ready(&self.device_info);
        self.output.push_back(TxOutput::ToRx(ToRx::Adopted {
            device_info: Box::new(a.device_info),
            last_rx_ago: a.last_rx_ago,
            forwards: a.forwards,
            forward_timeout: a.forward_timeout,
        }));
        self.release_held(now);
    }

    fn on_from_rx(&mut self, now: Instant, msg: ToTx) -> anyhow::Result<Flow> {
        match msg {
            ToTx::DeviceInfo(info) => {
                let accumulation = Micros::new(info.packet_accumulation_time_us);
                if !self.link.device_info(accumulation) {
                    warn!("unexpected DeviceInfo in {:?}, ignoring", self.phase);
                    return Ok(Flow::Continue);
                }
                self.device_info =
                    wire_weaver::shrink_wrap::SerializeShrinkWrapOwned::to_ww_bytes_owned(&*info)
                        .unwrap_or_default();
                self.device_max_message_len = info.dev_max_message_len as usize;
                self.request_context = info.request_context;
                self.window.set_room(info.rx_frames);
                self.phase = Phase::LinkSetup;
                // until its facts are published, requests were built for another API
                let hash = &info.hash.no_docs;
                let gate = self.global_paths.as_ref().map(|paths| paths.gate());
                self.new_api = gate.and_then(|gate| {
                    let before = gate.before(hash)?;
                    let hash = hash.clone();
                    Some(NewApi { hash, before })
                });
                self.client_version = self.client_version.take().map(|c| {
                    // a host speaking several lines sends the version of the device's line (EVO-28): RX has refused a
                    // device on none of them before this
                    c.for_device(&info.user_api_version.crate_id, info.user_api_wire)
                        .unwrap_or(c)
                });
                self.send_link_messages()?;
            }
            ToTx::GreetAgain => {
                if !self.link.greet_again(now) {
                    debug!(
                        "the device restarted the session in {:?}, ignoring",
                        self.phase
                    );
                    return Ok(Flow::Continue);
                }
                info!(
                    "{}: an older hello restarted the device's session, greeting it again",
                    self.device
                );
                self.phase = Phase::Hello;
                self.send_link_messages()?;
            }
            ToTx::LinkReady => {
                if !self.link.link_ready(now) {
                    warn!("unexpected LinkReady in {:?}, ignoring", self.phase);
                    return Ok(Flow::Continue);
                }
                info!("link setup complete");
                self.phase = Phase::Up;
                self.events.link_ready(&self.device_info);
                self.release_held(now);
            }
            ToTx::Send(bytes) => {
                if self.phase == Phase::Up {
                    self.on_send_message(now, bytes, Waiter::NoReply, None);
                }
            }
            ToTx::StreamAnswer(bytes) => {
                self.output
                    .push_back(TxOutput::ToRx(ToRx::StreamAnswerTaken));
                if self.phase == Phase::Up {
                    self.on_send_message(now, bytes, Waiter::NoReply, None);
                }
            }
            ToTx::Loopback { seq, len, intact } => {
                if let Some(test) = self.loopback.as_mut() {
                    test.on_echo(now, seq, len, intact);
                    self.drive_loopback_test(now, Status::Running)?;
                } else {
                    debug!("loopback message while no test runs, ignoring");
                }
            }
            ToTx::RetryFull {
                retry,
                done_tx,
                timeout,
                hook,
            } => {
                self.full_only.extend(retry.compact);
                self.on_send_message(
                    now,
                    retry.bytes,
                    Waiter::Response(done_tx, timeout, None),
                    hook,
                );
            }
            ToTx::ResolveAbsolute(retry) => match &self.global_paths {
                Some(paths) => self
                    .output
                    .push_back(TxOutput::ResolveAbsolute(paths.clone(), retry)),
                None => _ = retry.done_tx.send(Err(Error::RemoteError(retry.error))),
            },
            // a tunnel's seq freed before rx moved to the device's: the device's are in flight as the hub left them
            ToTx::Freed(_) | ToTx::Received(_) if self.rekeying => {}
            ToTx::Freed(seq) => {
                self.in_flight.remove(&seq);
                self.window.received(seq);
                self.forget_answered_detached();
                self.send_waiting(now);
            }
            ToTx::Received(seq) => {
                self.window.received(seq);
                self.send_waiting(now);
            }
            ToTx::Rekeyed => {
                self.rekeying = false;
                self.send_waiting(now);
            }
            ToTx::PeerGone(result) => {
                debug!("rx side is gone, exiting");
                // rx already knows, don't send anything, don't tell rx to stop
                self.exit(result, false);
            }
        }
        Ok(Flow::Continue)
    }

    fn on_timer(&mut self, now: Instant) -> anyhow::Result<Flow> {
        match self.phase {
            Phase::Hello | Phase::LinkSetup => self.drive_link(now)?,
            Phase::Up => {
                if let Some(test) = self.loopback.as_mut()
                    && is_due(Some(test.poll_timeout()), now)
                {
                    let status = test.on_timer(now);
                    self.drive_loopback_test(now, status)?;
                }
                if is_due(self.held_for_api_due(), now) {
                    self.drop_held_for_api(now);
                }
                if is_due(self.waiting_due(), now) {
                    self.send_waiting(now);
                }
                self.drive_link(now)?;
            }
            Phase::Idle | Phase::Exited | Phase::Connecting | Phase::Paused => {}
        }
        Ok(Flow::Continue)
    }

    // Helpers

    /// Number of requests waiting for an answer (seq numbers not yet freed by rx).
    #[cfg(test)]
    pub fn in_flight(&self) -> usize {
        self.in_flight.len()
    }

    /// Seq numbers cycle through 1 to 127, which are serialized into 1 byte, larger ones up to `max_seq`
    /// are only used while all of these are in flight. Rx keeps the seq of a timed out request in flight for a while,
    /// see [LATE_REPLY_WINDOW](crate::event_loop::rx_dispatcher::LATE_REPLY_WINDOW).
    fn next_seq(&mut self) -> Option<SeqTy> {
        let mut numbers = SeqNumbers::starting_at(self.next_seq);
        let seq = numbers.take(self.max_seq, |seq| self.in_flight.contains(&seq))?;
        self.next_seq = numbers.next(self.max_seq);
        self.in_flight.insert(seq);
        Some(seq)
    }

    fn start_loopback_test(
        &mut self,
        now: Instant,
        duration: Duration,
        packet_size: Option<usize>,
        params: LoopbackParams,
        progress_tx: tokio::sync::mpsc::UnboundedSender<TestProgress>,
    ) {
        if matches!(
            self.phase,
            Phase::Connecting | Phase::Hello | Phase::LinkSetup | Phase::Paused
        ) && self.loopback_held.is_none()
        {
            trace!("holding the loopback test until the link is up");
            self.loopback_held = Some(HeldLoopback {
                duration,
                packet_size,
                params,
                progress_tx,
            });
            return;
        }
        if self.phase != Phase::Up {
            _ = progress_tx.send(TestProgress::FatalError("not connected".into()));
            return;
        }
        if self.loopback.is_some() {
            _ = progress_tx.send(TestProgress::FatalError(
                "a loopback test is already running".into(),
            ));
            return;
        }
        // the device echoes messages back as they are, so both sides must accept them
        let max = self.message_limit().agreed();
        let message_len = packet_size.unwrap_or(max).clamp(LOOPBACK_HEADER_LEN, max);
        info!("starting loopback test: {duration:?} per stage, {message_len} bytes per message");
        // what was written so far goes out before the test
        self.flush(now);
        let test = LoopbackTest::new(now, duration, message_len, params, progress_tx);
        self.output
            .push_back(TxOutput::ToRx(ToRx::LoopbackTest(Some(test.window()))));
        self.loopback = Some(test);
        _ = self.drive_loopback_test(now, Status::Running);
    }

    /// Send what the loopback test wants, and end it when it is finished.
    fn drive_loopback_test(&mut self, now: Instant, status: Status) -> Result<(), Error> {
        let Some(test) = self.loopback.as_mut() else {
            return Ok(());
        };
        let mut outs = vec![];
        while let Some(o) = test.poll_output() {
            outs.push(o);
        }
        for o in outs {
            match o {
                TestOut::Send { repeat, seq, data } => {
                    if repeat > 0 {
                        self.output
                            .push_back(TxOutput::ToRx(ToRx::LoopbackAsked(repeat)));
                    }
                    self.send(&Message::Loopback {
                        repeat,
                        seq,
                        data: &data,
                    })?;
                    self.written(now);
                }
                TestOut::Flush => self.flush(now),
            }
        }
        if status == Status::Finished {
            info!("loopback test finished");
            // drops progress_tx, which tells the user it is over
            self.loopback = None;
            self.output
                .push_back(TxOutput::ToRx(ToRx::LoopbackTest(None)));
            self.send_held(now);
        }
        Ok(())
    }

    /// Encode a link message and queue it for the wrapper's framer.
    /// [Command::Connect::client_meta] as far as the device can receive it: whole, shortened, or not at all.
    fn meta_to_send(
        &mut self,
        client_version: &crate::ClientApi,
    ) -> Option<ww_link::ClientMetaOwned> {
        let full = self.client_meta.as_deref()?;
        let max = self.device_max_message_len;
        for meta in [full.clone(), crate::client_meta::shortened(full)] {
            let msg = link_setup(
                client_version,
                self.host_max_message_len,
                self.token,
                Some(&meta),
            );
            if encoded(&mut self.scratch, &msg).is_ok_and(|p| p.len() <= max) {
                return Some(meta);
            }
        }
        debug!("device can't receive client meta, leaving it out");
        None
    }

    fn send(&mut self, msg: &Message<'_>) -> Result<(), Error> {
        trace!("tx: {msg:?}");
        let message =
            encoded(&mut self.scratch, msg).map_err(|e| Error::Transport(format!("{e:?}")))?;
        // loopback is test traffic, batched as data is
        let priority = match msg {
            Message::Loopback { .. } => Priority::NORMAL,
            _ => ww_link::CONTROL_PRIORITY,
        };
        self.output.push_back(TxOutput::Send {
            kind: msg.kind() as u8,
            priority,
            message,
        });
        Ok(())
    }

    /// What the link does by itself at `now`: another hello, a flush, a ping.
    fn drive_link(&mut self, now: Instant) -> Result<(), Error> {
        let timeout = self.link_setup_timeout;
        match self.link.handle_timeout(now) {
            Ok(Timed::Nothing) => {}
            Ok(Timed::HelloAgain { late: Some(late) }) => warn!(
                "{}: no answer to the hello after {late:?}, trying until {timeout:?}",
                self.device
            ),
            Ok(Timed::HelloAgain { late: None }) => {
                debug!("resending the hello after no answer received from device")
            }
            Ok(Timed::Flushed) => trace!("flushing accumulated messages"),
            Ok(Timed::Ping) => trace!("sending ping"),
            Err(SetupTimeout) => {
                error!(
                    "{}: exiting, because link setup wasn't done within {timeout:?}",
                    self.device
                );
                return Err(Error::LinkSetupTimeout);
            }
        }
        self.send_link_messages()
    }

    /// Queues what the link wants to send. Call it after everything that touches [Self::link].
    fn send_link_messages(&mut self) -> Result<(), Error> {
        while let Some(transmit) = self.link.poll_transmit() {
            let message = match transmit {
                Transmit::Flush => {
                    self.output.push_back(TxOutput::Flush);
                    continue;
                }
                Transmit::LinkSetup { token } => {
                    self.send_link_setup(token)?;
                    continue;
                }
                Transmit::Nop => Message::Nop,
                Transmit::Hello(hello) => Message::Hello(hello),
                Transmit::Ping => Message::Ping,
                Transmit::Disconnect(reason) => Message::Disconnect {
                    from: Role::Host,
                    reason,
                },
            };
            self.send(&message)?;
        }
        Ok(())
    }

    /// As [Self::send_link_messages], where the connection doesn't end because of a message that can't be encoded.
    fn try_send_link_messages(&mut self) {
        if let Err(e) = self.send_link_messages() {
            warn!("the link's message is not sent: {e}");
        }
    }

    fn send_link_setup(&mut self, token: u64) -> Result<(), Error> {
        let client = self
            .client_version
            .clone()
            .unwrap_or_else(crate::ClientApi::dynamic);
        // the meta is for people to read: it never takes the link down because a device can't receive it
        let meta = self.meta_to_send(&client);
        self.send(&link_setup(
            &client,
            self.host_max_message_len,
            token,
            meta.as_ref(),
        ))
    }

    /// A message was written into the frame: it waits for more, or goes out if the window is over.
    fn written(&mut self, now: Instant) {
        self.link.written(now);
        self.try_send_link_messages();
    }

    /// Ask the wrapper to send the current frame; also restarts the ping timer.
    fn flush(&mut self, now: Instant) {
        self.link.flush(now);
        self.try_send_link_messages();
    }

    /// Best effort, errors are ignored as we are going down anyway.
    /// Ends the link with `reason`, keeping counted and reliable streams for the next one.
    fn exit_keeping_streams(&mut self, reason: DisconnectReason, why: &str) -> Flow {
        // before rx learns that the link is down
        self.output.push_back(TxOutput::ToRx(ToRx::KeepStreams));
        self.events.disconnected(why, true);
        self.send_disconnect(reason);
        Flow::Exit(EventLoopExitReason::DisconnectKeepStreamsCommand)
    }

    fn send_disconnect(&mut self, reason: DisconnectReason) {
        // first: the other side may close the medium as soon as it reads the Disconnect, before rx hears Stop
        self.output.push_back(TxOutput::ToRx(ToRx::Disconnecting));
        self.link.disconnect(reason);
        self.try_send_link_messages();
    }

    fn exit(&mut self, result: anyhow::Result<EventLoopExitReason>, notify_rx: bool) {
        match &result {
            Ok(r) => debug!("tx exiting with: {r:?}"),
            Err(e) => error!("tx exiting with: {e:?}"),
        }
        self.phase = Phase::Exited;
        if let Some(test) = self.loopback.take() {
            test.abort("link is down");
        }
        if let Some(t) = self.loopback_held.take() {
            _ = t
                .progress_tx
                .send(TestProgress::FatalError("link setup failed".into()));
        }
        self.link.stop();
        self.in_flight.clear();
        self.window.clear();
        let waiting = std::iter::from_fn(|| self.waiting.pop()).map(|request| request.message);
        let held = std::iter::from_fn(|| self.held_until_up.pop());
        let for_api = std::iter::from_fn(|| self.held_for_api.pop()).map(|held| held.message);
        for (_, done_tx, _) in held.chain(for_api).chain(waiting) {
            done_tx.fail(Error::Disconnected, &mut self.output);
        }
        if notify_rx {
            let err = result.as_ref().err().map(|e| format!("{e}"));
            self.output.push_back(TxOutput::ToRx(ToRx::Stop(err)));
        }
        self.output.push_back(TxOutput::Exit(result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The only room is taken while all small seqs are in flight: the seq tried above them is no start for the
    /// next cycle.
    #[test]
    fn no_room_with_all_small_seqs_in_flight_keeps_the_cycle() {
        let now = Instant::now();
        let mut tx = TxCore::new(Duration::from_secs(1));
        tx.phase = Phase::Up;
        tx.window.set_frames_of(Some(|_| 1));
        tx.window.set_room(1);
        tx.in_flight = (1..=SEQ_CYCLE_MAX).collect();
        tx.window.sent(1, &[0]);
        let (done_tx, _done_rx) = tokio::sync::oneshot::channel();
        let mut bytes = vec![0; wire_weaver::shrink_wrap::UVlq32Backfill::LEN];
        bytes.push(1);
        let waiter = Waiter::Response(done_tx.into(), Duration::from_secs(1), None);
        tx.on_send_message(now, bytes, waiter, None);
        assert_eq!(tx.waiting.len(), 1);
        tx.on_from_rx(now, ToTx::Freed(1)).unwrap();
        assert!(tx.waiting.is_empty());
        assert_eq!(tx.next_seq, 2, "seq 1 went out");
        assert!(tx.in_flight.contains(&1));
    }

    #[test]
    fn default_max_seq_is_3_bytes() {
        use wire_weaver::shrink_wrap::UVlq32;
        assert_eq!(UVlq32(crate::DEFAULT_MAX_SEQ).len_bytes(), 3);
        assert_eq!(UVlq32(crate::DEFAULT_MAX_SEQ + 1).len_bytes(), 4);
    }
}
