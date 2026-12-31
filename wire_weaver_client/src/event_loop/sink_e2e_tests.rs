//! Credit sinks (API-34) resumed end to end: the host's event loop and [Sink] against a hand-written device
//! ([ww_device::Server] with `ww_stream`'s [SinkCredit], answering like generated code), with real framers over an
//! in-memory packet pipe. A reconnect with `disconnect().keep_streams()` in the middle of a transfer, a restarted
//! host continuing from a saved cursor, a device that lost the session, a late duplicate open.

use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use wire_weaver::shrink_wrap::tail_bytes::{TailBytes, TailBytesOwned};
use wire_weaver::shrink_wrap::{
    DeserializeShrinkWrap, Error as ShrinkWrapError, RefVec, SerializeShrinkWrap, UVlq32, UVlq64,
};
use wire_weaver::{EventOut, WireWeaverAsyncApiBackend};
use ww_client_server::{
    Event, EventKind, PathKind, PathKindOwned, Request, RequestKind, StreamSideband,
};
use ww_device::{LinkConfig, LinkEvent};
use ww_si::Bytes;
use ww_stream::StreamCursor;
use ww_stream::sink::SinkCredit;
use ww_version::{
    ApiHashPair, CompactVersion, FullVersion, FullVersionOwned, GlobalTypeId, Version, VersionOwned,
};

use super::device_e2e_tests::{
    DevSink, DevSource, HostRx, HostTx, PACKET, Packet, PipeTransport, RxFramer, TokioClock,
    TxFramer,
};
use crate::event_loop::command::{Command, EventLoopResidual};
use crate::event_loop::transport::Opened as TransportOpened;
use crate::{Commander, Sink, StreamError};

const CAPACITY: u32 = 512;
const CHUNK: usize = 50;
const SINK: u32 = 0;

/// Device state that outlives a connection, like a firmware's while the link goes and comes back
struct Dev {
    credit: SinkCredit,
    /// Bytes accepted, in order
    got: Vec<u8>,
    /// Writes are lost on the way once this many bytes arrived, until the link goes
    lose_from: Option<usize>,
    /// This many writes, the next ones, are lost on the way
    writes_to_lose: usize,
    /// The next open is lost on the way, which this tells
    open_to_lose: Option<oneshot::Sender<()>>,
}

impl Dev {
    fn new() -> Box<Self> {
        Box::new(Dev {
            credit: SinkCredit::new(CAPACITY).with_threshold(CAPACITY / 2),
            got: vec![],
            lose_from: None,
            writes_to_lose: 0,
            open_to_lose: None,
        })
    }

    /// The device reboots: the session is gone, what it got stays for the test to look at.
    fn reboot(&mut self) {
        self.credit = SinkCredit::new(CAPACITY).with_threshold(CAPACITY / 2);
    }
}

async fn send_sideband(out: &mut impl EventOut, sideband: StreamSideband) {
    let path = ww_client_server::resource_path([SINK]);
    // a lost Ack is recovered by the host's next Query
    let _ = out
        .send_event(&Event {
            seq: UVlq32(0),
            result: Ok(EventKind::StreamSideband {
                path: RefVec::Slice { slice: &path },
                sideband,
            }),
        })
        .await;
}

