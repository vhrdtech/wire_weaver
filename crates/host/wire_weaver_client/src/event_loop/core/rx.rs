//! Rx half: link messages in, dispatcher and [ToTx] events out. Owns decoding, the version check,
//! the dispatcher (responses, streams, request timeouts) and the peer timeout.
//!
//! Ordering: a wrapper must drain [RxInput::FromTx] messages before feeding each received frame's
//! messages, so that [ToRx::Expect] is registered before the corresponding answer is decoded.
//! Since tx emits `Expect` before the request bytes and channels are FIFO, this is sufficient.

use crate::rt::StdInstant as Instant;
use std::collections::VecDeque;
use std::time::Duration;

use anyhow::anyhow;
use tokio::sync::oneshot;
use tracing::{Span, debug, debug_span, error, info, trace, warn};
use ww_client_core::{Dropped, LinkRx, Received, Refused};
use ww_link::DisconnectReason;

use super::{GENERATIONS, ToRx, ToTx, compact_to_full};
use crate::SeqTy;
use crate::client::hold::state::HoldRegistry;
use crate::client::prepared_connection::spans;
use crate::device_info::{ConnectionInfo, DeviceApiInfo};
use crate::event_loop::command::EventLoopExitReason;
use crate::event_loop::rx_dispatcher::{DispatcherCommand, DispatcherMessage, RxDispatcher};
use crate::tap::LinkEvents;
use crate::{Error, Overrun};

/// The answers a loopback test asked the device for (CLT-126).
#[derive(Default)]
struct LoopbackAnswers {
    /// A test runs: answers it has on the way at most
    window: Option<u32>,
    /// Asked for over the link's life and not received: lost ones, and ones that come after their test, stay in it
    asked: u64,
    /// Received while the test runs without being asked for
    unasked: u32,
}

impl LoopbackAnswers {
    fn on_test(&mut self, window: Option<u32>) {
        self.window = window;
        self.unasked = 0;
    }

    /// Whether the test is told of an answer that came. One it didn't ask for is ignored, up to a window of them: a
    /// device may still answer an earlier program's test. Past that the device makes them up.
    fn on_answer(&mut self) -> Result<bool, Overrun> {
        let is_asked = self.asked > 0;
        self.asked = self.asked.saturating_sub(1);
        let Some(window) = self.window else {
            return Ok(false);
        };
        if !is_asked {
            self.unasked += 1;
            if self.unasked > window {
                return Err(Overrun::Loopback { limit: window });
            }
        }
        Ok(is_asked)
    }
}

/// A device sending Data1 in a loop warns once per this many messages.
const OTHER_CHANNEL_WARN_EVERY: u32 = 256;
pub(crate) enum RxInput<'i> {
    /// One de-framed link message: framer `user_kind` and payload.
    Message {
        kind: u8,
        message: &'i [u8],
    },
    /// Read failed.
    TransportError(String),
    FromTx(ToRx),
    /// In response to [RxCore::poll_timeout] deadline.
    Timer,
}

pub(crate) enum RxOutput {
    ToTx(ToTx),
    /// Stop reading. Dispatcher has been notified already.
    Exit,
}

pub(crate) struct RxCore {
    /// Which messages count, the version checks and the peer timeout
    link: LinkRx<Instant>,
    dispatcher: RxDispatcher,
    output: VecDeque<RxOutput>,
    /// Link events into the link's tap
    events: LinkEvents,

