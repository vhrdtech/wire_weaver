//! UART [Transport] (TR-7): one [ww_framer] frame per packet of [ww_framer::uart] on a serial line, a COM port of
//! this PC or a stream the program opens ([StreamOpener]: a serial-over-TCP bridge, a simulated line in a test).
//!
//! A COM port is for a device with neither USB nor a debug probe to talk through: a USB-to-serial cable to a board's
//! UART, or the UART of a Linux board next to the microcontroller. A device with USB uses the USB transport.
//!
//! The line is unreliable and nothing is retransmitted, as over UDP: a damaged packet is dropped (its CRC-32 misses
//! one in 2^32), so a lost request times out and a lost stream event is gone. The host sends frames of at most
//! [ww_link::UART_HOST_FRAME_LEN_MAX] bytes and takes ones up to [ww_link::UART_DEVICE_FRAME_LEN_MAX].
//!
//! The serial port crate only blocks, so a port has two threads, one per direction, until the connection closes.

use std::convert::Infallible;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use anyhow::bail;
use futures_util::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use serialport::SerialPort;
use tokio::sync::mpsc;
use tokio_util::sync::PollSender;
use tracing::{debug, trace};
use ww_framer::uart::{Decoder, Encoder, decoder_len_min, encoded_len_max};
use ww_link::{UART_DEVICE_FRAME_LEN_MAX, UART_HOST_FRAME_LEN_MAX};
use ww_tap::Tap;

use crate::byte_stream::{BoxRead, BoxWrite, StreamOpener};
use crate::config::{ConfigPiece, ValidatedConfig};
use crate::event_loop::DeviceHandle;
use crate::event_loop::command::Command;
use crate::event_loop::transport::{MessageRx, MessageTx, Opened, Selected, Transport};

/// The speed of a serial line: `BaudRate::new(115_200)`.
pub type BaudRate = exact_units::Fixed<exact_units::units::Baud, exact_units::prefix::One, u32>;

type TxFramer = crate::framing::HelloTx<ww_link::UartFraming>;
type RxFramer = crate::framing::HelloRx<ww_link::UartFraming>;

/// How long the port's threads wait in one call: a closed connection lets go of the port within this time. Windows
/// runs one call at a time on a port, so there a write waits for the read before it and the time is short.
const PORT_TIMEOUT: Duration = Duration::from_millis(if cfg!(windows) { 5 } else { 50 });
/// The most bytes taken from a port at once.
const PORT_CHUNK_LEN: usize = 1024;
/// Chunks read from a port and not taken by the event loop yet; the OS buffers the rest.
const PORT_CHUNKS: usize = 16;

/// Where the line is.
#[derive(Clone, Debug)]
pub(crate) enum Line {
    /// A serial port of this PC
    Port { path: String, baud: BaudRate },
    /// A stream the program opens
    Opener(StreamOpener),
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Line::Port { path, .. } => f.write_str(path),
            Line::Opener(opener) => f.write_str(opener.shown()),
        }
    }
}

impl Line {
    async fn open(&self) -> io::Result<Halves> {
        match self {
            Line::Port { path, baud } => {
                let builder = serialport::new(path.as_str(), baud.get()).timeout(PORT_TIMEOUT);
                tokio::task::spawn_blocking(move || {
                    let port = builder.open()?;
                    // what came before this connection is no part of it
                    port.clear(serialport::ClearBuffer::All)?;
                    port_halves(port)
                })
                .await?
            }
            Line::Opener(opener) => {
                let (rx, tx) = opener.open_halves().await?;
                Ok(Halves {
                    rx,
                    tx,
                    rx_ended: None,
                    tx_ended: None,
                })
            }
        }
    }
}