/// Answers like generated server code for a `#[credit]` byte sink that consumes every write right away.
impl WireWeaverAsyncApiBackend for Dev {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        _origin: &wire_weaver::CallContext,
        out: &mut wire_weaver::EventQueue<'_, Self::Lock>,
        _medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        let request = Request::from_ww_bytes(data)?;
        match request.kind {
            RequestKind::StreamOpen {
                resume: Some(cursor),
                ..
            } => {
                if let Some(lost) = self.open_to_lose.take() {
                    _ = lost.send(());
                    return Ok(&[]);
                }
                let opened = self.credit.open(cursor);
                if let Some(sideband) = self.credit.take_ack() {
                    send_sideband(out, sideband).await;
                }
                let mut buf = [0u8; 64];
                let opened = opened
                    .to_wire(&[])
                    .with_capacity(Some(Bytes::new(UVlq32(self.credit.capacity()))))
                    .to_ww_bytes(&mut buf)?;
                return Event {
                    seq: UVlq32(request.seq.0),
                    result: Ok(EventKind::Value {
                        data: TailBytes(opened),
                    }),
                }
                .to_ww_bytes(scratch);
            }
            RequestKind::StreamSideband {
                sideband: StreamSideband::Query { sent, .. },
            } => {
                if let Some(sideband) = self.credit.on_query(sent.0) {
                    send_sideband(out, sideband).await;
                }
            }
            RequestKind::StreamSideband {
                sideband: StreamSideband::Close,
            } => self.credit.close(),
            ref kind => {
                let Some((units, pos, data)) = kind.as_sink_write() else {
                    return Err(ShrinkWrapError::OutOfBoundsRev);
                };
                if self.writes_to_lose > 0 {
                    self.writes_to_lose -= 1;
                    return Ok(&[]);
                }
                if self.lose_from.is_some_and(|from| self.got.len() >= from) {
                    return Ok(&[]);
                }
                use ww_stream::sink::SinkVerdict;
                match self.credit.on_write(pos, units, data.len() as u32) {
                    SinkVerdict::Accept => {
                        self.got.extend_from_slice(data);
                        self.credit.free(data.len() as u32);
                        if let Some(sideband) = self.credit.take_ack() {
                            send_sideband(out, sideband).await;
                        }
                    }
                    SinkVerdict::Gap(Some(sideband)) | SinkVerdict::NoSession(Some(sideband)) => {
                        send_sideband(out, sideband).await
                    }
                    _ => {}
                }
            }
        }
        Ok(&[])
    }

    fn version(&self) -> FullVersion<'_> {
        FullVersion::new("test_api", Version::new(0, 3, 1))
    }
}

/// One connection of the device: serves until the host goes, the state stays.
async fn run_device(
    mut dev: Box<Dev>,
    to_host: mpsc::Sender<Packet>,
    from_host: mpsc::Receiver<Packet>,
) -> Box<Dev> {
    let mut tx_frame = [0u8; PACKET];
    let mut rx = ww_device::RxBuffer::<{ 2 * PACKET }, 1024>::new();
    let mut scratch = [0u8; 512];
    let mut event_scratch = [0u8; 512];
    let config = LinkConfig::new(
        FullVersion::new("test_api", Version::new(0, 3, 1)),
        crate::event_loop::device_e2e_tests::WIRE,
        ApiHashPair::empty(),
        Default::default(),
        CompactVersion::new(GlobalTypeId::new(513), 0, 2, 0),
    );
    let mut server = ww_device::Server::new(
        config,
        ww_device::FramedTx::new(DevSink(to_host), &mut tx_frame),
        ww_device::FramedRx::new(DevSource(from_host), rx.assembly_buf(PACKET)),
        TokioClock(tokio::time::Instant::now()),
        &mut scratch,
        &mut event_scratch,
    );
    loop {
        let ready = server.wait().await;
        if let Some(LinkEvent::Down(_)) = server.handle(ready, &mut *dev).await.map(|e| e.event) {
            dev.lose_from = None;
            return dev;
        }
    }
}

type DeviceTask = tokio::task::JoinHandle<Box<Dev>>;

/// Start an event loop on `cmd_rx` and connect it to the device over a new pipe; the residual comes back when it
/// exits, to start the next one on the same command channel (a reconnect).
async fn start_event_loop(
    dev: Box<Dev>,
    cmd_tx: &mpsc::Sender<Command>,
    cmd_rx: mpsc::Receiver<Command>,
) -> (DeviceTask, oneshot::Receiver<EventLoopResidual>) {
    let (host_to_dev_tx, host_to_dev_rx) = mpsc::channel::<Packet>(4);
    let (dev_to_host_tx, dev_to_host_rx) = mpsc::channel::<Packet>(64);
    let device = tokio::spawn(run_device(dev, dev_to_host_tx, host_to_dev_rx));
    tokio::spawn(crate::event_loop::core::worker(
        cmd_rx,
        PipeTransport(Some(TransportOpened {
            tx: HostTx {
                framer: TxFramer::new(PACKET),
                packets: host_to_dev_tx,
            },
            rx: HostRx {
                framer: RxFramer::new(crate::DEFAULT_MAX_MESSAGE_LEN + PACKET),
                packets: dev_to_host_rx,
            },
        })),
    ));
    let (connected_tx, connected_rx) = oneshot::channel();
    let (residual_tx, residual_rx) = oneshot::channel();
    cmd_tx
        .send(Command::Connect {
            handle: Box::new(()),
            max_seq: crate::DEFAULT_MAX_SEQ,
            max_message_len: crate::DEFAULT_MAX_MESSAGE_LEN as u32,
            link_setup_timeout_ms: None,
            tap: None,
            client_meta: None,
            client_version: Box::new(crate::ClientApi::generated(
                FullVersionOwned::new("test_api".into(), VersionOwned::new(0, 3, 0)),
                crate::event_loop::device_e2e_tests::WIRE,
            )),
            keep_streams_on_loss: false,
            peer_timeout: Some(ww_client_core::PEER_TIMEOUT),
            connected_tx: Some(connected_tx),
            failed_tx: Some(residual_tx),
        })
        .await
        .unwrap();
    let info = connected_rx.await.unwrap();
    assert!(info.result.is_ok(), "{:?}", info.result);
    (device, residual_rx)
}