    connected_tx: Option<oneshot::Sender<ConnectionInfo>>,
    /// Open from the medium coming up until the connect is answered ([spans::HANDSHAKE])
    handshake: Span,
    client_version: Option<crate::ClientApi>,
    /// [ToRx::TransportUp]`::host_max_message_len`
    host_max_message_len: usize,
    device_api_info: Option<DeviceApiInfo>,
    /// Data1 messages dropped, the warning is printed for the first and every `OTHER_CHANNEL_WARN_EVERY`th
    other_channel_drops: u32,
    loopback: LoopbackAnswers,
    /// [ToTx::StreamAnswer]s that tx has yet to take
    stream_answers: usize,
    /// See [Command::Connect](crate::event_loop::command::Command::Connect)`::keep_streams_on_loss`
    keep_streams_on_loss: bool,
    /// [ToRx::Disconnecting]: tx sent `Disconnect`
    disconnecting: bool,
    /// [ToRx::Relink]: link setup with the hub that adopted the device, the dispatcher is connected already
    relinking: bool,
    /// [ToRx::TransportUp]`::holds`
    holds: HoldRegistry,
    /// Why this rx exited: a [ToRx::TransportUp] queued before tx learned of it gets this answer
    exited: Option<Ended>,
}

/// [ToRx::TakenBack]: the ww hub's link to the device goes on here (CLT-98).
#[derive(Debug)]
pub(crate) struct TakenBack {
    pub token: u64,
    pub device_info: ww_link::DeviceInfoOwned,
    pub last_rx_ago: Duration,
    /// Tunnel seq to device seq, of the requests the device has yet to answer
    pub map: std::collections::HashMap<SeqTy, SeqTy>,
    /// Device seqs in flight for nobody here
    pub late: Vec<SeqTy>,
}

/// What [RxCore::link_part] gives for the link residual (CLT-44).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RxPart {
    pub last_rx_ago: Duration,
    /// Streams open on the device: path, and the tags of its mount slots, see [RxDispatcher::open_streams]
    pub streams: Vec<(Vec<u32>, Vec<ww_client_server::mount::ApiTag>)>,
    /// The `Observe` request of each observed level, as last sent
    pub observed: Vec<Vec<u8>>,
    /// Forwarded requests waiting for their answer: seq and tag (CLT-98)
    pub forwards: Vec<(SeqTy, u64)>,
}

impl Default for RxCore {
    fn default() -> Self {
        Self::new()
    }
}

impl RxCore {
    pub fn new() -> Self {
        RxCore {
            link: LinkRx::new(),
            dispatcher: RxDispatcher::default(),
            output: VecDeque::new(),
            events: LinkEvents::default(),
            connected_tx: None,
            handshake: Span::none(),
            client_version: None,
            host_max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN,
            device_api_info: None,
            other_channel_drops: 0,
            loopback: LoopbackAnswers::default(),
            stream_answers: 0,
            keep_streams_on_loss: false,
            disconnecting: false,
            relinking: false,
            holds: HoldRegistry::default(),
            exited: None,
        }
    }

    /// The link's state, for the link residual (CLT-44).
    pub fn link_part(&self, now: Instant) -> RxPart {
        RxPart {
            last_rx_ago: self.link.last_rx_ago(now),
            streams: self.dispatcher.open_streams(),
            observed: self.dispatcher.observe_requests(),
            forwards: self.dispatcher.forward_tags(),
        }
    }

    pub fn handle(&mut self, now: Instant, input: RxInput<'_>) {
        let r = match input {
            RxInput::Message {
                kind,
                message: payload,
            } => self.on_message(now, kind, payload),
            RxInput::TransportError(e) if self.disconnecting => {
                // the other side closed in answer to our Disconnect
                debug!("medium closed after Disconnect: {e}");
                Ok(Some(EventLoopExitReason::DisconnectCommand))
            }
            RxInput::TransportError(e) => {
                self.events.error(&e);
                Err(anyhow!(Error::Transport(e)))
            }
            RxInput::FromTx(msg) => {
                self.on_from_tx(now, msg);
                Ok(None)
            }
            RxInput::Timer => self.on_timer(now),
        };
        match r {
            Ok(None) => {}
            Ok(Some(reason)) => self.exit(Ok(reason), true),
            Err(e) => self.exit(Err(e), true),
        }
    }

    /// Bytes came in at `at`, of a message that may not be complete yet: a sign of life as a message is one, so that a
    /// long answer on a slow link does not look like silence (SRV-120).
    pub fn on_bytes(&mut self, at: Instant) {
        self.link.on_bytes(at);
    }

