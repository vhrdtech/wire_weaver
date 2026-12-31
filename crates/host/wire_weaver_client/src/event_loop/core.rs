//! Sans-IO event loop cores: all the protocol logic of a client event loop without any IO,
//! timers, channels or framing of their own.
//!
//! Rx and tx are two independent state machines ([RxCore] and [TxCore]) so that a wrapper can run
//! them as two tasks (or threads) and the receive path is never blocked by a write. Otherwise, a
//! half-duplex device (one that does not read while it is blocked writing) and a half-duplex host
//! deadlock as soon as both directions fill up.
//!
//! The two cores talk through [ToTx] / [ToRx] messages, which the wrapper ferries across whatever
//! channel it likes. Both cores speak in [ww_link] messages `(kind, payload)`; packing them into
//! frames (and choosing a framer configuration that suits the medium) is also up to the wrapper.
//!
//! ```text
//!  Commander ──cmd_rx──► TxCore ──Send/Flush──► framer ──► medium
//!                          ▲  │
//!                     ToTx │  │ ToRx
//!                          │  ▼
//!  dispatcher ◄────────── RxCore ◄── framer ◄── medium
//! ```
//!
//! Who decides what:
//! - tx: link setup retries, frame accumulation window, ping, seq allocation, all commands
//! - rx: decoding, version check, dispatcher (responses, streams, timeouts), peer timeout
//!
//! Either side may decide to exit; it tells the other ([ToRx::Stop] / [ToTx::PeerGone]) and the
//! wrapper joins both. Rx always tells the dispatcher `Disconnected` on the way out.

mod command_queue;
mod frame_window;
pub(crate) mod loopback;
pub(crate) mod rx;
mod send_queue;
pub(crate) mod tx;

use crate::rt::StdInstant as Instant;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tracing::Instrument;
use tracing::trace;
use tracing::warn;
use wire_weaver::Priority;
pub(crate) use ww_client_core::GENERATIONS;
#[cfg(test)]
use ww_client_core::host_hello;
use ww_link::DeviceInfoOwned;

use crate::SeqTy;
use crate::event_loop::command::Command;
use crate::event_loop::command::EventLoopExitReason;
use crate::event_loop::command::HubMove;
use crate::event_loop::command::StreamOpenHook;
use crate::event_loop::medium::{MediumRx, MediumTx};
use crate::event_loop::rx_dispatcher::{ResponseSender, StreamUpdateSender};
use crate::event_loop::transport::{MessageRx, MessageTx, Transport};
use crate::tap::ClientTap;
use ww_client_server::PathKindOwned;
use ww_si::Millis;
use ww_tap::{Dir, Tap};

#[cfg(feature = "hub")]
pub(crate) use rx::TakenBack;
pub(crate) use rx::{RxCore, RxInput, RxOutput, RxPart};
#[cfg(feature = "hub")]
pub(crate) use tx::TxPart;
pub(crate) use tx::{TxCore, TxInput, TxOutput};

#[cfg(feature = "hub")]
use super::live::Outcome;
use super::live::{Connecting, RxCtl};
use command_queue::CommandQueue;

/// Deadlines this close to `now` are considered due, to avoid spinning on tiny sleeps.
const TIMER_TOLERANCE: Duration = Duration::from_micros(10);

/// Rx → tx
pub(crate) enum ToTx {
    /// DeviceInfo received and accepted, tx should reply with LinkSetup.
    DeviceInfo(Box<DeviceInfoOwned>),
    /// An older hello restarted the device's session before LinkReady: tx greets the device again.
    GreetAgain,
    /// LinkReady received, data can flow.
    LinkReady,
    /// Request with this seq completed, timed out or was cancelled.
    Freed(SeqTy),
    /// The request with this seq takes no room at the device anymore, its seq stays in use (TR-37).
    Received(SeqTy),
    /// [ToRx::TakenBack] is done: [ToTx::Freed] names device seqs again.
    Rekeyed,
    /// A request without a reply (seq 0), e.g., a stream's `Ack`: sent only while the link is up.
    Send(Vec<u8>),
    /// [Self::Send] of what a stream answers its device with (`Ack`, `Resend`): tx says [ToRx::StreamAnswerTaken] once it
    /// took it, and rx makes no more until then. They are cumulative, so what waits meanwhile becomes one (CLT-126).
    StreamAnswer(Vec<u8>),
    /// The device answered `TraitNotFound` to a request with a `GlobalCompact` path: send it again with its
    /// `GlobalFull` path, and that trait's later requests too (API-20).
    RetryFull {
        retry: Box<FullRetry>,
        done_tx: ResponseSender,
        timeout: Duration,
        hook: Option<Box<StreamOpenHook>>,
    },
    /// The device answered `TraitNotFound` to a request with a `GlobalFull` path: the connection's
    /// [GlobalPaths](crate::global_paths::GlobalPaths) sends it again with the trait's absolute path (SRV-53).
    ResolveAbsolute(Box<crate::global_paths::AbsoluteRetry>),
    /// `Loopback` message received, for a running loopback test that asked for it ([ToRx::LoopbackAsked]). `intact` is [loopback::is_intact] of its data.
    Loopback { seq: u32, len: usize, intact: bool },
    /// Rx is exiting (remote Disconnect, peer timeout, read error, ...) and tx should too,
    /// without sending anything else.
    PeerGone(anyhow::Result<EventLoopExitReason>),
}

/// Tx → rx
pub(crate) enum ToRx {
    /// A request with this seq was sent, dispatcher should wait for the answer.
    /// Must be delivered before the request frame leaves, see [RxCore] docs.
    Expect {
        seq: SeqTy,
        done_tx: ResponseSender,
        timeout: Duration,
        /// The request's own
        priority: Priority,
        /// The request opens a counted or reliable stream
        hook: Option<Box<StreamOpenHook>>,
        /// The request has a `GlobalCompact` path: what to send instead on `TraitNotFound`
        retry: Option<Box<FullRetry>>,
        /// Renders a typed detail of a common error the request is answered with (API-80)
        detail: Option<crate::DetailRenderer>,
    },
    OnStreamEvent {
        path_kind: Box<PathKindOwned>,
        stream_event_tx: StreamUpdateSender,
        registered_tx: oneshot::Sender<()>,
        sink: Option<std::sync::Arc<crate::client::sink::SinkLink>>,
        mount: crate::client::mount_tags::MountBinding,
    },
    /// A forwarded request with this seq was sent ([Command::Forward]): its answers go to the forward sink.
    /// Delivered before the request frame leaves, as [ToRx::Expect].
    ExpectForward {
        seq: SeqTy,
        tag: u64,
        timeout: Duration,
    },
    /// [Command::ForwardSink]
    ForwardSink(Box<dyn crate::event_loop::command::ForwardSink>),
    /// A forwarded request was not sent, tell the sink.
    ForwardFailed { tag: u64, error: crate::Error },
    /// Route a trait level's `PropertyUpdate` events to its observers
    ObserveRoute {
        hook: Box<crate::client::observe::ObserveRouteHook>,
    },
    /// Tx took a [ToTx::StreamAnswer].
    StreamAnswerTaken,
    /// A loopback test starts, with this many answers on the way at most ([LoopbackTest::window]); None: it ended.
    ///
    /// [LoopbackTest::window]: loopback::LoopbackTest::window
    LoopbackTest(Option<u32>),
    /// The loopback test asks the device for this many answers. Delivered before the request leaves.
    LoopbackAsked(u32),
    /// [Command::CallerGone]: look for requests whose caller went away.
    CallerGone,
    /// Transport is up, rx should start expecting link setup messages.
    TransportUp {
        /// Used for the compatibility check against DeviceInfo, a dynamic client skips it
        client_version: Box<crate::ClientApi>,
        /// [Command::Connect]`::max_message_len`, for [DeviceApiInfo::host_max_message_size](crate::DeviceApiInfo)
        host_max_message_len: usize,
        /// This connection's setup token: rx drops everything until a DeviceInfo carrying it
        token: u64,
        connected_tx: Option<oneshot::Sender<crate::device_info::ConnectionInfo>>,
        /// The link's tap, for rx's link events
        link: crate::tap::ClientTap,
        /// See [Command::Connect]`::keep_streams_on_loss`
        keep_streams_on_loss: bool,
        /// See [Command::Connect]`::peer_timeout`
        peer_timeout: Option<Millis<u32>>,
        /// [Command::Holds]: hears that the link ended
        holds: crate::client::hold::state::HoldRegistry,
    },
    /// The link goes on over a new medium, through the ww hub that adopted the device (CLT-44, [TxCore::relink]):
    /// expect link setup with this token, keeping the dispatcher (requests in flight, streams) as it is.
    #[cfg_attr(
        not(feature = "hub"),
        allow(dead_code, reason = "only used with the `hub` feature")
    )]
    Relink { token: u64 },
    /// An adopted link is up ([Command::Adopt]): no link setup, the device's `DeviceInfo` as the other program
    /// received it; the other program's requests in flight answer to the forward sink with these tags.
    Adopted {
        device_info: Box<DeviceInfoOwned>,
        last_rx_ago: Duration,
        forwards: Vec<(SeqTy, u64)>,
        forward_timeout: Duration,
    },
    /// The link goes on directly to the device, taken back from the ww hub live (CLT-98, [TxCore::taken_back]): the
    /// hub's link under its token, requests waiting under tunnel seqs moved to device seqs. Answered with
    /// [ToTx::Rekeyed].
    #[cfg_attr(
        not(feature = "hub"),
        expect(dead_code, reason = "only used with the `hub` feature")
    )]
    TakenBack(Box<rx::TakenBack>),
    /// Tx exits on [Command::DisconnectKeepStreams]: counted and reliable streams stay open for a resume on the next
    /// connection ([crate::Commander::resume_streams]).
    KeepStreams,
    /// Tx sends `Disconnect` (asked to, or the Commander is gone): the medium ending after it is the other side
    /// answering it, not a lost link.
    Disconnecting,
    /// Tx decided to exit (command, commander dropped, setup timeout, write error), rx should too.
    /// Error, if any, is reported to a pending `connected_tx` by rx.
    Stop(Option<String>),
}

impl ToRx {
    /// Answers what waits on a message rx will never see (it exited): a request in flight fails with
    /// [Error::Disconnected](crate::Error::Disconnected), as those rx knew of did when the link went.
    pub(crate) fn fail_undelivered(self) {
        match self {
            ToRx::Expect { done_tx, .. } => _ = done_tx.send(Err(crate::Error::Disconnected)),
            ToRx::TransportUp {
                connected_tx: Some(tx),
                ..
            } => {
                _ = tx.send(crate::device_info::ConnectionInfo::err(anyhow::anyhow!(
                    crate::Error::Disconnected
                )))
            }
            // a registration's sender closes, its waiter sees the event loop gone
            _ => {}
        }
    }
}

/// What happens to a request with a global trait path when the device answers `TraitNotFound`:
/// - with a `GlobalCompact` path (`compact` is Some), it is sent again as `bytes`, serialized with the trait's
///   `GlobalFull` path (seq placeholder in place): a device built before the trait got its `ww_global` id knows it
///   only that way (API-20);
/// - with a `GlobalFull` path (`compact` is None, `bytes` is the request itself), the connection's
///   [GlobalPaths](crate::global_paths::GlobalPaths) finds the trait in the device's introspection data and sends it
///   again with the absolute path: a device with introspection resolves no global path itself (SRV-53).
#[derive(Debug)]
pub(crate) struct FullRetry {
    /// `ww_global` id, major and minor version of the trait's crate
    pub(crate) compact: Option<(u32, u32, u32)>,
    pub(crate) bytes: Vec<u8>,
}

fn is_due(deadline: Option<Instant>, now: Instant) -> bool {
    deadline.is_some_and(|d| d.saturating_duration_since(now) < TIMER_TOLERANCE)
}