/// A host connected to the device, its event loop can be restarted on the same commands (a reconnect).
struct Host {
    cmd: Commander,
    cmd_tx: mpsc::Sender<Command>,
    device: Option<DeviceTask>,
    residual: Option<oneshot::Receiver<EventLoopResidual>>,
}

impl Host {
    async fn connect(dev: Box<Dev>) -> Host {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(64);
        let (device, residual) = start_event_loop(dev, &cmd_tx, cmd_rx).await;
        Host {
            cmd: Commander::new(cmd_tx.clone()),
            cmd_tx,
            device: Some(device),
            residual: Some(residual),
        }
    }

    /// `disconnect().keep_streams()`: the link goes, the program goes on. Returns the device's state.
    async fn disconnect_keep(&mut self) -> Box<Dev> {
        self.cmd.disconnect().keep_streams().await.unwrap();
        let device = self.device.take().expect("connected");
        tokio::time::timeout(Duration::from_secs(2), device)
            .await
            .expect("device notices the link is gone")
            .unwrap()
    }

    /// Connect the same commander again (after [Self::disconnect_keep]).
    async fn reconnect(&mut self, dev: Box<Dev>) {
        let residual = self.residual.take().expect("disconnected").await.unwrap();
        let (device, residual) = start_event_loop(dev, &self.cmd_tx, residual.cmd_rx).await;
        self.device = Some(device);
        self.residual = Some(residual);
    }

    /// The host program exits: the device notices, keeps its state.
    async fn exits(self) -> Box<Dev> {
        let Host { cmd, device, .. } = self;
        tokio::task::spawn_blocking(move || drop(cmd))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), device.expect("connected"))
            .await
            .expect("device notices the host is gone")
            .unwrap()
    }

    async fn sink(&self) -> Sink<TailBytesOwned> {
        let path = ww_client_server::resource_path([SINK]);
        self.cmd
            .prepare_credit_sink(PathKind::Absolute {
                path: RefVec::Slice { slice: &path },
            })
            .await
            .unwrap()
    }
}

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
}

async fn send_all(sink: &mut Sink<TailBytesOwned>, bytes: &[u8]) {
    for chunk in bytes.chunks(CHUNK) {
        tokio::time::timeout(Duration::from_secs(2), sink.send_bytes(chunk))
            .await
            .expect("credit in time")
            .unwrap();
    }
}

async fn flush(sink: &mut Sink<TailBytesOwned>) {
    tokio::time::timeout(Duration::from_secs(2), sink.flush())
        .await
        .expect("flushed in time")
        .unwrap();
}

/// Every write of a full buffer is lost and nothing tells: out of credit, the sink asks after its query interval, on
/// the clock it waits on. The clocks are apart here: the paused one jumps ahead while the wall clock hardly moves, so a
/// sink that counted on the wall clock waited one interval after another.
#[tokio::test(start_paused = true)]
async fn lost_writes_are_asked_for_after_the_query_interval_on_tokios_clock() {
    let mut dev = Dev::new();
    dev.writes_to_lose = CAPACITY as usize / CHUNK;
    let host = Host::connect(dev).await;
    let mut sink = host.sink().await;
    sink.open().await.unwrap();
    let interval = crate::CreditConfig::default().query_interval;
    let start = tokio::time::Instant::now();
    let bytes = data(CAPACITY as usize + CHUNK);
    send_all(&mut sink, &bytes).await;
    flush(&mut sink).await;
    let took = start.elapsed();
    // the frames of the Query, the Resend, the writes and their Acks wait their accumulation windows
    let round_trips = Duration::from_millis(50);
    assert!(
        (interval..interval + round_trips).contains(&took),
        "{took:?}"
    );
    drop(sink);
    assert_eq!(host.exits().await.got, bytes);
}

