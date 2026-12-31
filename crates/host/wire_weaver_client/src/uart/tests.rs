//! Host event loop against [ww_device::Server], both with real framers, over a simulated line and a pseudo-terminal.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use tokio::sync::oneshot;
use tokio_util::compat::TokioAsyncReadCompatExt;
use wire_weaver::shrink_wrap::UVlq32Backfill;
use ww_device::LinkEvent;
use ww_device::uart::{UartSink, UartSource};

use super::*;
use crate::event_loop::device_e2e_tests::{DEV_MAX_MESSAGE, connect as connect_cmd, serve, talk};

type Host = (
    mpsc::Sender<Command>,
    mpsc::UnboundedReceiver<LinkEvent>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
);

/// Tests send `()` as a handle
struct To(Line);

impl Transport for To {
    fn link_setup_timeout(&self) -> Duration {
        crate::event_loop::transport::link_setup_timeout::IN_PROCESS
    }

    type Tx = UartTx;
    type Rx = UartRx;

    async fn connect(
        &mut self,
        _: DeviceHandle,
        tap: crate::tap::ClientTap,
        max_message_len: usize,
    ) -> Result<Opened<UartTx, UartRx>, String> {
        UartTransport
            .connect(Box::new(self.0.clone()), tap, max_message_len)
            .await
    }
}

// Device side: ww_device's UART medium on the halves of a line

struct DevTx(BoxWrite);

struct DevRx(BoxRead);

impl ww_device::StreamSink for DevTx {
    type Error = io::Error;

    async fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes).await?;
        self.0.flush().await
    }
}

impl ww_device::StreamSource for DevRx {
    type Error = io::Error;

    async fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf).await? {
            // the test is over
            0 => std::future::pending().await,
            len => Ok(len),
        }
    }

    async fn wait_connected(&mut self) {}
}

async fn device(rx: BoxRead, tx: BoxWrite, events_tx: mpsc::UnboundedSender<LinkEvent>) {
    const FRAME: usize = 256;
    let mut tx_frame = [0u8; FRAME];
    let mut packet = [0u8; decoder_len_min(UART_HOST_FRAME_LEN_MAX)];
    let mut rx_buf = ww_device::RxBuffer::<UART_HOST_FRAME_LEN_MAX, DEV_MAX_MESSAGE>::new();
    serve(
        ww_device::FramedTx::new(UartSink::new(DevTx(tx)), &mut tx_frame),
        ww_device::FramedRx::new(
            UartSource::new(DevRx(rx), &mut packet),
            rx_buf.assembly_buf(UART_HOST_FRAME_LEN_MAX),
        ),
        events_tx,
    )
    .await
}

fn start(line: Line, dev_rx: BoxRead, dev_tx: BoxWrite) -> Host {
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    let dev = tokio::spawn(device(dev_rx, dev_tx, events_tx));
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    let host = tokio::spawn(crate::event_loop::core::worker(cmd_rx, To(line)));
    (cmd_tx, events_rx, dev, host)
}

/// What a [noisy] direction did to the bytes, each about equally often.
#[derive(Default)]
struct Damage {
    flipped: AtomicUsize,
    lost: AtomicUsize,
    doubled: AtomicUsize,
}

/// A simulated line's direction: carries bytes from `from` to `to`, and damages about one in `every` (0: none).
async fn noisy(
    mut from: tokio::io::ReadHalf<DuplexStream>,
    mut to: tokio::io::WriteHalf<DuplexStream>,
    every: u32,
    mut state: u32,
    damage: Arc<Damage>,
) {
    // xorshift32, seeded: the same damage in every run
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let mut buf = [0; 256];
    loop {
        let len = match from.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(len) => len,
        };
        let mut line = vec![];
        for &byte in &buf[..len] {
            if every == 0 || !random().is_multiple_of(every) {
                line.push(byte);
                continue;
            }
            match random() % 3 {
                0 => {
                    damage.flipped.fetch_add(1, Relaxed);
                    line.push(byte ^ 1 << (random() % 8));
                }
                1 => _ = damage.lost.fetch_add(1, Relaxed),
                _ => {
                    damage.doubled.fetch_add(1, Relaxed);
                    line.extend([byte, byte]);
                }
            }
        }
        if to.write_all(&line).await.is_err() {
            return;
        }
    }
}