    pub fn poll_output(&mut self) -> Option<RxOutput> {
        self.output.pop_front()
    }

    /// Earliest instant at which [RxInput::Timer] should be fed, None if nothing is scheduled.
    pub fn poll_timeout(&self) -> Option<Instant> {
        // while tx has yet to take the streams' last answers, it wakes rx by taking them
        let streams = match self.link.is_up() && self.stream_answers == 0 {
            true => self.dispatcher.next_stream_poll_at(),
            false => None,
        };
        [
            self.dispatcher.next_prune_at(),
            self.link.poll_timeout(),
            streams,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Pending connection reporter, if the connection was never established. For [super::TxCore::into_residual].
    pub fn into_connected_tx(self) -> Option<oneshot::Sender<ConnectionInfo>> {
        self.connected_tx
    }

    /// The device's API as an adopted link's `DeviceInfo` says, applied to the dispatcher (CLT-44, CLT-98).
    fn adopt_info(&mut self, device_info: &ww_link::DeviceInfoOwned) -> DeviceApiInfo {
        let info = DeviceApiInfo {
            link_version: compact_to_full(&device_info.dev_link_version),
            max_message_size: device_info.dev_max_message_len as usize,
            host_max_message_size: self.host_max_message_len,
            api_model_version: compact_to_full(&device_info.api_model_version),
            user_api_version: device_info.user_api_version.clone(),
            user_api_hash: device_info.hash.clone(),
            user_api_wire: device_info.user_api_wire,
            generations: GENERATIONS,
            accumulation_time: Duration::from_micros(
                device_info.packet_accumulation_time_us.into(),
            ),
            image_facts: device_info.image_facts,
            request_context: device_info.request_context,
        };
        self.dispatcher.request_context = info.request_context;
        self.dispatcher.message_limit = Some(info.message_limit());
        self.device_api_info = Some(info.clone());
        info
    }

    // Inputs

    fn on_from_tx(&mut self, now: Instant, msg: ToRx) {
        match msg {
            ToRx::Expect {
                seq,
                done_tx,
                timeout,
                priority,
                hook,
                retry,
                detail,
            } => {
                self.dispatcher.handle_cmd(
                    now,
                    DispatcherCommand::OnReturn {
                        seq,
                        done_tx,
                        timeout,
                        priority,
                        hook,
                        retry,
                        detail,
                    },
                );
            }
            ToRx::OnStreamEvent {
                path_kind,
                stream_event_tx,
                registered_tx,
                sink,
                mount,
            } => {
                self.dispatcher.handle_cmd(
                    now,
                    DispatcherCommand::OnStreamEvent {
                        path_kind: *path_kind,
                        stream_event_tx,
                        registered_tx,
                        sink,
                        mount,
                    },
                );
            }
            ToRx::ExpectForward { seq, tag, timeout } => {
                self.dispatcher.expect_forward(now, seq, tag, timeout)
            }
            ToRx::ForwardSink(tx) => self.dispatcher.forward_sink = Some(tx),
            // new ones are made with the rest of what follows every input
            ToRx::StreamAnswerTaken => self.stream_answers = self.stream_answers.saturating_sub(1),
            ToRx::LoopbackTest(window) => self.loopback.on_test(window),
            ToRx::LoopbackAsked(count) => self.loopback.asked += u64::from(count),
            // reaped with the rest of what follows every input
            ToRx::CallerGone => {}
            ToRx::ForwardFailed { tag, error } => self.dispatcher.forward_failed(tag, error),
            ToRx::ObserveRoute { hook } => self
                .dispatcher
                .handle_cmd(now, DispatcherCommand::ObserveRoute { hook }),
            ToRx::KeepStreams => self.dispatcher.keep_streams = true,
            ToRx::Disconnecting => self.disconnecting = true,
            ToRx::TransportUp {
                client_version,
                host_max_message_len,
                token,
                connected_tx,
                link,
                keep_streams_on_loss,
                peer_timeout,
                holds,
            } => {
                self.holds = holds;
                self.connected_tx = connected_tx;
                if let Some(ended) = &self.exited {
                    // the medium ended before tx said it was up: rx exited, nobody else answers this connect
                    let e = ended.error();
                    self.answer_connect(Err(e));
                    return;
                }
                self.events.set(link);
                self.keep_streams_on_loss = keep_streams_on_loss;
                self.link.set_peer_timeout(peer_timeout);
                self.link.start(now, token);
                self.client_version = Some(*client_version);
                self.host_max_message_len = host_max_message_len;
                self.handshake = debug_span!(spans::HANDSHAKE);
            }
            ToRx::Relink { token } => {
                self.link.start(now, token);
                self.relinking = true;
                // through the hub now: a loss is reconnected through it, streams resumed (CLT-40)
                self.keep_streams_on_loss = true;
            }
            ToRx::Adopted {
                device_info,
                last_rx_ago,
                forwards,
                forward_timeout,
            } => {
                let info = self.adopt_info(&device_info);
                info!("adopted a live link to {:?}", info.user_api_version);
                self.link.restore(now, device_info.token, last_rx_ago);
                self.dispatcher.handle_msg(DispatcherMessage::Connected);
                for (seq, tag) in forwards {
                    self.dispatcher
                        .expect_forward(now, seq, tag, forward_timeout);
                }
                self.answer_connect(Ok(info));
            }
            ToRx::TakenBack(back) => {
                let info = self.adopt_info(&back.device_info);
                info!(
                    "took the live link to {:?} back from the ww hub",
                    info.user_api_version
                );
                self.link.restore(now, back.token, back.last_rx_ago);
                self.relinking = false;
                self.dispatcher.rekey(now, &back.map, &back.late);
                self.output.push_back(RxOutput::ToTx(ToTx::Rekeyed));
                // the device has the hub's observe settings: this program's go again
                for request in self.dispatcher.observe_requests() {
                    self.output.push_back(RxOutput::ToTx(ToTx::Send(request)));
                }
            }
            ToRx::Stop(err) => {
                debug!("tx side is gone, exiting");
                // tx decided and reports the result to the client, nothing to send back;
                // only a pending connected_tx (if any) is answered here
                let result = match err {
                    Some(e) => Err(anyhow!(e)),
                    None => Ok(EventLoopExitReason::DisconnectCommand),
                };
                self.exit(result, false);
            }
        }
        self.forward_freed(now);
    }

    /// Ends the handshake and tells the connect waiting for it, if one does.
    fn answer_connect(&mut self, result: anyhow::Result<DeviceApiInfo>) {
        self.handshake = Span::none();
        if let Some(tx) = self.connected_tx.take() {
            _ = tx.send(ConnectionInfo { result });
        }
    }

    fn on_timer(&mut self, now: Instant) -> anyhow::Result<Option<EventLoopExitReason>> {
        self.dispatcher.prune(now);
        self.forward_freed(now);
        if self.link.is_peer_lost(now) {
            let silent = self.link.last_rx_ago(now);
            warn!("nothing received from device for {silent:?}, exiting");
            return Err(anyhow!(Error::NoPingFromDevice));
        }
        Ok(None)
    }

    fn on_message(
        &mut self,
        now: Instant,
        kind: u8,
        payload: &[u8],
    ) -> anyhow::Result<Option<EventLoopExitReason>> {
        let client = self.client_version.as_ref();
        let received = self
            .link
            .handle(now, kind, payload, |info| accept(client, info));
        let r = match received {
            Ok(received) => self.on_received(received),
            Err(refused) => Err(self.refused(refused, payload)),
        };
        self.forward_freed(now);
        r
    }

    fn on_received(
        &mut self,
        received: Received<'_, Box<ww_link::DeviceInfo<'_>>>,
    ) -> anyhow::Result<Option<EventLoopExitReason>> {
        trace!("rx: {received:?}");
        match received {
            Received::Alive => {}
            Received::Data(bytes) => {
                self.dispatcher
                    .handle_msg(DispatcherMessage::MessageBytes(bytes));
                if let Some(overrun) = self.dispatcher.overrun.take() {
                    return Err(self.overrun(overrun));
                }
            }
            Received::Disconnected(reason) => {
                self.events
                    .disconnected(&format!("remote: {reason:?}"), false);
                if reason == DisconnectReason::IncompatibleVersion
                    || reason == DisconnectReason::CommanderDropped
                {
                    error!("received Disconnect({reason:?}), exiting");
                } else {
                    info!("received Disconnect({reason:?}) from remote device, exiting");
                }
                return Ok(Some(EventLoopExitReason::DisconnectFromDevice(reason)));
            }
            Received::DeviceInfo(info) => {
                let device_api_info = device_api_info(&info, self.host_max_message_len);
                info!(
                    "connected device: {device_api_info:?}, acc_window = {}us",
                    info.packet_accumulation_time_us
                );
                self.dispatcher.message_limit = Some(device_api_info.message_limit());
                self.dispatcher.request_context = device_api_info.request_context;
                self.device_api_info = Some(device_api_info);
                self.output
                    .push_back(RxOutput::ToTx(ToTx::DeviceInfo(Box::new(
                        info.make_owned(),
                    ))));
            }
            Received::SessionRestarted => {
                self.output.push_back(RxOutput::ToTx(ToTx::GreetAgain));
            }
            Received::LinkReady => {
                if std::mem::take(&mut self.relinking) {
                    info!("link goes on through the ww hub");
                } else {
                    self.dispatcher.handle_msg(DispatcherMessage::Connected);
                }
                self.answer_connect(Ok(self
                    .device_api_info
                    .clone()
                    .unwrap_or(DeviceApiInfo::empty())));
                self.output.push_back(RxOutput::ToTx(ToTx::LinkReady));
            }
            Received::Loopback { repeat, seq, data } => {
                if let Some(sink) = &mut self.dispatcher.forward_sink {
                    // an echo for a client of the hub, its own layout: | repeat: u32 LE | seq: u32 LE | data |
                    let mut payload = Vec::with_capacity(8 + data.len());
                    payload.extend_from_slice(&repeat.to_le_bytes());
                    payload.extend_from_slice(&seq.to_le_bytes());
                    payload.extend_from_slice(data);
                    let echo = crate::event_loop::command::Forwarded::Loopback(payload);
                    sink.forward(echo).map_err(|o| self.overrun(o))?;
                } else if self.loopback.on_answer().map_err(|o| self.overrun(o))? {
                    self.output.push_back(RxOutput::ToTx(ToTx::Loopback {
                        seq,
                        len: data.len(),
                        intact: super::loopback::is_intact(data),
                    }));
                }
            }
            Received::Dropped(dropped) => self.on_dropped(dropped),
        }
        Ok(None)
    }

    /// The device went past a bound: its link ends with this error.
    fn overrun(&mut self, overrun: Overrun) -> anyhow::Error {
        if let Some(sink) = &mut self.dispatcher.forward_sink {
            sink.overrun(&overrun);
        }
        let error = Error::DeviceOverrun(overrun);
        self.events.error(&error.to_string());
        anyhow!(error)
    }

    fn on_dropped(&mut self, dropped: Dropped) {
        match dropped {
            Dropped::OtherChannel(_) => {
                // a device sends ww_client_server on Data2, Data1 is Chorus
                if self
                    .other_channel_drops
                    .is_multiple_of(OTHER_CHANNEL_WARN_EVERY)
                {
                    warn!(
                        "dropping {dropped} ({} dropped so far)",
                        self.other_channel_drops
                    );
                }
                self.other_channel_drops = self.other_channel_drops.wrapping_add(1);
                return;
            }
            Dropped::Malformed(e) => self.events.error(&format!("{e:?}")),
            Dropped::EarlyDisconnect(reason) => self
                .events
                .disconnected(&format!("remote: {reason:?}"), false),
            Dropped::Unexpected(_) => return warn!("{dropped}, ignoring"),
            _ => {}
        }
        if dropped.is_routine() {
            debug!("dropping {dropped}");
        } else {
            warn!("dropping {dropped}");
        }
    }

    /// The error a client gets for a device it can't talk to. `payload` is the message that told.
    fn refused(
        &mut self,
        refused: Refused<Box<ww_link::DeviceInfo<'_>>>,
        payload: &[u8],
    ) -> anyhow::Error {
        anyhow!(match refused {
            Refused::BeforeHello(version) => Error::IncompatibleLinkVersion {
                device: format!("{} (before the hello)", numbers(&version)),
                host: numbers(&ww_link::LINK_VERSION),
            },
            Refused::Generation(m) => Error::IncompatibleGeneration {
                layer: m.layer.name(),
                device: m.theirs,
                host: m.ours,
            },
            Refused::Incompatible(info) => {
                let client = self
                    .client_version
                    .clone()
                    .expect("only a client with an API refuses a device");
                Error::IncompatibleDeviceProtocol {
                    device: Box::new(info.user_api_version.make_owned()),
                    device_wire: info.user_api_wire,
                    host: Box::new(client.version),
                    host_wire: client
                        .wire
                        .expect("a client without a wire version takes every device"),
                    host_other_wires: client.other_lines.iter().map(|(_, w)| *w).collect(),
                }
            }
            Refused::UnknownFormat(kind) => {
                self.events
                    .error(&format!("unknown peer format: {kind:?} {payload:02x?}"));
                Error::UnknownPeerFormat {
                    kind: kind as u8,
                    bytes: payload.to_vec(),
                }
            }
            Refused::Malformed(e) => {
                self.events.error(&format!("{e:?}"));
                Error::Transport(format!("{e:?}"))
            }
        })
    }

    // Helpers

    /// Freed seq numbers and room at the device, and what streams send (`Ack`, `Resend`), to tx.
    fn forward_freed(&mut self, now: Instant) {
        for seq in self.dispatcher.take_freed() {
            self.output.push_back(RxOutput::ToTx(ToTx::Freed(seq)));
        }
        for seq in self.dispatcher.take_received() {
            self.output.push_back(RxOutput::ToTx(ToTx::Received(seq)));
        }
        for (retry, done_tx, timeout, hook) in self.dispatcher.take_retries() {
            self.output.push_back(RxOutput::ToTx(ToTx::RetryFull {
                retry,
                done_tx,
                timeout,
                hook,
            }));
        }
        for retry in self.dispatcher.take_absolute_retries() {
            self.output
                .push_back(RxOutput::ToTx(ToTx::ResolveAbsolute(Box::new(retry))));
        }
        // a stream opened with a codec this host doesn't know: closed, then opened again with raw (API-55)
        for (close, reopen) in self.dispatcher.take_reopens() {
            self.output.push_back(RxOutput::ToTx(ToTx::Send(close)));
            let (retry, done_tx, timeout, hook) = reopen;
            self.output.push_back(RxOutput::ToTx(ToTx::RetryFull {
                retry,
                done_tx,
                timeout,
                hook,
            }));
        }
        if self.link.is_up() {
            if self.stream_answers == 0 {
                for bytes in self.dispatcher.poll_streams(now) {
                    self.stream_answers += 1;
                    self.output
                        .push_back(RxOutput::ToTx(ToTx::StreamAnswer(bytes)));
                }
            }
            self.dispatcher.reap_dropped(now);
            for bytes in self.dispatcher.take_cancels() {
                self.output.push_back(RxOutput::ToTx(ToTx::Send(bytes)));
            }
        }
    }

    fn exit(&mut self, result: anyhow::Result<EventLoopExitReason>, notify_tx: bool) {
        match &result {
            Ok(r) => debug!("rx exiting with: {r:?}"),
            Err(e) => error!("rx exiting with: {e:?}"),
        }
        // the link went (not a disconnect asked for): the client reconnects by itself and resumes them (CLT-40)
        let lost = matches!(
            result,
            Err(_) | Ok(EventLoopExitReason::DisconnectFromDevice(_))
        );
        if lost && self.keep_streams_on_loss {
            self.dispatcher.keep_streams = true;
        }
        if self.link.is_up() || self.relinking {
            self.holds.link_ended();
        }
        if self.link.is_up() {
            self.dispatcher.handle_msg(DispatcherMessage::Disconnected);
        }
        let ended = Ended::of(&result);
        if result.is_err() {
            self.answer_connect(Err(ended.error()));
        }
        self.exited = Some(ended);
        self.link.stop();
        // freed seqs don't matter anymore, tx clears in-flight on exit
        self.dispatcher.take_freed();
        self.dispatcher.take_received();
        for (_, done_tx, _, _) in self.dispatcher.take_retries() {
            _ = done_tx.send(Err(Error::Disconnected));
        }
        for retry in self.dispatcher.take_absolute_retries() {
            _ = retry.done_tx.send(Err(Error::Disconnected));
        }
        for (_, (_, done_tx, _, _)) in self.dispatcher.take_reopens() {
            _ = done_tx.send(Err(Error::Disconnected));
        }
        if notify_tx {
            self.output
                .push_back(RxOutput::ToTx(ToTx::PeerGone(result)));
        }
        self.output.push_back(RxOutput::Exit);
    }
}

/// How the event loop ended, for a connect that waits: `result` itself goes on to tx.
struct Ended {
    why: String,
    /// The device speaks what this host doesn't: a program tells which side to update (CLT-122).
    refusal: Option<Error>,
}

impl Ended {
    fn of(result: &anyhow::Result<EventLoopExitReason>) -> Self {
        match result {
            Ok(r) => Ended {
                why: format!("the event loop exited: {r:?}"),
                refusal: None,
            },
            Err(e) => Ended {
                why: e.to_string(),
                refusal: e.downcast_ref().and_then(Error::incompatible),
            },
        }
    }

    fn error(&self) -> anyhow::Error {
        match self.refusal.as_ref().and_then(Error::incompatible) {
            Some(refusal) => anyhow!(refusal),
            None => anyhow!("{}", self.why),
        }
    }
}

/// Whether this client talks to the device. A dynamic client (no generated code) works with any API through the
/// device's introspection data; a generated one needs the same API on the same wire line (EVO-25), whatever the crate
/// versions; a host with clients of several lines takes a device on any of them (EVO-28).
fn accept<'i>(
    client: Option<&crate::ClientApi>,
    info: &ww_link::DeviceInfo<'i>,
) -> Result<Box<ww_link::DeviceInfo<'i>>, Box<ww_link::DeviceInfo<'i>>> {
    let is_known = client.is_none_or(|client| {
        client.is_dynamic()
            || client.wire.is_none()
            || client
                .for_device(info.user_api_version.crate_id, info.user_api_wire)
                .is_some()
    });
    let info = Box::new(info.clone());
    if is_known { Ok(info) } else { Err(info) }
}

/// `1.2.3`.
fn numbers(v: &ww_link::CompactVersion) -> String {
    format!("{}.{}.{}", v.major.0, v.minor.0, v.patch.0)
}

/// What a device's `DeviceInfo` says, as the client keeps it.
fn device_api_info(info: &ww_link::DeviceInfo<'_>, host_max_message_len: usize) -> DeviceApiInfo {
    DeviceApiInfo {
        link_version: compact_to_full(&info.dev_link_version),
        max_message_size: info.dev_max_message_len as usize,
        host_max_message_size: host_max_message_len,
        api_model_version: compact_to_full(&info.api_model_version),
        user_api_version: info.user_api_version.make_owned(),
        user_api_hash: info.hash.make_owned(),
        user_api_wire: info.user_api_wire,
        generations: GENERATIONS,
        accumulation_time: Duration::from_micros(info.packet_accumulation_time_us.into()),
        image_facts: info.image_facts,
        request_context: info.request_context,
    }
}