/// The link goes in the middle of a transfer with writes lost on the way, the program keeps its sink: after the
/// reconnect, `resume_streams()` opens the session again from where the device is and the sink sends what it
/// didn't acknowledge. Every byte arrives exactly once, in order. A `send` while the link is down waits for the
/// resume.
#[tokio::test]
async fn reconnect_in_the_middle_of_a_transfer() {
    let mut dev = Dev::new();
    // the last writes before the link goes are lost
    dev.lose_from = Some(800);
    let mut host = Host::connect(dev).await;
    let mut sink = host.sink().await;
    sink.open().await.unwrap();
    let session = sink.cursor().unwrap().session;
    let bytes = data(3000);
    send_all(&mut sink, &bytes[..1000]).await;
    let dev = host.disconnect_keep().await;
    assert_eq!(dev.got, bytes[..800]);
    assert!(sink.cursor().unwrap().pos.0 <= 800);

    // the program goes on sending: it waits for the resume
    let rest = bytes[1000..].to_vec();
    let sender = tokio::spawn(async move {
        send_all(&mut sink, &rest).await;
        flush(&mut sink).await;
        sink
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!sender.is_finished(), "waits for the resume");

    host.reconnect(dev).await;
    assert_eq!(host.cmd.resume_streams().await.unwrap(), 1);
    let sink = tokio::time::timeout(Duration::from_secs(5), sender)
        .await
        .expect("the transfer goes on")
        .unwrap();
    assert_eq!(
        sink.cursor(),
        Some(StreamCursor {
            session,
            pos: UVlq64(3000)
        })
    );
    let dev = host.exits().await;
    assert_eq!(dev.got.len(), bytes.len(), "nothing repeated, nothing lost");
    assert_eq!(dev.got, bytes);
}

/// A device that rebooted while the link was down lost the session: the resume doesn't count it, the sink's next
/// call says so, and a new session works.
#[tokio::test]
async fn reconnect_to_a_rebooted_device_reports_the_lost_session() {
    let mut host = Host::connect(Dev::new()).await;
    let mut sink = host.sink().await;
    sink.open().await.unwrap();
    let bytes = data(1000);
    send_all(&mut sink, &bytes).await;
    flush(&mut sink).await;
    let mut dev = host.disconnect_keep().await;
    dev.reboot();
    host.reconnect(dev).await;
    assert_eq!(host.cmd.resume_streams().await.unwrap(), 0);
    match sink.send_bytes(&bytes[..CHUNK]).await {
        Err(StreamError::SinkSessionLost { device_at, acked }) => {
            assert_eq!((device_at, acked), (0, 1000));
        }
        r => panic!("{r:?}"),
    }
    assert_eq!(sink.cursor(), None);
    // user code starts over
    sink.open().await.unwrap();
    send_all(&mut sink, &bytes).await;
    flush(&mut sink).await;
    let dev = host.exits().await;
    assert_eq!(dev.got.len(), 2000);
    assert_eq!(dev.got[1000..], bytes);
}

/// The host program restarts: the new one continues the session from the cursor the old one saved, from where
/// the device is, also when the device got more than the saved cursor says.
#[tokio::test]
async fn restarted_host_resumes_from_a_saved_cursor() {
    let host = Host::connect(Dev::new()).await;
    let mut sink = host.sink().await;
    sink.open().await.unwrap();
    let bytes = data(3000);
    send_all(&mut sink, &bytes[..1000]).await;
    flush(&mut sink).await;
    // saved with the program's own progress, then more goes out before the program dies
    let saved = sink.cursor().unwrap();
    assert_eq!(saved.pos.0, 1000);
    send_all(&mut sink, &bytes[1000..1500]).await;
    flush(&mut sink).await;
    drop(sink);
    let dev = host.exits().await;

    let host = Host::connect(dev).await;
    let mut sink = host.sink().await;
    let at = sink.resume(saved).await.unwrap();
    assert_eq!(at, 1500, "where the device is");
    send_all(&mut sink, &bytes[at as usize..]).await;
    flush(&mut sink).await;
    assert_eq!(sink.cursor().unwrap().session, saved.session);
    let dev = host.exits().await;
    assert_eq!(dev.got, bytes);

    // a cursor of a session the device no longer has
    let host = Host::connect(dev).await;
    let mut sink = host.sink().await;
    let lost = StreamCursor {
        session: UVlq32(saved.session.0.wrapping_add(1).max(1)),
        pos: UVlq64(200),
    };
    match sink.resume(lost).await {
        Err(StreamError::SinkSessionLost { device_at, acked }) => {
            assert_eq!((device_at, acked), (0, 200))
        }
        r => panic!("{r:?}"),
    }
    host.exits().await;
}

/// An open of the running session arrives again late (a duplicate on UDP): the device answers where it is and
/// resets nothing, the transfer goes on.
#[tokio::test]
async fn late_duplicate_open_resets_nothing() {
    let host = Host::connect(Dev::new()).await;
    let mut sink = host.sink().await;
    sink.open().await.unwrap();
    let first = sink.cursor().unwrap();
    let bytes = data(2000);
    send_all(&mut sink, &bytes[..1000]).await;
    flush(&mut sink).await;
    // the first open once more
    let path = PathKindOwned::Absolute {
        path: ww_client_server::resource_path([SINK]).to_vec(),
    };
    let (open, answer) = host
        .cmd
        .transport()
        .sink_open_command(
            path,
            StreamCursor {
                pos: UVlq64(0),
                ..first
            },
        )
        .unwrap();
    host.cmd.transport().send_command(open).await.unwrap();
    let answer = answer.await.unwrap().unwrap();
    let opened = ww_client_server::stream::StreamOpened::from_ww_bytes(&answer).unwrap();
    assert_eq!(opened.live_from.0, 1000, "answered where it is");
    send_all(&mut sink, &bytes[1000..]).await;
    flush(&mut sink).await;
    let dev = host.exits().await;
    assert_eq!(dev.got, bytes);
}

/// Sends the first half, then loses the link twice, the second time with the sink's reopen on its way. The sink and
/// the device after that.
async fn lose_the_reopen(host: &mut Host, bytes: &[u8]) -> (Sink<TailBytesOwned>, Box<Dev>) {
    let mut sink = host.sink().await;
    send_all(&mut sink, &bytes[..bytes.len() / 2]).await;
    flush(&mut sink).await;
    let mut dev = host.disconnect_keep().await;

    let (lost, open_lost) = oneshot::channel();
    dev.open_to_lose = Some(lost);
    host.reconnect(dev).await;
    let cmd = host.cmd.clone();
    let resuming = tokio::spawn(async move { cmd.resume_streams().await });
    open_lost.await.expect("the sink is opened again");
    let dev = host.disconnect_keep().await;
    let resumed = resuming.await.expect("no panic");
    assert!(!matches!(resumed, Ok(1..)), "{resumed:?}");
    (sink, dev)
}

/// The link goes again while a session's reopen is on its way: where a keeper reconnects, the session goes on with the
/// next link, nothing lost or sent twice.
#[tokio::test(start_paused = true)]
async fn a_reopen_that_loses_the_link_waits_for_the_next() {
    let bytes = data(1000);
    let mut host = Host::connect(Dev::new()).await;
    host.cmd.supervise_kept();
    let (mut sink, dev) = lose_the_reopen(&mut host, &bytes).await;

    host.reconnect(dev).await;
    assert_eq!(host.cmd.resume_streams().await.expect("resumed"), 1);
    send_all(&mut sink, &bytes[500..]).await;
    flush(&mut sink).await;
    drop(sink);
    assert_eq!(host.exits().await.got, bytes);
}

/// The same, and no link comes any more: the sink ends.
#[tokio::test(start_paused = true)]
async fn a_sink_that_waits_ends_with_the_connection() {
    let bytes = data(1000);
    let mut host = Host::connect(Dev::new()).await;
    host.cmd.supervise_kept();
    let (mut sink, _dev) = lose_the_reopen(&mut host, &bytes).await;
    host.cmd.end_kept_streams();
    let sent = tokio::time::timeout(Duration::from_secs(2), sink.send_bytes(&bytes[500..550]));
    let sent = sent.await.expect("the sink waits for nothing");
    assert!(
        matches!(sent, Err(StreamError::Other(crate::Error::Disconnected))),
        "{sent:?}"
    );
}

/// The same without a keeper, which would end what waits: the sink ends at once.
#[tokio::test(start_paused = true)]
async fn a_reopen_without_a_keeper_ends_with_its_link() {
    let bytes = data(1000);
    let mut host = Host::connect(Dev::new()).await;
    let (mut sink, _dev) = lose_the_reopen(&mut host, &bytes).await;
    let sent = tokio::time::timeout(Duration::from_secs(2), sink.send_bytes(&bytes[500..550]));
    let sent = sent.await.expect("the sink waits for nothing");
    assert!(
        matches!(sent, Err(StreamError::Other(crate::Error::Disconnected))),
        "{sent:?}"
    );
}