/// A random, non-zero link setup token for one connection (`ww_link::Message::Hello`). `RandomState` keys
/// are random per process and differ per call, the time and process id mix in more; it only has to differ from
/// the token of an earlier session, it guards against stale messages, not against an attacker.
pub(crate) fn new_setup_token() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::hash::RandomState::new().build_hasher();
    h.write_u128(
        crate::rt::SystemTime::now()
            .duration_since(crate::rt::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.write_u64(crate::rt::entropy());
    h.finish().max(1)
}

fn compact_to_full(v: &ww_version::CompactVersion) -> ww_version::FullVersionOwned {
    ww_version::FullVersionOwned::new(
        format!("G{}", v.gid.id.0),
        ww_version::VersionOwned::new(v.major.0, v.minor.0, v.patch.0),
    )
}

/// Current time on tokio's clock, which is the wall clock unless a test paused it (`start_paused`): the cores and
/// the timers they ask for then run on virtual time together.
pub(crate) fn now() -> Instant {
    crate::rt::now()
}

pub(crate) async fn worker<T: Transport + 'static>(cmd_rx: mpsc::Receiver<Command>, connector: T) {
    let (to_rx_tx, to_rx_rx) = mpsc::unbounded_channel::<ToRx>();
    let (to_tx_tx, to_tx_rx) = mpsc::unbounded_channel::<ToTx>();
    // rx endpoint is opened by the tx task (it handles Connect) and handed over
    let (msg_rx_tx, msg_rx_rx) = oneshot::channel::<(MediumRx, ClientTap)>();
    // a live handover (CLT-44) borrows the rx half
    let (rx_ctl_tx, rx_ctl_rx) = mpsc::unbounded_channel::<RxCtl>();

    let rx_task = crate::rt::spawn(rx_task(msg_rx_rx, to_rx_rx, to_tx_tx, rx_ctl_rx));
    let (tx_core_result, cmd_rx, commands) =
        tx_task(cmd_rx, connector, to_tx_rx, to_rx_tx, msg_rx_tx, rx_ctl_tx).await;
    let rx_core = match rx_task.await {
        Ok(rx_core) => rx_core,
        Err(e) => {
            // cancelled with the runtime, which ends this task too
            if e.is_panic() {
                warn!("rx task panicked: {e}");
            }
            RxCore::new()
        }
    };

    // both tasks closed their transport halves by now, so it is safe to report that disconnect is done
    for command in commands.into_left() {
        command.fail_detached();
    }
    let (mut tx_core, result) = tx_core_result;
    let disconnected_tx = tx_core.take_disconnected_tx();
    let (exited_tx, residual) = tx_core.into_residual(cmd_rx, rx_core.into_connected_tx(), result);
    if let Some(tx) = exited_tx {
        _ = tx.send(residual);
    }
    if let Some(tx) = disconnected_tx {
        _ = tx.send(());
    }
}