/// A host and a device on a simulated line that damages about one byte in `every`.
fn start_simulated(every: u32) -> (Host, Arc<Damage>) {
    let (host_end, host_line) = tokio::io::duplex(4096);
    let (dev_end, dev_line) = tokio::io::duplex(4096);
    let damage = Arc::new(Damage::default());
    let (from_host, to_host) = tokio::io::split(host_line);
    let (from_dev, to_dev) = tokio::io::split(dev_line);
    tokio::spawn(noisy(from_host, to_dev, every, 0x2F6E_2B1D, damage.clone()));
    tokio::spawn(noisy(from_dev, to_host, every, 0x6C07_8965, damage.clone()));

    let host_end = std::sync::Mutex::new(Some(host_end));
    let opener = StreamOpener::new("simulated line", move || {
        let end = host_end.lock().unwrap().take();
        async move {
            end.map(|end| end.compat())
                .ok_or_else(|| io::Error::other("already open"))
        }
    });
    let (dev_rx, dev_tx) = dev_end.compat().split();
    let host = start(Line::Opener(opener), Box::new(dev_rx), Box::new(dev_tx));
    (host, damage)
}

#[tokio::test(start_paused = true)]
async fn host_and_device_talk_over_a_serial_line() {
    talk(start_simulated(0).0).await
}

/// Noise costs requests, never a wrong answer, and the link stays up.
#[tokio::test(start_paused = true)]
async fn noise_loses_requests_and_answers_none_wrong() {
    const REQUESTS: u32 = 1000;
    let ((cmd_tx, mut events_rx, dev, host), damage) = start_simulated(2000);
    connect_cmd(&cmd_tx, (0, 3)).await.result.unwrap();
    assert_eq!(events_rx.recv().await, Some(LinkEvent::Up));

    let mut answered = 0;
    for i in 0..REQUESTS {
        // longer than a frame every fourth time
        let len = if i % 4 == 0 { 150 } else { 8 };
        // the device refuses a request that starts with 0xFF
        let number = i.to_be_bytes().into_iter().cycle();
        let request: Vec<u8> = number.take(len).collect();
        let bytes = [&[0; UVlq32Backfill::LEN][..], &request].concat();
        let (done_tx, done_rx) = oneshot::channel();
        cmd_tx
            .send(Command::SendMessage {
                bytes,
                done_tx: Some((done_tx.into(), Duration::from_millis(200))),
                trace: None,
            })
            .await
            .unwrap();
        match done_rx.await.unwrap() {
            Ok(reply) => {
                let mut expected = request;
                expected.resize(300, 0xEE);
                assert_eq!(reply, expected, "request {i}");
                answered += 1;
            }
            Err(crate::Error::Timeout) => {}
            Err(e) => panic!("request {i}: {e:?}"),
        }
    }
    for (what, count) in [
        ("flipped", &damage.flipped),
        ("lost", &damage.lost),
        ("doubled", &damage.doubled),
    ] {
        assert!(count.load(Relaxed) > 20, "{what}: {count:?}");
    }
    // a packet of 300 bytes is hit once in 6 times
    assert!(answered > REQUESTS * 7 / 10, "answered {answered}");
    assert!(answered < REQUESTS, "the noise hit no request");
    assert!(events_rx.try_recv().is_err(), "the link went down");
    dev.abort();
    host.abort();
}