pub(crate) fn try_connect(
    c: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected, anyhow::Error> {
    let Some(line) = c.pieces.iter().rev().find_map(|p| match p {
        ConfigPiece::UartPort { path, baud } => Some(Line::Port {
            path: path.clone(),
            baud: *baud,
        }),
        ConfigPiece::UartStream { opener } => Some(Line::Opener(opener.clone())),
        _ => None,
    }) else {
        return Ok(Selected::NotFound { unmatched: vec![] });
    };
    let Some(cmd_rx) = cmd_rx.take() else {
        bail!("Internal error: cmd_rx is None");
    };
    tokio::spawn(async move {
        debug!("uart worker started");
        crate::event_loop::core::worker(cmd_rx, UartTransport).await;
        debug!("uart worker exited");
    });
    Ok(Selected::Device {
        info: Box::new(device_info(&line)),
        handle: Box::new(line),
        via_hub: false,
    })
}

fn device_info(line: &Line) -> crate::DeviceInfo {
    crate::DeviceInfo {
        location: format!("uart {line}"),
        manufacturer: String::new(),
        product: String::new(),
        serials: vec![],
        user_label: String::new(),
        api: None,
        usb: None,
    }
}

pub(crate) struct UartTransport;

impl Transport for UartTransport {
    fn link_setup_timeout(&self) -> Duration {
        crate::event_loop::transport::link_setup_timeout::UART
    }

    type Tx = UartTx;
    type Rx = UartRx;

    async fn connect(
        &mut self,
        handle: DeviceHandle,
        tap: crate::tap::ClientTap,
        max_message_len: usize,
    ) -> Result<Opened<UartTx, UartRx>, String> {
        let line = handle
            .downcast::<Line>()
            .map_err(|_| "expected a serial line".to_string())?;
        let halves = line.open().await.map_err(|e| format!("{line}: {e}"))?;
        let mut tap = tap;
        tap.session(&crate::tap::host_session(
            ww_tap::Medium::Uart,
            crate::tap::FRAMED_UART,
            UART_HOST_FRAME_LEN_MAX,
            &line.to_string(),
        ));
        Ok(Opened {
            tx: UartTx {
                framer: TxFramer::new(UART_HOST_FRAME_LEN_MAX),
                packet: vec![0; encoded_len_max(UART_HOST_FRAME_LEN_MAX)],
                line: halves.tx,
                ended: halves.tx_ended,
                tap: tap.clone(),
            },
            rx: UartRx {
                // must hold one maximum message plus one more frame, see FramedRx docs
                framer: RxFramer::new(max_message_len + UART_DEVICE_FRAME_LEN_MAX),
                decoder: Decoder::new(
                    vec![0; decoder_len_min(UART_DEVICE_FRAME_LEN_MAX)],
                    UART_DEVICE_FRAME_LEN_MAX,
                ),
                line: halves.rx,
                ended: halves.rx_ended,
                tap,
            },
        })
    }
}

pub(crate) struct UartTx {
    framer: TxFramer,
    /// The frame being sent, as its bytes on the line
    packet: Vec<u8>,
    line: BoxWrite,
    ended: Option<Ended>,
    tap: crate::tap::ClientTap,
}

impl UartTx {
    async fn send_frame(&mut self) -> Result<bool, String> {
        let len = self.framer.flush();
        if len == 0 {
            return Ok(false);
        }
        let frame = &self.framer.buf()[..len];
        trace!("tx frame: {len}: {frame:02x?}");
        if self.tap.wants_frames() {
            self.tap.frame(ww_tap::Dir::Tx, frame);
        }
        let len = Encoder::new(frame).fill(&mut self.packet);
        self.line
            .write_all(&self.packet[..len])
            .await
            .map_err(describe_io_error)?;
        Ok(true)
    }
}

impl MessageTx for UartTx {
    async fn write_message(
        &mut self,
        kind: u8,
        _priority: wire_weaver::Priority,
        message: &[u8],
    ) -> Result<(), String> {
        loop {
            match self.framer.write(kind, message) {
                Ok(true) => return Ok(()),
                Ok(false) => {
                    // the frame is full (or the message continues into the next one): send and retry
                    if !self.send_frame().await? {
                        return Err("framing error: cannot progress".into());
                    }
                }
                Err(()) => {
                    return Err(format!(
                        "framing error: message too big ({})",
                        message.len()
                    ));
                }
            }
        }
    }

    async fn flush(&mut self) -> Result<(), String> {
        self.send_frame().await?;
        self.line.flush().await.map_err(describe_io_error)
    }

    async fn close(self) {
        drop(self.line);
        wait_ended(self.ended).await;
    }
}

pub(crate) struct UartRx {
    framer: RxFramer,
    decoder: Decoder<Vec<u8>>,
    line: BoxRead,
    ended: Option<Ended>,
    tap: crate::tap::ClientTap,
}

impl MessageRx for UartRx {
    /// Cancel-safe: received bytes live in the decoder and frames in the framer, the only await is one read, which
    /// takes bytes only when it is ready. Several messages per frame are returned one per call.
    async fn read_message(&mut self) -> Result<(u8, &[u8]), String> {
        loop {
            // Consumes the message returned by the previous call (if any) and tries to assemble
            // the next one from what is already staged, before reading more.
            self.framer.reassemble();
            if self.framer.message().is_some() {
                break;
            }
            if let Some(frame) = self.decoder.next_packet() {
                trace!("rx frame: {}: {frame:02x?}", frame.len());
                if self.tap.wants_frames() {
                    self.tap.frame(ww_tap::Dir::Rx, frame);
                }
                match self.framer.stage(frame) {
                    Ok(report) => crate::framing::log_report(report),
                    Err(()) => return Err("out of staging area, this is a bug".into()),
                }
                continue;
            }
            let len = self
                .line
                .read(self.decoder.staging_buf())
                .await
                .map_err(describe_io_error)?;
            if len == 0 {
                return Err("UART: the line was closed".into());
            }
            self.decoder.commit(len);
        }
        // second lookup instead of returning from inside the loop: keeps the borrow checker happy
        Ok(self.framer.message().expect("checked above"))
    }

    async fn close(self) {
        let stats = self.decoder.stats();
        debug!("uart line closed, damaged packets: {stats:?}");
        drop(self.line);
        wait_ended(self.ended).await;
    }
}

fn describe_io_error(e: io::Error) -> String {
    format!("UART: {e}")
}

/// Closes once the thread of a port's half has let go of the port, so that it can be opened again.
type Ended = mpsc::Receiver<Infallible>;

async fn wait_ended(ended: Option<Ended>) {
    if let Some(mut ended) = ended {
        ended.recv().await;
    }
}

/// An open line.
struct Halves {
    rx: BoxRead,
    tx: BoxWrite,
    rx_ended: Option<Ended>,
    tx_ended: Option<Ended>,
}

/// Starts the threads of `port`, which has [PORT_TIMEOUT]. Each ends once its half is dropped.
fn port_halves(mut port: Box<dyn SerialPort>) -> io::Result<Halves> {
    let mut writer = port.try_clone()?;
    let (chunks_tx, chunks_rx) = mpsc::channel(PORT_CHUNKS);
    let (packets_tx, mut packets_rx) = mpsc::channel::<Vec<u8>>(1);
    let (rx_running, rx_ended) = mpsc::channel(1);
    let (tx_running, tx_ended) = mpsc::channel(1);

    let failed = chunks_tx.clone();
    std::thread::Builder::new()
        .name("ww uart rx".into())
        .spawn(move || {
            read_port(&mut *port, &chunks_tx);
            drop(port);
            drop(rx_running);
        })?;
    std::thread::Builder::new()
        .name("ww uart tx".into())
        .spawn(move || {
            while let Some(packet) = packets_rx.blocking_recv() {
                if let Err(e) = write_port(&mut *writer, &packet) {
                    // the read half says why, a write after this one only that the line is closed
                    _ = failed.blocking_send(Err(e));
                    break;
                }
            }
            drop(writer);
            drop(tx_running);
        })?;
    Ok(Halves {
        rx: Box::new(PortRead {
            chunks: chunks_rx,
            chunk: vec![],
            taken: 0,
        }),
        tx: Box::new(PortWrite(PollSender::new(packets_tx))),
        rx_ended: Some(rx_ended),
        tx_ended: Some(tx_ended),
    })
}

/// Sends what `port` receives to `chunks`, until the read half is dropped or the port fails.
fn read_port(port: &mut dyn SerialPort, chunks: &mpsc::Sender<io::Result<Vec<u8>>>) {
    let mut buf = [0; PORT_CHUNK_LEN];
    while !chunks.is_closed() {
        let chunk = match port.read(&mut buf) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(len) => Ok(buf[..len].to_vec()),
            Err(e) if is_retried(&e) => continue,
            Err(e) => Err(e),
        };
        let failed = chunk.is_err();
        if chunks.blocking_send(chunk).is_err() || failed {
            return;
        }
    }
}