async fn tx_task<T: Transport>(
    mut cmd_rx: mpsc::Receiver<Command>,
    mut connector: T,
    mut from_rx: mpsc::UnboundedReceiver<ToTx>,
    to_rx: mpsc::UnboundedSender<ToRx>,
    msg_rx_tx: oneshot::Sender<(MediumRx, ClientTap)>,
    #[cfg_attr(
        not(feature = "hub"),
        allow(unused_variables, reason = "only used with the `hub` feature")
    )]
    rx_ctl: mpsc::UnboundedSender<RxCtl>,
) -> (
    (TxCore, anyhow::Result<EventLoopExitReason>),
    mpsc::Receiver<Command>,
    CommandQueue,
) {
    let mut commands = CommandQueue::default();
    let mut core = TxCore::new(connector.link_setup_timeout());
    // the transport slot: the medium this event loop opened, or another one after a live handover (CLT-44)
    let mut msg_tx: Option<MediumTx> = None;
    let mut msg_rx_tx = Some(msg_rx_tx);
    // records the messages this task sends
    let mut tap: Option<ClientTap> = None;
    let mut connecting = Connecting::default();

    let result = loop {
        // Drain outputs first, do not feed new inputs until done.
        let mut exit = None;
        while let Some(output) = core.poll_output() {
            match output {
                TxOutput::Connect(handle, link, max_message_len) => {
                    let Some(msg_rx_tx) = msg_rx_tx.take() else {
                        // proper way to re-connect to the same device, or another one, is to tear down this event loop
                        // then take the residual and start a new one, sending a connect command there
                        // it could even be a different transport
                        warn!("ignoring connect command, while already connected, this is a bug");
                        continue;
                    };
                    let opening = connector
                        .connect(handle, link.clone(), max_message_len)
                        .instrument(tracing::debug_span!(
                            crate::client::prepared_connection::spans::OPEN
                        ));
                    let mut held = Vec::new();
                    // Connect lets nothing pass: the commands after it are all still in the channel
                    let opened = open_or_stop(opening, &mut cmd_rx, &mut held).await;
                    let Some(opened) = opened else {
                        // a stop came while the medium opened: it goes in with what came before it, the opening is
                        // dropped, rx sees the medium never come
                        for input in held {
                            core.handle(now(), input);
                        }
                        continue;
                    };
                    match opened {
                        Ok(o) => {
                            let opened_tx: MediumTx = o.tx.into();
                            core.set_frames_of(opened_tx.frames_of());
                            msg_tx = Some(opened_tx);
                            let mut l = link.clone();
                            l.link_event(&ww_tap::LinkEvent::Connected);
                            tap = Some(link.clone());
                            if let Err((rx, _)) = msg_rx_tx.send((o.rx.into(), link)) {
                                rx.close().await;
                                core.handle(
                                    now(),
                                    TxInput::TransportError("rx task is gone".into()),
                                );
                            } else {
                                core.handle(now(), TxInput::TransportUp);
                            }
                        }
                        Err(e) => core.handle(now(), TxInput::TransportError(e)),
                    }
                    // in the order they came, after the medium's outcome as before it opened
                    for input in held {
                        core.handle(now(), input);
                    }
                }
                TxOutput::Send {
                    kind,
                    priority,
                    message,
                } => {
                    let Some(msg_tx) = msg_tx.as_mut() else {
                        warn!("Send without transport, dropping");
                        continue;
                    };
                    trace!(
                        "tx msg kind={kind} len={}: {:02x?}",
                        message.len(),
                        crate::tap::shown(tap.as_ref(), kind, &message)
                    );
                    if tap.wants_messages() {
                        tap.message(Dir::Tx, kind, &message);
                    }
                    if let Err(e) = msg_tx.write_message(kind, priority, &message).await {
                        // Core is responsible for not sending oversized messages, so this is a bug or a
                        // wrong frame size, not something the device did
                        core.handle(now(), TxInput::TransportError(e.to_string()));
                    }
                }
                TxOutput::Flush => {
                    trace!("tx msg flush");
                    if let Some(msg_tx) = msg_tx.as_mut()
                        && let Err(e) = msg_tx.flush().await
                    {
                        core.handle(now(), TxInput::TransportError(e));
                    }
                }
                TxOutput::ToRx(msg) => {
                    if let Err(undelivered) = to_rx.send(msg) {
                        // rx task exited; it would have sent PeerGone first, which is queued in from_rx
                        undelivered.0.fail_undelivered();
                    }
                }
                TxOutput::ResolveAbsolute(paths, retry) => paths.resend_absolute(*retry),
                TxOutput::Exit(result) => {
                    exit = Some(result);
                    break;
                }
            }
        }
        if let Some(result) = exit {
            if let Some(msg_tx) = msg_tx.as_mut() {
                // the last (Disconnect) frame goes out; closing the medium below waits until it did
                _ = msg_tx.flush().await;
            }
            break result;
        }

        // a live move of the device between the hub and the program behind its tunnel (CLT-98)
        #[cfg(feature = "hub")]
        if let Some(done) = core.take_give_back() {
            if super::live_back::give_back(&mut core, &mut msg_tx, &to_rx, &rx_ctl, &mut tap, done)
                .await
            {
                core.handle(now(), TxInput::GaveBack);
            }
            continue;
        }
        #[cfg(feature = "hub")]
        if let Some(m) = core.take_move_to_direct() {
            super::live_back::take_back(&mut core, &mut msg_tx, &to_rx, &rx_ctl, &mut tap, *m)
                .await;
            continue;
        }

        let deadline = core.poll_timeout();
        let timer = async {
            match deadline {
                // on time to the microsecond: a frame waits its accumulation window, not up to a ms more (CLT-50)
                Some(at) => super::fine_timer::sleep_until(at.into()).await,
                None => std::future::pending().await,
            }
        };
        // a live handover waits for its hub connection (CLT-44): asked once
        let connecting_hub = connecting.is_pending();
        // or this program's own move to the hub (CLT-97), on any medium
        let moving = core.move_asked();
        let handover = async {
            match msg_tx.as_mut() {
                Some(_) if !connecting_hub && moving => {}
                Some(tx) if !connecting_hub => tx.handover_requested().await,
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            msg = from_rx.recv() => match msg {
                Some(msg) => core.handle(now(), TxInput::FromRx(msg)),
                None => core.handle(now(), TxInput::TransportError("rx task is gone".into())),
            },
            _ = handover => {
                // a medium that can go live hands its link over once the hub is connected, the others release
                let live = msg_tx.as_ref().is_some_and(MediumTx::live);
                if !(live && connecting.start()) {
                    core.moved(HubMove::Released);
                    core.handle(now(), TxInput::HandToHub);
                }
            },
            hub = connecting.wait() => {
                #[cfg(feature = "hub")]
                {
                    let outcome = match msg_tx.as_mut() {
                        Some(tx) => {
                            super::live::hand_over(&mut core, tx, &to_rx, &rx_ctl, &mut tap, hub).await
                        }
                        None => Outcome::Release,
                    };
                    match outcome {
                        Outcome::Switched => core.moved(HubMove::Live),
                        Outcome::Kept => core.moved(HubMove::Kept),
                        Outcome::Release => {
                            core.moved(HubMove::Released);
                            core.handle(now(), TxInput::HandToHub)
                        }
                        Outcome::HandedOff => {
                            core.moved(HubMove::Released);
                            core.handle(now(), TxInput::HandedOff)
                        }
                    }
                }
                #[cfg(not(feature = "hub"))]
                match hub {}
            },
            cmd = commands.next(&mut cmd_rx) => match cmd {
                Some(cmd) => core.handle(now(), TxInput::Command(cmd)),
                None => core.handle(now(), TxInput::CommanderDropped),
            },
            _ = timer => {
                // Writes may have blocked for a long time (a half-duplex device doesn't read while it writes):
                // what rx said meanwhile goes in first, or a deadline would be judged without it, e.g. a loopback
                // echo timeout while its echoes wait in the channel.
                let now = now();
                while let Ok(msg) = from_rx.try_recv() {
                    core.handle(now, TxInput::FromRx(msg));
                }
                core.handle(now, TxInput::Timer)
            },
        }
    };
    // closes the device from tx side, rx read then fails or is stopped by ToRx::Stop
    if let Some(msg_tx) = msg_tx {
        msg_tx.close().await;
    }
    ((core, result), cmd_rx, commands)
}

/// Awaits `opening`, taking in the commands that come meanwhile into `held`, for after it: a medium that takes long
/// to open (an address that doesn't answer, up to the link setup timeout) doesn't hold a stop back. A stop (a
/// disconnect, [Command::StopAttempt], every Commander gone) drops the opening at once: `None`, the stop last in
/// `held`.
async fn open_or_stop<O>(
    opening: impl Future<Output = O>,
    cmd_rx: &mut mpsc::Receiver<Command>,
    held: &mut Vec<TxInput>,
) -> Option<O> {
    let mut opening = std::pin::pin!(opening);
    loop {
        tokio::select! {
            biased;
            opened = &mut opening => return Some(opened),
            cmd = cmd_rx.recv() => {
                let input = match cmd {
                    Some(cmd) => TxInput::Command(cmd),
                    None => TxInput::CommanderDropped,
                };
                let stop = matches!(
                    &input,
                    TxInput::CommanderDropped
                        | TxInput::Command(
                            Command::StopAttempt
                                | Command::DisconnectAndExit { .. }
                                | Command::DisconnectKeepStreams { .. }
                        )
                );
                held.push(input);
                if stop {
                    return None;
                }
            }
        }
    }
}

async fn rx_task(
    msg_rx_rx: oneshot::Receiver<(MediumRx, ClientTap)>,
    mut from_tx: mpsc::UnboundedReceiver<ToRx>,
    to_tx: mpsc::UnboundedSender<ToTx>,
    mut rx_ctl: mpsc::UnboundedReceiver<RxCtl>,
) -> RxCore {
    let mut core = RxCore::new();
    let mut msg_rx_rx = Some(msg_rx_rx);
    let mut msg_rx: Option<MediumRx> = None;
    // records the messages this task receives
    let mut tap: Option<ClientTap> = None;

    loop {
        // Everything tx told us goes in first, see RxCore docs on ordering
        let mut exit = false;
        while let Ok(msg) = from_tx.try_recv() {
            core.handle(now(), RxInput::FromTx(msg));
        }
        while let Some(output) = core.poll_output() {
            match output {
                RxOutput::ToTx(msg) => _ = to_tx.send(msg),
                RxOutput::Exit => exit = true,
            }
        }
        if exit {
            break;
        }

        let deadline = core.poll_timeout();
        let timer = async {
            match deadline {
                Some(at) => crate::rt::sleep_until(at.into()).await,
                None => std::future::pending().await,
            }
        };
        let Some(rx) = msg_rx.as_mut() else {
            // Not connected yet: only tx can change that, by handing over the rx half
            // Polled by reference: if another branch wins, the receiver (and the rx half that may
            // already be in it) must not be dropped, otherwise the transport is closed right away.
            let Some(rx_rx) = msg_rx_rx.as_mut() else {
                // transport failed earlier, nothing to read from anymore (tx will say Stop), or the rx half is lent
                // to a live handover (CLT-44)
                tokio::select! {
                    msg = from_tx.recv() => match msg {
                        Some(msg) => core.handle(now(), RxInput::FromTx(msg)),
                        None => break,
                    },
                    Some(ctl) = rx_ctl.recv() => on_ctl(ctl, &mut core, &mut msg_rx, &mut from_tx, &mut tap),
                    _ = timer => core.handle(now(), RxInput::Timer),
                }
                continue;
            };
            tokio::select! {
                r = rx_rx => {
                    msg_rx_rx = None;
                    match r {
                        Ok((r, link)) => {
                            msg_rx = Some(r);
                            tap = Some(link);
                        }
                        // tx task is gone, e.g., the transport failed to open: whatever it said before
                        // (Stop with the error, to answer connected_tx) is still queued, handle it first
                        Err(_) => continue,
                    }
                },
                msg = from_tx.recv() => match msg {
                    Some(msg) => core.handle(now(), RxInput::FromTx(msg)),
                    None => break,
                },
                _ = timer => core.handle(now(), RxInput::Timer),
            }
            continue;
        };
        let mut ctl = None;
        tokio::select! {
            msg = from_tx.recv() => match msg {
                Some(msg) => core.handle(now(), RxInput::FromTx(msg)),
                None => break,
            },
            Some(c) = rx_ctl.recv() => ctl = Some(c),
            r = rx.read_message() => {
                let now = now();
                match r {
                    Ok((kind, message)) => {
                        trace!("rx msg kind={kind} len={}: {message:02x?}", message.len());
                        if tap.wants_messages() {
                            tap.message(Dir::Rx, kind, message);
                        }
                        // Expect for this answer may have arrived while we were reading
                        while let Ok(msg) = from_tx.try_recv() {
                            core.handle(now, RxInput::FromTx(msg));
                        }
                        core.handle(now, RxInput::Message { kind, message });
                    }
                    Err(e) => {
                        // what tx said before the medium went (e.g., KeepStreams before its Disconnect, which the
                        // device answers by closing) goes in first
                        while let Ok(msg) = from_tx.try_recv() {
                            core.handle(now, RxInput::FromTx(msg));
                        }
                        core.handle(now, RxInput::TransportError(e));
                        // rx core exits on transport error; outputs are handled at the top of the loop
                    }
                }
            }
            _ = timer => {
                if let Some(at) = rx.last_bytes_at() {
                    core.on_bytes(at);
                }
                core.handle(now(), RxInput::Timer);
            }
        }
        if let Some(ctl) = ctl {
            on_ctl(ctl, &mut core, &mut msg_rx, &mut from_tx, &mut tap);
        }
    }
    // what tx sent since rx decided to exit is answered, not dropped: a call in flight fails with Disconnected
    from_tx.close();
    while let Ok(msg) = from_tx.try_recv() {
        msg.fail_undelivered();
    }
    // rx half might have been handed over, but not picked up yet
    if msg_rx.is_none() {
        msg_rx = msg_rx_rx.and_then(|mut rx_rx| rx_rx.try_recv().ok().map(|(rx, _)| rx));
    }
    if let Some(msg_rx) = msg_rx {
        msg_rx.close().await;
    }
    core
}

/// What the tx task asks while it hands the link over (CLT-44).
fn on_ctl(
    ctl: RxCtl,
    core: &mut RxCore,
    msg_rx: &mut Option<MediumRx>,
    from_tx: &mut mpsc::UnboundedReceiver<ToRx>,
    tap: &mut Option<ClientTap>,
) {
    match ctl {
        RxCtl::Lend(to) => {
            if let Some(rx) = msg_rx.take()
                && let Err(rx) = to.send(rx)
            {
                *msg_rx = Some(rx);
            }
        }
        RxCtl::Return(rx) => *msg_rx = Some(*rx),
        RxCtl::Feed(messages) => {
            let now = now();
            for (kind, message) in messages {
                if tap.wants_messages() {
                    tap.message(Dir::Rx, kind, &message);
                }
                // what tx said goes in first, see RxCore docs on ordering
                while let Ok(msg) = from_tx.try_recv() {
                    core.handle(now, RxInput::FromTx(msg));
                }
                core.handle(
                    now,
                    RxInput::Message {
                        kind,
                        message: &message,
                    },
                );
            }
        }
        RxCtl::Part(to) => {
            // what tx said before the pause (requests it sent) is in the part too
            let now = now();
            while let Ok(msg) = from_tx.try_recv() {
                core.handle(now, RxInput::FromTx(msg));
            }
            _ = to.send(core.link_part(now));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Both cores driven together through an in-test bridge, no runtime, hand-advanced time.

    mod device_overrun;
    mod greet_again;
    mod held_level;
    mod late_forward;
    mod request_window;
    mod send_order;

    use super::*;
    use crate::device_info::ConnectionInfo;
    use crate::event_loop::command::Command;
    use crate::event_loop::rx_dispatcher::LATE_REPLY_WINDOW;
    use std::num::NonZeroU32;
    use tokio::sync::oneshot;
    use ww_link::{DeviceInfo, DisconnectReason, Kind, Message, Role};
    use ww_version::{
        ApiHashPair, CompactVersion, FullVersion, FullVersionOwned, GlobalTypeId, Version,
        VersionOwned, WireVersion,
    };

    const RETRY: Duration = Duration::from_millis(50);
    const PING: Duration = Duration::from_millis(ww_link::PING_INTERVAL_MS);
    const PEER_TIMEOUT: Duration = Duration::from_millis(ww_link::PEER_TIMEOUT_MS);

    /// What the wrapper would have pushed into the framer
    #[derive(Debug, PartialEq, Eq)]
    struct Sent {
        kind: Kind,
        priority: Priority,
        payload: Vec<u8>,
        /// Index of the flush this message went out with
        frame: usize,
    }

    struct Pair {
        tx: TxCore,
        rx: RxCore,
        sent: Vec<Sent>,
        flushes: usize,
        connects: usize,
        tx_exit: Option<anyhow::Result<EventLoopExitReason>>,
        rx_exited: bool,
    }

    impl Pair {
        fn new() -> Self {
            Pair {
                tx: TxCore::new(Duration::from_secs(1)),
                rx: RxCore::new(),
                sent: vec![],
                flushes: 0,
                connects: 0,
                tx_exit: None,
                rx_exited: false,
            }
        }

        /// Ferry messages between cores until both are quiet, collecting tx output.
        fn settle(&mut self, now: Instant) {
            loop {
                let mut progressed = false;
                while let Some(o) = self.tx.poll_output() {
                    progressed = true;
                    match o {
                        TxOutput::Connect(..) => self.connects += 1,
                        TxOutput::Send {
                            kind,
                            priority,
                            message: payload,
                        } => self.sent.push(Sent {
                            kind: Kind::from_repr(kind).unwrap(),
                            priority,
                            payload,
                            frame: self.flushes,
                        }),
                        TxOutput::Flush => self.flushes += 1,
                        TxOutput::ToRx(m) => self.rx.handle(now, RxInput::FromTx(m)),
                        TxOutput::Exit(r) => self.tx_exit = Some(r),
                        // no GlobalPaths is given to these cores: never asked for
                        TxOutput::ResolveAbsolute(..) => {
                            unreachable!("no GlobalPaths in core tests")
                        }
                    }
                }
                while let Some(o) = self.rx.poll_output() {
                    progressed = true;
                    match o {
                        RxOutput::ToTx(m) => self.tx.handle(now, TxInput::FromRx(m)),
                        RxOutput::Exit => self.rx_exited = true,
                    }
                }
                if !progressed {
                    break;
                }
            }
        }

        fn take_sent(&mut self) -> Vec<Sent> {
            std::mem::take(&mut self.sent)
        }

        fn cmd(&mut self, now: Instant, cmd: Command) {
            self.tx.handle(now, TxInput::Command(cmd));
            self.settle(now);
        }

        fn feed_from_device(&mut self, now: Instant, msg: &Message<'_>) {
            let mut scratch = [0u8; 256];
            let (kind, payload) = msg.encode(&mut scratch).unwrap();
            self.rx.handle(
                now,
                RxInput::Message {
                    kind,
                    message: payload,
                },
            );
            self.settle(now);
        }

        fn timers(&mut self, now: Instant) {
            if self.tx.poll_timeout().is_some_and(|t| t <= now) {
                self.tx.handle(now, TxInput::Timer);
            }
            if self.rx.poll_timeout().is_some_and(|t| t <= now) {
                self.rx.handle(now, RxInput::Timer);
            }
            self.settle(now);
        }
    }

    /// Request bytes as serialized by the client: the padded seq placeholder, then `rest` from the priority bits on
    /// (`[1]`: priority 0).
    fn request(rest: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; wire_weaver::shrink_wrap::UVlq32Backfill::LEN];
        ww_client_server::Request::set_seq(&mut bytes, 0).unwrap();
        bytes.extend_from_slice(rest);
        bytes
    }

    /// [request] at `priority`: its 3 bits share the first byte of `rest` (the low 5 bits of `rest[0]` stay).
    fn request_at(priority: Priority, rest: &[u8]) -> Vec<u8> {
        let mut bytes = request(rest);
        let i = wire_weaver::shrink_wrap::UVlq32Backfill::LEN;
        bytes[i] = (priority.level() << 5) | (bytes[i] & 0x1f);
        bytes
    }

    fn kinds(sent: &[Sent]) -> Vec<Kind> {
        sent.iter().map(|s| s.kind).collect()
    }

    fn device_hello(token: u64) -> Message<'static> {
        Message::Hello(ww_link::Hello {
            role: ww_link::Role::Device,
            ..host_hello(token)
        })
    }

    fn device_info(token: u64) -> Message<'static> {
        device_info_with(token, false)
    }

    /// [device_info] of a device that reads request contexts (SRV-47) when `request_context`.
    fn device_info_with(token: u64, request_context: bool) -> Message<'static> {
        Message::DeviceInfo(DeviceInfo {
            dev_link_version: ww_link::LINK_VERSION,
            api_model_version: CompactVersion::new(GlobalTypeId::new(513), 0, 2, 0),
            user_api_version: FullVersion::new("test", Version::new(0, 1, 3)),
            hash: ApiHashPair::empty(),
            dev_max_message_len: 512,
            packet_accumulation_time_us: 500,
            token,
            image_facts: Default::default(),
            user_api_wire: Some(WireVersion::new(1, 0)),
            request_context,
            rx_frames: 0,
        })
    }

    fn connect_cmd(connected_tx: oneshot::Sender<ConnectionInfo>) -> Command {
        Command::Connect {
            handle: Box::new(()),
            max_seq: crate::DEFAULT_MAX_SEQ,
            max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN as u32,
            link_setup_timeout_ms: None,
            tap: None,
            client_meta: None,
            client_version: Box::new(crate::ClientApi::generated(
                FullVersionOwned::new("test".into(), VersionOwned::new(0, 1, 0)),
                ww_version::WireVersion::new(1, 0),
            )),
            keep_streams_on_loss: false,
            peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
            connected_tx: Some(connected_tx),
            failed_tx: None,
        }
    }

    fn connect(p: &mut Pair, now: Instant) -> oneshot::Receiver<ConnectionInfo> {
        connect_with(p, now, false)
    }

    /// [connect] to a device that reads request contexts when `request_context`.
    fn connect_with(
        p: &mut Pair,
        now: Instant,
        request_context: bool,
    ) -> oneshot::Receiver<ConnectionInfo> {
        let (connected_tx, connected_rx) = oneshot::channel();
        set_up(p, now, request_context, connect_cmd(connected_tx));
        connected_rx
    }

    /// Link setup after `cmd`, a [Command::Connect].
    fn set_up(p: &mut Pair, now: Instant, request_context: bool, cmd: Command) {
        p.cmd(now, cmd);
        assert_eq!(p.connects, 1);
        assert!(p.take_sent().is_empty());
        assert_eq!(p.tx.poll_timeout(), None);

        p.tx.handle(now, TxInput::TransportUp);
        p.settle(now);
        let sent = p.take_sent();
        assert_eq!(kinds(&sent), [Kind::Nop, Kind::Hello]);
        assert_ne!(sent[0].frame, sent[1].frame, "Nop is flushed alone");
        assert_eq!(p.tx.poll_timeout(), Some(now + RETRY));

        p.feed_from_device(now, &device_hello(p.tx.token()));
        p.feed_from_device(now, &device_info_with(p.tx.token(), request_context));
        let sent = p.take_sent();
        assert_eq!(kinds(&sent), [Kind::LinkSetup]);
        let Message::LinkSetup(setup) =
            Message::decode(Kind::LinkSetup as u8, &sent[0].payload).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            setup.host_max_message_len,
            crate::DEFAULT_MAX_MESSAGE_LEN as u32
        );
        assert_eq!(setup.host_user_version.crate_id, "test");
        assert_eq!(
            p.tx.poll_timeout(),
            Some(now + Duration::from_secs(1)),
            "no retries while waiting for LinkReady, but a deadline"
        );

        p.feed_from_device(
            now,
            &Message::LinkReady {
                token: p.tx.token(),
            },
        );
        assert!(p.take_sent().is_empty());
    }

    /// Before the device's hello with this session's token, everything is from a previous session and dropped. A
    /// device built before the hello echoes the first 8 bytes of ours as its token: a clear error, not a setup
    /// timeout.
    #[test]
    fn device_before_hello_and_stale_setup_messages() {
        let now = Instant::now();
        let mut p = Pair::new();
        let (connected_tx, mut connected_rx) = oneshot::channel();
        p.cmd(now, connect_cmd(connected_tx));
        p.tx.handle(now, TxInput::TransportUp);
        p.settle(now);
        p.take_sent();
        // stale ones: dropped, still waiting
        p.feed_from_device(
            now,
            &Message::LinkReady {
                token: p.tx.token(),
            },
        );
        p.feed_from_device(now, &device_info(p.tx.token()));
        p.feed_from_device(now, &device_hello(p.tx.token() ^ 1));
        assert!(p.take_sent().is_empty());
        assert!(connected_rx.try_recv().is_err());
        // an older device
        let mut old = [0u8; 8];
        old.copy_from_slice(&host_hello(p.tx.token()).to_bytes()[..8]);
        p.feed_from_device(now, &device_info(u64::from_le_bytes(old)));
        let e = connected_rx.try_recv().unwrap().result.unwrap_err();
        assert!(format!("{e:#}").contains("before the hello"), "{e:#}");
    }

    /// The medium ends before tx's [ToRx::TransportUp] reaches rx (a peer that closes at once): tx_task hands rx the
    /// medium before it sends that message, rx exits on the read error, and the rx task takes what tx queued
    /// before its exit and nothing after. The connect in that `TransportUp` is answered with the error, not left
    /// unanswered in the residual.
    #[test]
    fn medium_ends_before_tx_says_it_is_up() {
        let now = Instant::now();
        let mut p = Pair::new();
        let (connected_tx, mut connected_rx) = oneshot::channel();
        p.tx.handle(now, TxInput::Command(connect_cmd(connected_tx)));
        let mut to_rx = vec![];
        while let Some(o) = p.tx.poll_output() {
            if let TxOutput::ToRx(m) = o {
                to_rx.push(m);
            }
        }
        assert!(matches!(to_rx[..], [ToRx::TransportUp { .. }]));
        p.rx.handle(
            now,
            RxInput::TransportError("closed by the other side".into()),
        );
        for m in to_rx {
            p.rx.handle(now, RxInput::FromTx(m));
        }
        let mut rx_exited = false;
        while let Some(o) = p.rx.poll_output() {
            rx_exited |= matches!(o, RxOutput::Exit);
        }
        assert!(rx_exited, "rx exits on the read error");
        let e = connected_rx.try_recv().unwrap().result.unwrap_err();
        assert!(
            format!("{e:#}").contains("closed by the other side"),
            "{e:#}"
        );
    }

    /// A device of another generation answers with its hello alone: the host names the layer and says to update
    /// itself, and sends no LinkSetup.
    #[test]
    fn device_of_another_generation() {
        let host = ww_client_server::GENERATION;
        for (device_gen, advice) in [
            (host + 1, "update the host"),
            (host - 1, "update the device firmware"),
        ] {
            let now = Instant::now();
            let mut p = Pair::new();
            let (connected_tx, mut connected_rx) = oneshot::channel();
            p.cmd(now, connect_cmd(connected_tx));
            p.tx.handle(now, TxInput::TransportUp);
            p.settle(now);
            p.take_sent();
            let mut hello = host_hello(p.tx.token());
            hello.role = ww_link::Role::Device;
            hello.generations.api_model = device_gen;
            p.feed_from_device(now, &Message::Hello(hello));
            assert!(p.take_sent().is_empty(), "no LinkSetup");
            let e = connected_rx.try_recv().unwrap().result.unwrap_err();
            let e = format!("{e:#}");
            assert!(
                e.contains(&format!("API model generation {device_gen}")) && e.contains(advice),
                "{e}"
            );
        }
    }

    /// A frame based medium's host framers, which read and write the hello outside the framer (EVO-23).
    trait TestRx {
        fn stage(&mut self, frame: &[u8]);
        fn reassemble(&mut self);
        fn message(&self) -> Option<(u8, &[u8])>;
    }

    trait TestTx {
        fn write(&mut self, kind: u8, message: &[u8]) -> bool;
        fn flush_to_vec(&mut self) -> Option<Vec<u8>>;
    }

    impl TestRx for crate::framing::UsbRx {
        fn stage(&mut self, frame: &[u8]) {
            crate::framing::UsbRx::stage(self, frame).unwrap();
        }
        fn reassemble(&mut self) {
            crate::framing::UsbRx::reassemble(self)
        }
        fn message(&self) -> Option<(u8, &[u8])> {
            crate::framing::UsbRx::message(self)
        }
    }

    impl TestTx for crate::framing::UsbTx {
        fn write(&mut self, kind: u8, message: &[u8]) -> bool {
            crate::framing::UsbTx::write(self, kind, message).unwrap()
        }
        fn flush_to_vec(&mut self) -> Option<Vec<u8>> {
            crate::framing::UsbTx::flush_to_vec(self)
        }
    }

    impl<F: ww_link::Framing> TestRx for crate::framing::HelloRx<F> {
        fn stage(&mut self, frame: &[u8]) {
            crate::framing::HelloRx::stage(self, frame).unwrap();
        }
        fn reassemble(&mut self) {
            crate::framing::HelloRx::reassemble(self)
        }
        fn message(&self) -> Option<(u8, &[u8])> {
            crate::framing::HelloRx::message(self)
        }
    }

    impl<F: ww_link::Framing> TestTx for crate::framing::HelloTx<F> {
        fn write(&mut self, kind: u8, message: &[u8]) -> bool {
            crate::framing::HelloTx::write(self, kind, message).unwrap()
        }
        fn flush_to_vec(&mut self) -> Option<Vec<u8>> {
            crate::framing::HelloTx::flush_to_vec(self)
        }
    }

    /// The frame based media the hello tests run on.
    #[derive(Copy, Clone, Debug)]
    enum Medium {
        Usb { seq_prefix: bool },
        Udp,
    }

    const MEDIA: [Medium; 3] = [
        Medium::Usb { seq_prefix: false },
        Medium::Usb { seq_prefix: true },
        Medium::Udp,
    ];

    impl Medium {
        fn rx(self) -> Box<dyn TestRx> {
            match self {
                Medium::Usb { seq_prefix } => {
                    Box::new(crate::framing::UsbRx::new(seq_prefix, 1024 + 64))
                }
                Medium::Udp => Box::new(crate::framing::HelloRx::<ww_link::UdpFraming>::new(
                    1024 + 1500,
                )),
            }
        }

        /// A device's tx framer with small frames, so that a long message is split
        fn tx(self) -> Box<dyn TestTx> {
            match self {
                Medium::Usb { seq_prefix } => Box::new(crate::framing::UsbTx::new(seq_prefix, 64)),
                Medium::Udp => Box::new(crate::framing::HelloTx::<ww_link::UdpFraming>::new(64)),
            }
        }

        fn hello_frame(self, hello: &ww_link::Hello) -> Vec<u8> {
            match self {
                Medium::Usb { .. } => ww_link::hello::usb::frame(hello).to_vec(),
                Medium::Udp => ww_link::hello::udp::frame(hello).to_vec(),
            }
        }
    }

    /// Frames from the device through the host's framer, which reads the hello outside the framer (EVO-23).
    fn feed_packets(p: &mut Pair, now: Instant, rx: &mut dyn TestRx, packets: &[Vec<u8>]) {
        for packet in packets {
            rx.stage(packet);
            loop {
                rx.reassemble();
                let Some((kind, message)) = rx.message() else {
                    break;
                };
                let message = message.to_vec();
                p.rx.handle(
                    now,
                    RxInput::Message {
                        kind,
                        message: &message,
                    },
                );
                p.settle(now);
            }
        }
    }

    /// Messages of a device in frames, through a generation 1 framer.
    fn device_packets(tx: &mut dyn TestTx, messages: &[Message<'_>]) -> Vec<Vec<u8>> {
        let mut scratch = [0u8; 256];
        let mut out = vec![];
        for m in messages {
            let (kind, payload) = m.encode(&mut scratch).unwrap();
            while !tx.write(kind, payload) {
                out.extend(tx.flush_to_vec());
            }
            out.extend(tx.flush_to_vec());
        }
        out
    }

    /// A device whose framer is of another generation (a made-up generation 2 head after its hello): the host reads
    /// its hello outside the framer and names the framer, not a timeout or an unknown format.
    #[test]
    fn device_with_a_framer_of_another_generation() {
        for medium in MEDIA {
            let now = Instant::now();
            let mut p = Pair::new();
            let (connected_tx, mut connected_rx) = oneshot::channel();
            p.cmd(now, connect_cmd(connected_tx));
            p.tx.handle(now, TxInput::TransportUp);
            p.settle(now);
            p.take_sent();
            let mut hello = host_hello(p.tx.token());
            hello.role = ww_link::Role::Device;
            hello.generations.framer = 2;
            let mut rx = medium.rx();
            let packets = [medium.hello_frame(&hello), vec![0xF7, 0x01, 0x02, 0x03]];
            feed_packets(&mut p, now, &mut *rx, &packets);
            assert!(p.take_sent().is_empty(), "no LinkSetup on {medium:?}");
            let e = format!("{:#}", connected_rx.try_recv().unwrap().result.unwrap_err());
            assert!(
                e.contains("framer generation 2") && e.contains("update the host"),
                "{medium:?}: {e}"
            );
        }
    }

    /// What an earlier session left in the device's IN buffer when a new host connects: the tail of a split message
    /// and that session's hello. Both are dropped, the new session's hello and DeviceInfo connect: on USB with and
    /// without the frame counter, and on UDP.
    #[test]
    fn stale_hello_and_split_tail_before_this_sessions_hello() {
        for medium in MEDIA {
            let now = Instant::now();
            let mut p = Pair::new();
            let (connected_tx, mut connected_rx) = oneshot::channel();
            p.cmd(now, connect_cmd(connected_tx));
            p.tx.handle(now, TxInput::TransportUp);
            p.settle(now);
            let sent = p.take_sent();
            assert_eq!(kinds(&sent), [Kind::Nop, Kind::Hello]);
            let token = p.tx.token();

            let mut dev = medium.tx();
            let split = device_packets(
                &mut *dev,
                &[Message::Data {
                    channel: 2,
                    bytes: &[0xAB; 150],
                }],
            );
            assert!(split.len() >= 3);
            let mut packets = split[1..].to_vec(); // the old host read the first packet only
            packets.extend(device_packets(&mut *dev, &[device_hello(token ^ 1)]));
            packets.extend(device_packets(
                &mut *dev,
                &[Message::Nop, device_hello(token), device_info(token)],
            ));
            let mut rx = medium.rx();
            feed_packets(&mut p, now, &mut *rx, &packets);
            assert_eq!(kinds(&p.take_sent()), [Kind::LinkSetup], "{medium:?}");
            feed_packets(
                &mut p,
                now,
                &mut *rx,
                &device_packets(&mut *dev, &[Message::LinkReady { token }]),
            );
            assert!(connected_rx.try_recv().unwrap().result.is_ok());
        }
    }

    /// Setup messages a host can't read are reported with their bytes, not as a bare decode error or a timeout.
    #[test]
    fn unknown_peer_format() {
        let now = Instant::now();
        let mut p = Pair::new();
        let (connected_tx, mut connected_rx) = oneshot::channel();
        p.cmd(now, connect_cmd(connected_tx));
        p.tx.handle(now, TxInput::TransportUp);
        p.settle(now);
        p.take_sent();
        p.rx.handle(
            now,
            RxInput::Message {
                kind: Kind::Hello as u8,
                message: &[0xde, 0xad],
            },
        );
        p.settle(now);
        let e = connected_rx.try_recv().unwrap().result.unwrap_err();
        assert!(format!("{e:#}").contains("kind 4, bytes de ad"), "{e:#}");
    }

    /// Default priority requests wait for the window, however few they are; an urgent one (CLT-50) flushes at
    /// once and takes what accumulated before it along.
    #[test]
    fn urgent_request_flushes_at_once() {
        let now = Instant::now();
        let mut p = Pair::new();
        let _connected_rx = connect(&mut p, now);
        let window = Duration::from_micros(500); // device_info()
        let send = |p: &mut Pair, bytes| {
            p.cmd(
                now,
                Command::SendMessage {
                    bytes,
                    done_tx: None,
                    trace: None,
                },
            );
            p.settle(now);
        };
        let flushes = p.flushes;
        send(&mut p, request_at(Priority::NORMAL, &[1]));
        // the highest batched level waits as well
        send(&mut p, request_at(Priority::new(3).unwrap(), &[2]));
        assert_eq!(p.flushes, flushes, "default traffic waits for the window");
        assert_eq!(p.tx.poll_timeout(), Some(now + window));
        send(&mut p, request_at(Priority::URGENT, &[3]));
        assert_eq!(p.flushes, flushes + 1, "urgent: out at once");
        let sent = p.take_sent();
        assert_eq!(kinds(&sent), [Kind::Data0; 3]);
        let priorities: Vec<_> = sent.iter().map(|s| s.priority).collect();
        assert_eq!(
            priorities,
            [
                Priority::NORMAL,
                Priority::new(3).unwrap(),
                Priority::URGENT
            ],
            "each request's priority goes to the medium with it"
        );
        assert!(sent.iter().all(|s| s.frame == sent[0].frame), "one frame");
        assert_eq!(
            p.tx.poll_timeout(),
            Some(now + PING),
            "no accumulation deadline left"
        );
    }

    /// Requests that keep coming without an idle moment share a frame for no longer than the window: the one
    /// written after it ended flushes the frame, without waiting for the wrapper's coarse timer (CLT-50).
    #[test]
    fn requests_without_a_pause_flush_when_the_window_ends() {
        let now = Instant::now();
        let mut p = Pair::new();
        let _connected_rx = connect(&mut p, now);
        let window = Duration::from_micros(500); // device_info()
        let send = |p: &mut Pair, at: Instant, b: u8| {
            p.cmd(
                at,
                Command::SendMessage {
                    bytes: request(&[b]),
                    done_tx: None,
                    trace: None,
                },
            );
            p.settle(at);
        };
        let flushes = p.flushes;
        send(&mut p, now, 1);
        send(&mut p, now + window / 2, 2);
        assert_eq!(p.flushes, flushes, "still within the window");
        assert_eq!(p.tx.poll_timeout(), Some(now + window));
        send(&mut p, now + window, 3);
        assert_eq!(p.flushes, flushes + 1, "window over: out with the third");
        assert_eq!(kinds(&p.take_sent()), [Kind::Data0; 3]);
        assert_eq!(
            p.tx.poll_timeout(),
            Some(now + window + PING),
            "nothing left"
        );
        // the next one starts a new window
        send(&mut p, now + window * 3 / 2, 4);
        assert_eq!(p.flushes, flushes + 1);
        assert_eq!(p.tx.poll_timeout(), Some(now + window * 5 / 2));
    }

    /// Forwarded requests (the hub) leave in the frames their sender flushed: not on an idle moment between them,
    /// on `ForwardFlush`, or after 1 ms (or the device's longer window) when that doesn't come.
    #[test]
    fn forwarded_wait_for_forward_flush() {
        use crate::event_loop::command::ForwardTag;
        let now = Instant::now();
        let mut p = Pair::new();
        let _connected_rx = connect(&mut p, now);
        let forward = |bytes| Command::Forward {
            bytes,
            tag: ForwardTag::Unanswered(0),
            timeout: Duration::from_secs(1),
            check: None,
        };
        p.cmd(now, forward(request(&[1])));
        assert_eq!(p.tx.poll_timeout(), Some(now + Duration::from_millis(1)));
        p.cmd(now, forward(request(&[2])));
        let flushes = p.flushes;
        p.cmd(now, Command::ForwardFlush);
        p.settle(now);
        assert_eq!(p.flushes, flushes + 1);
        let sent = p.take_sent();
        assert_eq!(kinds(&sent), [Kind::Data0, Kind::Data0]);
        assert_eq!(sent[0].frame, sent[1].frame, "one frame for the batch");

        // no ForwardFlush: out after the hold
        p.cmd(now, forward(request(&[3])));
        let now = now + Duration::from_millis(1);
        p.timers(now);
        assert_eq!(p.flushes, flushes + 2);
        // a plain request after that waits for the device's window
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[4]),
                done_tx: None,
                trace: None,
            },
        );
        assert_eq!(p.tx.poll_timeout(), Some(now + Duration::from_micros(500)));
    }

    #[test]
    fn link_setup_then_data_ping_and_peer_timeout() {
        let now = Instant::now();
        let mut p = Pair::new();
        let mut connected_rx = connect(&mut p, now);
        let info = connected_rx.try_recv().unwrap().result.unwrap();
        assert_eq!(info.max_message_size, 512);
        assert_eq!(p.tx.poll_timeout(), Some(now + PING));
        assert_eq!(p.rx.poll_timeout(), Some(now + PEER_TIMEOUT));

        // two requests: written to the framer right away, flushed together after the accumulation window
        for bytes in [request(&[1]), request(&[2])] {
            p.cmd(
                now,
                Command::SendMessage {
                    bytes,
                    done_tx: None,
                    trace: None,
                },
            );
        }
        let sent = p.take_sent();
        assert_eq!(kinds(&sent), [Kind::Data0, Kind::Data0]);
        assert_eq!(sent[0].frame, sent[1].frame);
        assert_eq!(p.tx.poll_timeout(), Some(now + Duration::from_micros(500)));
        let flushes = p.flushes;

        let now = now + Duration::from_micros(500);
        p.timers(now);
        assert!(p.take_sent().is_empty());
        assert_eq!(
            p.flushes,
            flushes + 1,
            "accumulation window ended: exactly one Flush"
        );
        assert_eq!(
            p.tx.poll_timeout(),
            Some(now + PING),
            "flush restarts the ping timer"
        );

        // nothing else to send: ping
        let now = now + PING;
        p.timers(now);
        assert_eq!(kinds(&p.take_sent()), [Kind::Ping]);

        // silent device: rx times out, tells tx, both exit
        let now = now + PEER_TIMEOUT;
        p.timers(now);
        assert!(p.rx_exited);
        // the ping timer was due at the same instant and fired first, that is all that went out
        assert!(kinds(&p.take_sent()).iter().all(|k| *k == Kind::Ping));
        assert!(matches!(p.tx_exit, Some(Err(_))));
    }

    /// With the peer timeout off, a device that computes for minutes keeps its link, and its next answer counts.
    #[test]
    fn silence_never_ends_a_link_without_a_peer_timeout() {
        let now = Instant::now();
        let mut p = Pair::new();
        let (connected_tx, mut connected_rx) = oneshot::channel();
        let mut cmd = connect_cmd(connected_tx);
        if let Command::Connect { peer_timeout, .. } = &mut cmd {
            *peer_timeout = None;
        }
        set_up(&mut p, now, false, cmd);
        connected_rx.try_recv().unwrap().result.unwrap();
        assert_eq!(p.rx.poll_timeout(), None);
        let now = now + 100 * PEER_TIMEOUT;
        p.timers(now);
        assert!(!p.rx_exited);
        assert!(p.tx_exit.is_none());
    }

    /// A StopAttempt with no attempt under way (left in the channel by a loop that exited by itself) is ignored; one
    /// during link setup ends the loop, keeping streams.
    #[test]
    fn stop_attempt_stops_only_an_attempt() {
        let now = Instant::now();
        let mut p = Pair::new();
        p.cmd(now, Command::StopAttempt);
        assert!(p.tx_exit.is_none(), "nothing to stop before Connect");
        let (connected_tx, _connected_rx) = oneshot::channel();
        p.cmd(now, connect_cmd(connected_tx));
        p.tx.handle(now, TxInput::TransportUp);
        p.settle(now);
        assert_eq!(kinds(&p.take_sent()), [Kind::Nop, Kind::Hello]);
        p.cmd(now, Command::StopAttempt);
        assert!(matches!(
            p.tx_exit,
            Some(Ok(EventLoopExitReason::DisconnectKeepStreamsCommand))
        ));
        assert_eq!(kinds(&p.take_sent()), [Kind::Disconnect]);
    }

    /// A ping asked for goes out at once while the link is up, and only then.
    #[test]
    fn ping_on_request_only_while_up() {
        let now = Instant::now();
        let mut p = Pair::new();
        p.cmd(now, Command::Ping);
        assert!(p.take_sent().is_empty(), "not connected");
        let _connected_rx = connect(&mut p, now);
        let flushes = p.flushes;
        p.cmd(now, Command::Ping);
        assert_eq!(kinds(&p.take_sent()), [Kind::Ping]);
        assert_eq!(p.flushes, flushes + 1, "flushed at once");
        assert_eq!(
            p.tx.poll_timeout(),
            Some(now + PING),
            "the ping timer restarts"
        );
    }

    #[test]
    fn request_response_and_seq_reuse() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);

        let (done_tx, mut done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xAA]),
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        let sent = p.take_sent();
        assert_eq!(sent[0].payload, [1, 0xAA], "padding of seq is dropped");

        reply(&mut p, now, 1, &[7]);
        assert_eq!(done_rx.try_recv().unwrap().unwrap(), vec![7]);
        assert!(p.tx.in_flight() == 0, "Freed reached tx");

        // a timed out request keeps its seq until a late reply arrives
        let (done_tx, mut done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xBB]),
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        assert_eq!(p.take_sent()[0].payload, [2, 0xBB]);
        p.timers(now + Duration::from_secs(1));
        assert!(matches!(
            done_rx.try_recv().unwrap(),
            Err(crate::Error::Timeout)
        ));
        assert_eq!(p.tx.in_flight(), 1, "held for a late reply");
        reply(&mut p, now + Duration::from_secs(2), 2, &[8]);
        assert_eq!(p.tx.in_flight(), 0, "late reply frees the seq");

        // or until LATE_REPLY_WINDOW after it was sent, if there is none
        let (done_tx, _done_rx) = oneshot::channel();
        p.cmd(
            now + Duration::from_secs(2),
            Command::SendMessage {
                bytes: request(&[0xCC]),
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        p.timers(now + Duration::from_secs(3));
        assert_eq!(p.tx.in_flight(), 1);
        p.feed_from_device(now + Duration::from_secs(6), &Message::DevicePing);
        p.timers(now + Duration::from_secs(2) + LATE_REPLY_WINDOW);
        assert_eq!(p.tx.in_flight(), 0);
    }

    /// A request nobody waits for (a stream's `Close`) is not cancelled like one whose caller went away: queued on
    /// the device behind a long call, it still runs there.
    #[test]
    fn a_detached_request_is_not_cancelled() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect_with(&mut p, now, true);
        let (done_tx, done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xAA]),
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        assert_eq!(p.take_sent().len(), 1);
        drop(done_rx);
        p.cmd(now, Command::CallerGone);
        assert_eq!(p.take_sent().len(), 1, "the Cancel of seq 1");

        p.cmd(
            now,
            Command::SendDetached {
                bytes: request(&[0xBB]),
                timeout: Duration::from_secs(1),
                trace: None,
            },
        );
        assert_eq!(p.take_sent().len(), 1);
        p.cmd(now, Command::CallerGone);
        assert!(p.take_sent().is_empty(), "no Cancel of seq 2");
        assert_eq!(p.tx.in_flight(), 2);
        reply(&mut p, now, 2, &[]);
        assert_eq!(p.tx.in_flight(), 1, "its answer frees the seq");
    }

    /// A `Cancel` doesn't overtake its request where messages wait by priority: it has the request's own.
    #[test]
    fn a_cancel_has_the_priority_of_its_request() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect_with(&mut p, now, true);
        let priorities = [Priority::LOWEST, Priority::URGENT];
        let mut answers = vec![];
        for priority in priorities {
            let (done_tx, done_rx) = oneshot::channel();
            p.cmd(
                now,
                Command::SendMessage {
                    bytes: request_at(priority, &[0]),
                    done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                    trace: None,
                },
            );
            assert_eq!(p.take_sent().len(), 1);
            answers.push(done_rx);
        }
        // the caller of the first goes away, the second times out
        drop(answers.remove(0));
        p.cmd(now, Command::CallerGone);
        let mut cancels = p.take_sent();
        p.timers(now + Duration::from_secs(1));
        cancels.extend(p.take_sent());
        assert!(matches!(
            answers[0].try_recv(),
            Ok(Err(crate::Error::Timeout))
        ));
        let sent: Vec<Priority> = cancels.iter().map(|s| s.priority).collect();
        assert_eq!(sent, priorities);
        for (cancel, priority) in cancels.iter().zip(priorities) {
            let read = ww_client_server::Request::peek_priority(&cancel.payload);
            assert_eq!(read, Ok(priority), "the device reads the same one");
        }
    }

    fn reply(p: &mut Pair, now: Instant, seq: u32, data: &[u8]) {
        let event = ww_client_server::Event {
            seq: wire_weaver::shrink_wrap::UVlq32(seq),
            result: Ok(ww_client_server::EventKind::Value {
                data: wire_weaver::shrink_wrap::tail_bytes::TailBytes(data),
            }),
        };
        let mut buf = [0u8; 32];
        let bytes =
            wire_weaver::shrink_wrap::SerializeShrinkWrap::to_ww_bytes(&event, &mut buf).unwrap();
        p.feed_from_device(now, &Message::Data { channel: 2, bytes });
    }

    /// Data0 is a host's and Data1 is Chorus: neither is an answer, and Data2 keeps working.
    #[test]
    fn data0_and_data1_are_dropped() {
        let now = Instant::now();
        let mut p = Pair::new();
        let mut connected = connect(&mut p, now);
        assert!(connected.try_recv().unwrap().result.is_ok());
        let (done_tx, _done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xAA]),
                done_tx: Some((done_tx.into(), Duration::from_secs(5))),
                trace: None,
            },
        );
        assert_eq!(p.take_sent().len(), 1);
        assert_eq!(p.tx.in_flight(), 1);
        let event = ww_client_server::Event {
            seq: wire_weaver::shrink_wrap::UVlq32(1),
            result: Ok(ww_client_server::EventKind::Value {
                data: wire_weaver::shrink_wrap::tail_bytes::TailBytes(&[]),
            }),
        };
        let mut buf = [0u8; 32];
        let bytes =
            wire_weaver::shrink_wrap::SerializeShrinkWrap::to_ww_bytes(&event, &mut buf).unwrap();
        for channel in [0, 1] {
            p.feed_from_device(now, &Message::Data { channel, bytes });
            assert_eq!(p.tx.in_flight(), 1, "channel {channel} is not an answer");
        }
        reply(&mut p, now, 1, &[]);
        assert_eq!(p.tx.in_flight(), 0, "Data2 still answers");
    }

    /// A live handover's holder side (CLT-44): paused, nothing goes out and requests are held; relinked over the
    /// tunnel, a new link setup with the hub (new token) keeps the request in flight and its waiter, the connection
    /// isn't reported again, and the held request goes out with the next seq once the link is up.
    #[test]
    fn pause_and_relink_keep_requests() {
        let now = Instant::now();
        let mut p = Pair::new();
        let mut connected = connect(&mut p, now);
        assert!(connected.try_recv().unwrap().result.is_ok());
        let (done_tx, mut done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xAA]),
                done_tx: Some((done_tx.into(), Duration::from_secs(5))),
                trace: None,
            },
        );
        assert_eq!(p.take_sent()[0].payload, [1, 0xAA]);
        assert!(p.tx.pause(now));
        p.settle(now);
        assert_eq!(p.tx.poll_timeout(), None, "no pings while paused");
        let part = p.tx.link_part();
        assert_eq!(part.in_flight, [1]);
        assert_eq!(part.next_seq, 2);
        let old_token = part.token;
        let (held_tx, mut held_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xBB]),
                done_tx: Some((held_tx.into(), Duration::from_secs(5))),
                trace: None,
            },
        );
        assert!(p.take_sent().is_empty(), "held while paused");

        p.tx.relink(now);
        p.settle(now);
        assert_ne!(p.tx.token(), old_token);
        assert_eq!(kinds(&p.take_sent()), [Kind::Nop, Kind::Hello]);
        p.feed_from_device(now, &device_hello(p.tx.token()));
        p.feed_from_device(now, &device_info(p.tx.token()));
        assert_eq!(kinds(&p.take_sent()), [Kind::LinkSetup]);
        p.feed_from_device(
            now,
            &Message::LinkReady {
                token: p.tx.token(),
            },
        );
        let sent = p.take_sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].payload, [2, 0xBB], "the held request, next seq");
        // the request from before the handover is answered through the tunnel
        reply(&mut p, now, 1, &[1]);
        assert_eq!(done_rx.try_recv().unwrap().unwrap(), [1]);
        reply(&mut p, now, 2, &[2]);
        assert_eq!(held_rx.try_recv().unwrap().unwrap(), [2]);
        assert!(!p.rx_exited && p.tx_exit.is_none());

        // a pause that didn't lead anywhere: resumed on the same medium
        assert!(p.tx.pause(now));
        p.tx.resume(now);
        assert!(p.tx.poll_timeout().is_some(), "pinging again");
    }

    /// The hub's side (CLT-44): an adopted link is up as soon as the medium is, without link setup, with the other
    /// program's seqs reserved and their answers going to the forward sink.
    #[test]
    fn adopted_link_is_up_at_once() {
        use crate::event_loop::command::{Adopted, ForwardTag, Forwarded};
        let now = Instant::now();
        let mut p = Pair::new();
        let (sink_tx, mut sink) = mpsc::unbounded_channel();
        p.cmd(
            now,
            Command::ForwardSink {
                sink: Box::new(sink_tx),
            },
        );
        let Message::DeviceInfo(info) = device_info(42) else {
            unreachable!()
        };
        p.cmd(
            now,
            Command::Adopt {
                adopted: Box::new(Adopted {
                    token: 42,
                    device_info: info.make_owned(),
                    ping_in: Duration::from_millis(100),
                    last_rx_ago: Duration::from_millis(5),
                    next_seq: 2,
                    in_flight: vec![1, 2],
                    full_only: vec![],
                    forwards: vec![(1, 77), (2, 78)],
                    forward_timeout: Duration::from_secs(60),
                    medium: crate::adopt::MediumResidualOwned {
                        kind: crate::adopt::MediumKindOwned::UsbSim,
                        bytes: vec![],
                    },
                }),
            },
        );
        let (connected_tx, mut connected_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::Connect {
                handle: Box::new(()),
                max_seq: crate::DEFAULT_MAX_SEQ,
                max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN as u32,
                link_setup_timeout_ms: None,
                tap: None,
                client_meta: None,
                client_version: Box::new(crate::ClientApi::dynamic()),
                keep_streams_on_loss: false,
                peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
                connected_tx: Some(connected_tx),
                failed_tx: None,
            },
        );
        assert!(
            connected_rx.try_recv().is_err(),
            "not before the medium is up"
        );
        p.tx.handle(now, TxInput::TransportUp);
        p.settle(now);
        assert!(p.take_sent().is_empty(), "no link setup");
        let info = connected_rx.try_recv().unwrap().result.unwrap();
        assert_eq!(info.max_message_size, 512);
        assert_eq!(p.tx.poll_timeout(), Some(now + Duration::from_millis(100)));
        reply(&mut p, now, 2, &[9]);
        assert!(matches!(
            sink.try_recv().unwrap(),
            Forwarded::Reply {
                tag: 78,
                last: true,
                ..
            }
        ));
        // a new request takes a free seq
        p.cmd(
            now,
            Command::Forward {
                bytes: request(&[0xAA]),
                tag: ForwardTag::Answered(5),
                timeout: Duration::from_secs(1),
                check: None,
            },
        );
        assert_eq!(
            p.take_sent()[0].payload,
            [2, 0xAA],
            "1 is still in flight, 2 was freed"
        );
    }

    /// Forwarded requests (the hub, SRV-29) go out as they are with a seq of their own, every event answering one
    /// goes to the sink raw with its tag (stream data under the seq too, the last one frees the seq), events with seq
    /// 0 and loopback echoes as well.
    #[test]
    fn forward_raw_requests_and_events() {
        use crate::event_loop::command::{ForwardTag, Forwarded};
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);
        let (sink_tx, mut sink) = mpsc::unbounded_channel();
        p.cmd(
            now,
            Command::ForwardSink {
                sink: Box::new(sink_tx),
            },
        );
        p.cmd(
            now,
            Command::Forward {
                bytes: request(&[0xAA]),
                tag: ForwardTag::Answered(7),
                timeout: Duration::from_secs(1),
                check: None,
            },
        );
        let sent = p.take_sent();
        assert_eq!(sent[0].payload, [1, 0xAA]);
        assert_eq!(p.tx.in_flight(), 1);

        // introspection-like: stream data with the request's seq, then the answer
        let data = ww_client_server::Event {
            seq: wire_weaver::shrink_wrap::UVlq32(1),
            result: Ok(ww_client_server::EventKind::StreamData {
                path: wire_weaver::shrink_wrap::RefVec::Slice { slice: &[] },
                data: wire_weaver::shrink_wrap::tail_bytes::TailBytes(&[5]),
            }),
        };
        let mut buf = [0u8; 32];
        let bytes =
            wire_weaver::shrink_wrap::SerializeShrinkWrap::to_ww_bytes(&data, &mut buf).unwrap();
        let data_bytes = bytes.to_vec();
        p.feed_from_device(now, &Message::Data { channel: 2, bytes });
        match sink.try_recv().unwrap() {
            Forwarded::Reply { tag, event, last } => {
                assert_eq!((tag, last), (7, false));
                assert_eq!(event, data_bytes);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(p.tx.in_flight(), 1, "not answered yet");
        reply(&mut p, now, 1, &[9]);
        assert!(matches!(
            sink.try_recv().unwrap(),
            Forwarded::Reply {
                tag: 7,
                last: true,
                ..
            }
        ));
        assert_eq!(p.tx.in_flight(), 0, "answered, seq freed");

        // unanswered: seq 0, nothing expected
        p.cmd(
            now,
            Command::Forward {
                bytes: request(&[0xBB]),
                tag: ForwardTag::Unanswered(9),
                timeout: Duration::from_secs(1),
                check: None,
            },
        );
        assert_eq!(p.take_sent()[0].payload, [0, 0xBB]);

        // seq 0 events go to the sink, not to the client's own streams
        reply(&mut p, now, 0, &[1]);
        assert!(matches!(sink.try_recv().unwrap(), Forwarded::Event(_)));

        // a timed out forward is reported
        p.cmd(
            now,
            Command::Forward {
                bytes: request(&[0xCC]),
                tag: ForwardTag::Answered(8),
                timeout: Duration::from_secs(1),
                check: None,
            },
        );
        p.timers(now + Duration::from_secs(1));
        assert!(matches!(
            sink.try_recv().unwrap(),
            Forwarded::Failed {
                tag: 8,
                error: crate::Error::Timeout
            }
        ));

        // loopback echoes
        p.cmd(
            now,
            Command::ForwardLoopback {
                repeat: 1,
                seq: 3,
                data: vec![1, 2],
            },
        );
        assert_eq!(kinds(&p.take_sent()), [Kind::Data0, Kind::Loopback]);
        p.feed_from_device(
            now,
            &Message::DeviceLoopback {
                repeat: 0,
                seq: 3,
                data: &[1, 2],
            },
        );
        match sink.try_recv().unwrap() {
            Forwarded::Loopback(payload) => assert_eq!(payload, [0, 0, 0, 0, 3, 0, 0, 0, 1, 2]),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn seq_numbers_stay_small() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);

        let mut seqs = vec![];
        for _ in 0..200 {
            let (done_tx, _done_rx) = oneshot::channel();
            p.cmd(
                now,
                Command::SendMessage {
                    bytes: request(&[0xAA]),
                    done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                    trace: None,
                },
            );
            for sent in p.take_sent() {
                seqs.push(ww_client_server::Request::peek_seq(&sent.payload).unwrap());
            }
        }
        // all 127 single-byte seqs are in flight, only then bigger ones are used
        assert_eq!(seqs, (1..=200).collect::<Vec<u32>>());
    }

    /// All seqs in flight: a request waits for one instead of failing, and goes out (in order) once a reply frees
    /// one, even when the caller sends it right after being woken by that reply.
    #[test]
    fn request_waits_for_a_free_seq() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);
        p.tx.max_seq = 1;
        let mut done = vec![];
        for payload in [0xA1, 0xA2, 0xA3] {
            let (done_tx, done_rx) = oneshot::channel();
            p.cmd(
                now,
                Command::SendMessage {
                    bytes: request(&[payload]),
                    done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                    trace: None,
                },
            );
            done.push(done_rx);
        }
        let sent = p.take_sent();
        assert_eq!(sent.len(), 1, "only one seq");
        assert_eq!(
            ww_client_server::Request::peek_seq(&sent[0].payload).unwrap(),
            1
        );
        for (i, mut done_rx) in done.into_iter().enumerate() {
            reply(&mut p, now, 1, &[i as u8]);
            assert_eq!(done_rx.try_recv().unwrap().unwrap(), [i as u8]);
            let sent = p.take_sent();
            if i < 2 {
                assert_eq!(sent.len(), 1, "the next waiting request goes out");
                assert_eq!(sent[0].payload.last(), Some(&(0xA2 + i as u8)));
            }
        }
    }

    #[test]
    fn oversized_request_is_rejected_locally() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);
        let (done_tx, mut done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0; 512]), // device said 512, + 1 byte of seq
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        assert!(p.take_sent().is_empty());
        assert!(done_rx.try_recv().unwrap().is_err());
        assert!(p.tx.in_flight() == 0);
    }

    /// The other side closes the medium in answer to our `Disconnect` before rx hears tx's `Stop`: an end asked for,
    /// not a lost link (no error, and streams aren't kept for a reconnect).
    #[test]
    fn medium_closed_after_our_disconnect_is_not_a_lost_link() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);
        p.tx.handle(
            now,
            TxInput::Command(Command::DisconnectAndExit {
                disconnected_tx: None,
                reason: DisconnectReason::RequestByUser,
            }),
        );
        while let Some(o) = p.tx.poll_output() {
            if let TxOutput::ToRx(m) = o {
                if matches!(m, ToRx::Stop(_)) {
                    break;
                }
                p.rx.handle(now, RxInput::FromTx(m));
            }
        }
        p.rx.handle(
            now,
            RxInput::TransportError("closed by the other side".into()),
        );
        let mut gone = None;
        while let Some(o) = p.rx.poll_output() {
            if let RxOutput::ToTx(ToTx::PeerGone(r)) = o {
                gone = Some(r);
            }
        }
        assert!(
            matches!(gone, Some(Ok(EventLoopExitReason::DisconnectCommand))),
            "{gone:?}"
        );
    }

    #[test]
    fn disconnect_from_device() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);
        p.feed_from_device(
            now,
            &Message::Disconnect {
                from: Role::Device,
                reason: DisconnectReason::RequestByUser,
            },
        );
        assert!(
            p.take_sent().is_empty(),
            "no Disconnect back to a device that disconnected"
        );
        assert!(p.rx_exited);
        assert!(matches!(
            p.tx_exit,
            Some(Ok(EventLoopExitReason::DisconnectFromDevice(
                DisconnectReason::RequestByUser
            )))
        ));
    }

    #[test]
    fn disconnect_command_sends_disconnect_then_both_exit() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect(&mut p, now);
        p.cmd(
            now,
            Command::DisconnectAndExit {
                disconnected_tx: None,
                reason: DisconnectReason::RequestByUser,
            },
        );
        assert_eq!(kinds(&p.take_sent()), [Kind::Disconnect]);
        assert!(p.rx_exited);
        assert!(matches!(
            p.tx_exit,
            Some(Ok(EventLoopExitReason::DisconnectCommand))
        ));
    }

    /// Rx unblocks the user before LinkReady reaches tx, so a request can arrive at tx during link setup.
    fn connect_until_link_setup(p: &mut Pair, now: Instant) {
        connect_until_link_setup_with(p, now, 0, false);
    }

    /// [connect_until_link_setup] to a device that takes `rx_frames` frames of requests at a time, and reads request
    /// contexts when `request_context`.
    fn connect_until_link_setup_with(
        p: &mut Pair,
        now: Instant,
        rx_frames: u8,
        request_context: bool,
    ) {
        p.cmd(
            now,
            Command::Connect {
                handle: Box::new(()),
                max_seq: crate::DEFAULT_MAX_SEQ,
                max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN as u32,
                link_setup_timeout_ms: None,
                tap: None,
                client_meta: None,
                client_version: Box::new(crate::ClientApi::dynamic()),
                keep_streams_on_loss: false,
                peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
                connected_tx: None,
                failed_tx: None,
            },
        );
        p.tx.handle(now, TxInput::TransportUp);
        p.settle(now);
        p.feed_from_device(now, &device_hello(p.tx.token()));
        let Message::DeviceInfo(info) = device_info_with(p.tx.token(), request_context) else {
            unreachable!("a DeviceInfo")
        };
        p.feed_from_device(now, &Message::DeviceInfo(DeviceInfo { rx_frames, ..info }));
        assert_eq!(
            kinds(&p.take_sent()),
            [Kind::Nop, Kind::Hello, Kind::LinkSetup]
        );
    }

    #[test]
    fn request_during_link_setup_is_sent_when_up() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect_until_link_setup(&mut p, now);
        let (done_tx, mut done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xAA]),
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        assert!(p.take_sent().is_empty(), "held until the link is up");
        assert!(done_rx.try_recv().is_err(), "not failed either");

        p.feed_from_device(
            now,
            &Message::LinkReady {
                token: p.tx.token(),
            },
        );
        let sent = p.take_sent();
        assert_eq!(kinds(&sent), [Kind::Data0]);
        assert_eq!(sent[0].payload, [1, 0xAA]);
        assert_eq!(p.tx.in_flight(), 1);
    }

    /// A loopback test asked for while link setup is still going on (`connect()` returned before LinkReady reached
    /// tx) starts once the link is up, instead of failing with "not connected".
    #[test]
    fn loopback_test_during_link_setup_starts_when_up() {
        use crate::event_loop::command::TestProgress;
        let now = Instant::now();
        let mut p = Pair::new();
        connect_until_link_setup(&mut p, now);
        let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
        p.cmd(
            now,
            Command::LoopbackTest {
                test_duration: Duration::from_millis(100),
                packet_size: Some(20),
                params: Default::default(),
                progress_tx,
            },
        );
        assert!(progress_rx.try_recv().is_err(), "held, not failed");
        p.feed_from_device(
            now,
            &Message::LinkReady {
                token: p.tx.token(),
            },
        );
        assert!(matches!(
            progress_rx.try_recv(),
            Ok(TestProgress::TestStarted("loopback"))
        ));
        assert_eq!(kinds(&p.take_sent()), [Kind::Loopback]);
    }

    #[test]
    fn request_held_during_failed_link_setup_is_failed() {
        let now = Instant::now();
        let mut p = Pair::new();
        connect_until_link_setup(&mut p, now);
        let (done_tx, mut done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xAA]),
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        p.feed_from_device(
            now,
            &Message::Disconnect {
                from: Role::Device,
                reason: DisconnectReason::IncompatibleVersion,
            },
        );
        assert!(p.tx_exit.is_some());
        assert!(matches!(
            done_rx.try_recv().unwrap(),
            Err(crate::Error::Disconnected)
        ));
    }

    #[test]
    fn link_setup_retries_then_fails() {
        let mut p = Pair::new();
        let start = Instant::now();
        // transport's default, 1 s here: retries back off (50, 100, 200, 250, 250 ms), nothing is re-sent at the deadline
        let waits = [50, 100, 200, 250, 250];
        link_setup_retries_until_fail(&mut p, start, None, &waits, 1000);
    }

    #[test]
    fn link_setup_timeout_override_stretches_the_budget() {
        let mut p = Pair::new();
        let start = Instant::now();
        // 10 s: first retry after 500 ms, then 1 s, 2 s, 2.5 s, 2.5 s, deadline 1.5 s after the last one
        let waits = [500, 1000, 2000, 2500, 2500];
        link_setup_retries_until_fail(&mut p, start, NonZeroU32::new(10_000), &waits, 10_000);
    }

    #[test]
    fn link_setup_answer_in_time_with_slow_transport() {
        // 17 ms per write through a probe: an answer after 3 s is fine with the RTT budget, not with USB's
        let start = Instant::now();
        let mut p = Pair::new();
        let (connected_tx, mut connected_rx) = oneshot::channel();
        connect_with_timeout(&mut p, start, NonZeroU32::new(10_000), Some(connected_tx));
        p.tx.handle(start, TxInput::TransportUp);
        p.settle(start);
        p.take_sent();
        let mut now = start;
        for wait in [500, 1000, 1500] {
            now += Duration::from_millis(wait);
            p.timers(now);
            assert!(p.tx_exit.is_none());
        }
        p.take_sent();
        p.feed_from_device(now, &device_hello(p.tx.token()));
        p.feed_from_device(now, &device_info(p.tx.token()));
        assert_eq!(kinds(&p.take_sent()), [Kind::LinkSetup]);
        assert!(p.tx_exit.is_none());
        assert!(connected_rx.try_recv().is_err(), "waits for LinkReady");
    }

    /// Warnings and errors logged while `f` runs, by level and message.
    pub(crate) fn warnings(f: impl FnOnce()) -> Vec<(tracing::Level, String)> {
        use tracing_subscriber::layer::SubscriberExt;

        struct Warnings(std::sync::Arc<std::sync::Mutex<Vec<(tracing::Level, String)>>>);
        struct Message<'a>(&'a mut String);
        impl tracing::field::Visit for Message<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    *self.0 = format!("{value:?}");
                }
            }
        }
        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Warnings {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                let level = *event.metadata().level();
                if level <= tracing::Level::WARN {
                    let mut message = String::new();
                    event.record(&mut Message(&mut message));
                    self.0.lock().unwrap().push((level, message));
                }
            }
        }
        let seen = std::sync::Arc::default();
        let subscriber =
            tracing_subscriber::registry().with(Warnings(std::sync::Arc::clone(&seen)));
        tracing::subscriber::with_default(subscriber, f);
        std::mem::take(&mut *seen.lock().unwrap())
    }

    /// A slow device: the hellos resent in its first second and the answers to them are logged at debug level, one
    /// warning names the device once it is a second late, nothing more.
    #[test]
    fn a_slow_device_is_warned_about_once_by_name() {
        let start = Instant::now();
        let mut p = Pair::new();
        let logged = warnings(|| {
            p.cmd(start, Command::Device("usb:1-4 \"Slow\"".into()));
            connect_with_timeout(&mut p, start, NonZeroU32::new(10_000), None);
            p.tx.handle(start, TxInput::TransportUp);
            p.settle(start);
            let mut now = start;
            // resends after 0.5 s, 1.5 s (late), 3.5 s
            for wait in [500, 1000, 2000] {
                now += Duration::from_millis(wait);
                p.timers(now);
            }
            assert_eq!(p.take_sent().len(), 8, "3 resends of Nop and Hello");
            for _ in 0..3 {
                p.feed_from_device(now, &device_hello(p.tx.token()));
                p.feed_from_device(now, &device_info(p.tx.token()));
            }
            assert_eq!(kinds(&p.take_sent()), [Kind::LinkSetup]);
            p.feed_from_device(
                now,
                &Message::LinkReady {
                    token: p.tx.token(),
                },
            );
            p.feed_from_device(now, &device_hello(p.tx.token()));
            p.feed_from_device(now, &device_info(p.tx.token()));
        });
        assert!(p.tx_exit.is_none());
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert_eq!(logged[0].0, tracing::Level::WARN);
        assert!(
            logged[0]
                .1
                .starts_with("usb:1-4 \"Slow\": no answer to the hello after 1.5s"),
            "{logged:?}"
        );
    }

    /// A hello of another session once the link is up, as from a device that restarted, is still a warning.
    #[test]
    fn a_hello_of_another_session_is_warned_about() {
        let now = Instant::now();
        let mut p = Pair::new();
        let _connected = connect(&mut p, now);
        let logged = warnings(|| p.feed_from_device(now, &device_hello(p.tx.token() ^ 1)));
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert!(logged[0].1.starts_with("unexpected hello"), "{logged:?}");
    }

    fn connect_with_timeout(
        p: &mut Pair,
        now: Instant,
        link_setup_timeout_ms: Option<NonZeroU32>,
        connected_tx: Option<oneshot::Sender<ConnectionInfo>>,
    ) {
        p.cmd(
            now,
            Command::Connect {
                handle: Box::new(()),
                max_seq: crate::DEFAULT_MAX_SEQ,
                max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN as u32,
                link_setup_timeout_ms,
                tap: None,
                client_meta: None,
                client_version: Box::new(crate::ClientApi::dynamic()),
                keep_streams_on_loss: false,
                peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
                connected_tx,
                failed_tx: None,
            },
        );
    }

    #[test]
    fn a_device_that_never_gets_ready_fails_link_setup() {
        let mut p = Pair::new();
        let now = Instant::now();
        connect_until_link_setup(&mut p, now);
        let deadline = now + Duration::from_secs(1);
        assert_eq!(p.tx.poll_timeout(), Some(deadline));
        p.timers(deadline);
        let Some(Err(e)) = &p.tx_exit else {
            panic!("link setup goes on")
        };
        let e = e.downcast_ref::<crate::Error>();
        assert!(matches!(e, Some(crate::Error::LinkSetupTimeout)), "{e:?}");
        assert!(p.rx_exited);
    }

    fn link_setup_retries_until_fail(
        p: &mut Pair,
        start: Instant,
        timeout_ms: Option<NonZeroU32>,
        waits_ms: &[u64],
        deadline_ms: u64,
    ) {
        let (connected_tx, mut connected_rx) = oneshot::channel();
        connect_with_timeout(p, start, timeout_ms, Some(connected_tx));
        p.tx.handle(start, TxInput::TransportUp);
        p.settle(start);
        p.take_sent();
        let mut now = start;
        for wait in waits_ms {
            assert_eq!(
                p.tx.poll_timeout(),
                Some(now + Duration::from_millis(*wait))
            );
            now += Duration::from_millis(*wait);
            p.timers(now);
            assert_eq!(kinds(&p.take_sent()), [Kind::Nop, Kind::Hello]);
            assert!(p.tx_exit.is_none());
        }
        // last wait ends at the deadline without another request
        assert_eq!(
            p.tx.poll_timeout(),
            Some(start + Duration::from_millis(deadline_ms))
        );
        now = start + Duration::from_millis(deadline_ms);
        p.timers(now);
        assert!(p.take_sent().is_empty());
        assert!(matches!(p.tx_exit, Some(Err(_))));
        assert!(p.rx_exited);
        // rx held connected_tx and reports the failure
        assert!(connected_rx.try_recv().unwrap().result.is_err());
    }

    #[test]
    fn incompatible_version_fails_connection() {
        // the device (0.1.3 at w1.0) is on another wire line than the client: refused before LinkSetup, naming both
        let (p, mut connected_rx) = connect_at(VersionOwned::new(0, 1, 3), WireVersion::new(2, 0));
        assert!(p.sent.is_empty(), "no LinkSetup to an incompatible device");
        assert!(p.pair.rx_exited);
        assert!(matches!(p.pair.tx_exit, Some(Err(_))));
        let e = connected_rx.try_recv().unwrap().result.unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("at wire w1.0") && e.contains("at wire w2.0"),
            "{e}"
        );
    }

    /// Link setup decides on the wire line (EVO-25): a client after a crate breaking bump (0.2.0, a Rust-only break
    /// like EVO-22's trailing argument with a default) on the device's line connects, and says its wire version.
    #[test]
    fn crate_breaking_bump_on_the_same_line_connects() {
        let (p, _connected_rx) = connect_at(VersionOwned::new(0, 2, 0), WireVersion::new(1, 4));
        assert!(!p.pair.rx_exited);
        let setup = p
            .sent
            .iter()
            .find(|s| s.kind == Kind::LinkSetup)
            .expect("LinkSetup to a device on the same line");
        let Ok(Message::LinkSetup(setup)) = Message::decode(Kind::LinkSetup as u8, &setup.payload)
        else {
            panic!()
        };
        assert_eq!(setup.host_user_wire, Some(WireVersion::new(1, 4)));
        assert_eq!(setup.host_user_version.version.minor.0, 2);
    }

    /// A host with clients of two lines (EVO-28), `test` 0.5.0 at w2.4 and 0.2.0 at w1.3, connects to the w1.0
    /// device and sends it the version of its line-1 client.
    #[test]
    fn host_of_two_lines_connects_on_the_devices_line() {
        let mut client = crate::ClientApi::generated(
            FullVersionOwned::new("test".into(), VersionOwned::new(0, 5, 0)),
            WireVersion::new(2, 4),
        );
        client
            .other_lines
            .push((VersionOwned::new(0, 2, 0), WireVersion::new(1, 3)));
        let (p, _connected_rx) = connect_as(client);
        assert!(!p.pair.rx_exited);
        let setup = p
            .sent
            .iter()
            .find(|s| s.kind == Kind::LinkSetup)
            .expect("LinkSetup to a device on one of the host's lines");
        let Ok(Message::LinkSetup(setup)) = Message::decode(Kind::LinkSetup as u8, &setup.payload)
        else {
            panic!()
        };
        assert_eq!(setup.host_user_wire, Some(WireVersion::new(1, 3)));
        assert_eq!(setup.host_user_version.version.minor.0, 2);
    }

    /// A host of lines 2 and 3 refuses the w1.0 device before LinkSetup, naming all its lines.
    #[test]
    fn host_of_two_lines_refuses_a_third() {
        let mut client = crate::ClientApi::generated(
            FullVersionOwned::new("test".into(), VersionOwned::new(0, 5, 0)),
            WireVersion::new(3, 0),
        );
        client
            .other_lines
            .push((VersionOwned::new(0, 4, 0), WireVersion::new(2, 1)));
        let (p, mut connected_rx) = connect_as(client);
        assert!(
            p.sent.is_empty(),
            "no LinkSetup to a device on another line"
        );
        let e = connected_rx.try_recv().unwrap().result.unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("at wire w1.0")
                && e.contains("at wires w3.0, w2.1")
                && e.contains("still has a client of line 1"),
            "{e}"
        );
    }

    struct Connected {
        pair: Pair,
        /// What tx sent after the device's DeviceInfo
        sent: Vec<Sent>,
    }

    /// A client of `test` `version` at `wire` through link setup up to the device's DeviceInfo (`test` 0.1.3 at w1.0).
    fn connect_at(
        version: VersionOwned,
        wire: WireVersion,
    ) -> (Connected, oneshot::Receiver<ConnectionInfo>) {
        connect_as(crate::ClientApi::generated(
            FullVersionOwned::new("test".into(), version),
            wire,
        ))
    }

    /// [connect_at] with a client speaking `client`.
    fn connect_as(client: crate::ClientApi) -> (Connected, oneshot::Receiver<ConnectionInfo>) {
        let now = Instant::now();
        let mut p = Pair::new();
        let (connected_tx, connected_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::Connect {
                handle: Box::new(()),
                max_seq: crate::DEFAULT_MAX_SEQ,
                max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN as u32,
                link_setup_timeout_ms: None,
                tap: None,
                client_meta: None,
                client_version: Box::new(client),
                keep_streams_on_loss: false,
                peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
                connected_tx: Some(connected_tx),
                failed_tx: None,
            },
        );
        p.tx.handle(now, TxInput::TransportUp);
        p.settle(now);
        p.take_sent();
        p.feed_from_device(now, &device_hello(p.tx.token()));
        p.feed_from_device(now, &device_info(p.tx.token()));
        let sent = p.take_sent();
        (Connected { pair: p, sent }, connected_rx)
    }

    /// Loopback test runs on tx, echoes reach it through rx, other requests wait until it is over.
    #[test]
    fn loopback_test_holds_requests_and_gets_echoes() {
        use crate::event_loop::command::TestProgress;
        let now = Instant::now();
        let mut p = Pair::new();
        let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
        p.cmd(
            now,
            Command::LoopbackTest {
                test_duration: Duration::from_millis(100),
                packet_size: Some(20),
                params: Default::default(),
                progress_tx,
            },
        );
        assert!(matches!(
            progress_rx.try_recv(),
            Ok(TestProgress::FatalError(_))
        ));

        connect(&mut p, now);
        let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
        p.cmd(
            now,
            Command::LoopbackTest {
                test_duration: Duration::from_millis(100),
                packet_size: Some(20),
                params: Default::default(),
                progress_tx,
            },
        );
        assert!(matches!(
            progress_rx.try_recv(),
            Ok(TestProgress::TestStarted("loopback"))
        ));
        let sent = p.take_sent();
        assert_eq!(kinds(&sent), [Kind::Loopback]);
        assert_eq!(sent[0].payload.len(), 20);
        let Message::Loopback { repeat, seq, data } =
            Message::decode(Kind::Loopback as u8, &sent[0].payload).unwrap()
        else {
            panic!()
        };
        assert_eq!(repeat, 1);

        let (done_tx, _done_rx) = oneshot::channel();
        p.cmd(
            now,
            Command::SendMessage {
                bytes: request(&[0xAA]),
                done_tx: Some((done_tx.into(), Duration::from_secs(1))),
                trace: None,
            },
        );
        assert!(p.take_sent().is_empty(), "held while the test runs");

        // the echo goes rx -> tx -> test, which sends the next one
        let data = data.to_vec();
        p.feed_from_device(
            now,
            &Message::DeviceLoopback {
                repeat: 0,
                seq,
                data: &data,
            },
        );
        assert_eq!(kinds(&p.take_sent()), [Kind::Loopback]);

        // link down: the test is aborted
        p.feed_from_device(
            now,
            &Message::Disconnect {
                from: Role::Device,
                reason: DisconnectReason::RequestByUser,
            },
        );
        let mut last = None;
        while let Ok(m) = progress_rx.try_recv() {
            last = Some(m);
        }
        assert!(matches!(last, Some(TestProgress::FatalError(_))));
        assert!(progress_rx.try_recv().is_err());
    }

    /// Rx half of a transport over a channel of whole messages.
    struct ChanRx {
        ch: mpsc::Receiver<(u8, Vec<u8>)>,
        last: (u8, Vec<u8>),
    }

    impl MessageRx for ChanRx {
        async fn read_message(&mut self) -> Result<(u8, &[u8]), String> {
            self.last = self.ch.recv().await.ok_or("closed")?;
            Ok((self.last.0, &self.last.1))
        }
    }

    crate::event_loop::medium::other_medium!(rx: ChanRx;);

    /// Tx hands over the rx half and sends TransportUp right after, so both are ready when rx wakes up
    /// in its select!. The rx half must not be dropped whichever one rx picks first (tokio::select! is
    /// random), this used to close the USB IN endpoint on about every second connection.
    #[tokio::test]
    async fn rx_half_survives_transport_up_arriving_together() {
        for _ in 0..64 {
            let (msg_tx, msg_rx) = mpsc::channel(4);
            let (rx_half_tx, rx_half_rx) = oneshot::channel();
            let (to_rx_tx, to_rx_rx) = mpsc::unbounded_channel();
            let (to_tx_tx, mut to_tx_rx) = mpsc::unbounded_channel();
            let (_ctl_tx, ctl_rx) = mpsc::unbounded_channel();
            let task = tokio::spawn(rx_task(rx_half_rx, to_rx_rx, to_tx_tx, ctl_rx));
            // let rx park in its select!, then make both branches ready at once, as tx does on Connect
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            let link = crate::tap::ClientTap::default();
            assert!(
                rx_half_tx
                    .send((
                        ChanRx {
                            ch: msg_rx,
                            last: (0, vec![]),
                        }
                        .into(),
                        link.clone()
                    ))
                    .is_ok()
            );
            to_rx_tx
                .send(ToRx::TransportUp {
                    client_version: Box::new(crate::ClientApi::dynamic()),
                    host_max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN,
                    token: 1,
                    connected_tx: None,
                    link,
                    keep_streams_on_loss: false,
                    peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
                    holds: Default::default(),
                })
                .unwrap();

            let mut scratch = [0u8; 256];
            for msg in [device_hello(1), device_info(1)] {
                let (kind, payload) = msg.encode(&mut scratch).unwrap();
                msg_tx
                    .send((kind, payload.to_vec()))
                    .await
                    .expect("rx half was dropped");
            }
            let to_tx = tokio::time::timeout(Duration::from_secs(1), to_tx_rx.recv())
                .await
                .expect("rx is not reading from the transport");
            assert!(matches!(to_tx, Some(ToTx::DeviceInfo(_))));

            to_rx_tx.send(ToRx::Stop(None)).unwrap();
            task.await.unwrap();
        }
    }
}