/// Carries bytes both ways until the host's end closes; the device's end stays open for the next host.
async fn carry(mut host: DuplexStream, dev: Arc<tokio::sync::Mutex<DuplexStream>>) {
    let mut dev = dev.lock().await;
    let (mut from_host, mut from_dev) = ([0; 256], [0; 256]);
    loop {
        tokio::select! {
            len = host.read(&mut from_host) => match len {
                Ok(0) | Err(_) => return,
                Ok(len) => dev.write_all(&from_host[..len]).await.unwrap(),
            },
            len = dev.read(&mut from_dev) => {
                // a host that is gone hears nothing
                _ = host.write_all(&from_dev[..len.unwrap()]).await;
            }
        }
    }
}

/// The device stays up while hosts come and go without a goodbye, as when a program is killed.
#[tokio::test(start_paused = true)]
async fn a_host_that_starts_again_connects_at_once() {
    let (dev_end, dev_line) = tokio::io::duplex(4096);
    let dev_line = Arc::new(tokio::sync::Mutex::new(dev_line));
    let opener = StreamOpener::new("simulated line", move || {
        let (host_end, host_line) = tokio::io::duplex(4096);
        tokio::spawn(carry(host_line, dev_line.clone()));
        async move { Ok(host_end.compat()) }
    });
    let (dev_rx, dev_tx) = dev_end.compat().split();
    let (events_tx, _events_rx) = mpsc::unbounded_channel();
    let dev = tokio::spawn(device(Box::new(dev_rx), Box::new(dev_tx), events_tx));

    for requests in [3u32, 1, 8, 15, 2] {
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let line = To(Line::Opener(opener.clone()));
        let host = tokio::spawn(crate::event_loop::core::worker(cmd_rx, line));
        let start = tokio::time::Instant::now();
        connect_cmd(&cmd_tx, (0, 3)).await.result.unwrap();
        for i in 0..requests {
            let bytes = [&[0; UVlq32Backfill::LEN][..], &i.to_be_bytes()].concat();
            let (done_tx, done_rx) = oneshot::channel();
            cmd_tx
                .send(Command::SendMessage {
                    bytes,
                    done_tx: Some((done_tx.into(), Duration::from_millis(200))),
                    trace: None,
                })
                .await
                .unwrap();
            assert!(done_rx.await.unwrap().is_ok(), "request {i} of {requests}");
        }
        // no hello or request was sent twice
        let took = start.elapsed();
        assert!(took < Duration::from_millis(200), "{took:?}");
        host.abort();
        _ = host.await;
    }
    dev.abort();
}

/// The port's threads against a real terminal device; the other end of the pair is the device's UART.
#[cfg(unix)]
#[tokio::test]
async fn host_and_device_talk_over_a_pseudo_terminal() {
    let (mut dev_port, mut host_port) = serialport::TTYPort::pair().unwrap();
    dev_port.set_timeout(PORT_TIMEOUT).unwrap();
    let path = host_port.name().unwrap();
    // the device's end reads an error while nobody holds the other: a plain file does, which locks nothing
    host_port.set_exclusive(false).unwrap();
    let _held = std::fs::File::open(&path).unwrap();
    drop(host_port);
    let line = Line::Port {
        path,
        baud: BaudRate::new(115_200),
    };
    // `talk` ends the device: the pair has to outlive it for the port to be opened again
    let _pair = dev_port.try_clone_native().unwrap();
    let dev = port_halves(Box::new(dev_port)).unwrap();
    talk(start(line.clone(), dev.rx, dev.tx)).await;
    // the event loop has ended, so the port is free at once: it was opened exclusively
    if let Err(e) = line.open().await {
        panic!("the port is still held: {e}");
    }
}

#[tokio::test]
async fn a_port_that_is_not_there_is_named() {
    let line = Line::Port {
        path: "/dev/ww-no-such-port".into(),
        baud: BaudRate::new(9600),
    };
    let opened = UartTransport
        .connect(Box::new(line), crate::tap::ClientTap::default(), 1024)
        .await;
    let Err(e) = opened else {
        panic!("opened a port that is not there")
    };
    assert!(e.contains("/dev/ww-no-such-port"), "{e}");
}