/// Writes all of `packet`, however long the port takes.
fn write_port(port: &mut dyn SerialPort, mut packet: &[u8]) -> io::Result<()> {
    while !packet.is_empty() {
        match port.write(packet) {
            Ok(len) => packet = &packet[len..],
            Err(e) if is_retried(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn is_retried(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
    )
}

/// What a port's read thread received.
struct PortRead {
    chunks: mpsc::Receiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    /// Bytes of `chunk` given out
    taken: usize,
}

impl AsyncRead for PortRead {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if self.taken == self.chunk.len() {
            match ready!(self.chunks.poll_recv(cx)) {
                Some(chunk) => self.chunk = chunk?,
                None => return Poll::Ready(Ok(0)),
            }
            self.taken = 0;
        }
        let rest = &self.chunk[self.taken..];
        let len = rest.len().min(buf.len());
        buf[..len].copy_from_slice(&rest[..len]);
        self.taken += len;
        Poll::Ready(Ok(len))
    }
}

/// Gives a port's write thread what to send.
struct PortWrite(PollSender<Vec<u8>>);

impl AsyncWrite for PortWrite {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let closed = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        ready!(self.0.poll_reserve(cx)).map_err(closed)?;
        self.0.send_item(buf.to_vec()).map_err(closed)?;
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.0.close();
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests;
