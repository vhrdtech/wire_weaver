//! A serial line (UART) as a medium: for a board with neither USB nor a debug probe on the host, a link between two
//! boards, or a bootloader. Where the board has USB, use that.
//!
//! [ww_framer::uart] turns the bytes into packets with a CRC-32 (COBS between `00` delimiters), and a frame goes into
//! each. A corrupted, lost or doubled byte costs the packet it hits and no other; nothing is sent again, so a request
//! in that packet times out on the host.
//!
//! - Async: implement [StreamSink] and [StreamSource] for the UART driver's halves and give them to [uart_server].
//! - Blocking: implement [BlockingWrite] for the transmitter, give [BlockingUartSink] to
//!   [blocking::Server] with [UartFraming] buffers, and feed it every packet a [Decoder]
//!   takes out of the received bytes.
//! - Blocking client (feature `client`): implement [BlockingWrite] and `BlockingRead`, and give the halves to
//!   `blocking_line`.
//!
//! # What the driver has to do
//!
//! - **Receive without gaps**: bytes come whether the server reads or not, so the driver keeps them in a ring filled
//!   by DMA or an interrupt, as long as the longest time a handler takes.
//! - **Go on after a line error**: an overrun, framing or noise error drops bytes, which the packets' CRC catches.
//!   [StreamSource::read] clears the flag and goes on reading; an `Err` takes the link down.
//! - **Not wait forever to send**: with hardware flow control (RTS/CTS) a host that is gone blocks the line, so
//!   [StreamSink::write_all] gives up after a while. Without flow control it always ends.
//!
//! The CRC is bitwise unless the firmware turns on `ww_crc/table-256`: 1 KB of flash for about 7 times fewer
//! instructions.

use ww_framer::prefix::FramePrefix;
pub use ww_framer::uart::{Decoder, Encoder, UartStats};
use ww_framer::uart::{decoder_len_min, encoded_len_max};
pub use ww_link::uart::{
    UART_DEVICE_FRAME_LEN_MAX, UART_HOST_FRAME_LEN_MAX, UartFraming, UartPrefix,
};

use crate::blocking;
use crate::server::{Clock, Server};
use crate::transport::{FramedRx, FramedTx, PacketSink, PacketSource, StreamSink, StreamSource};
use crate::{LinkConfig, RxBuffer};

/// Bytes given to the driver at a time: a whole packet when frames are as short as the host's.
const TX_CHUNK: usize = encoded_len_max(UART_HOST_FRAME_LEN_MAX);

/// Bytes of [UartBuffers] the line is read into: the longest packet, and room to read on while it is decoded.
const LINE_LEN: usize = 2 * decoder_len_min(UART_HOST_FRAME_LEN_MAX);

/// [PacketSink] over the transmitter of a serial line.
pub struct UartSink<W> {
    line: W,
    chunk: [u8; TX_CHUNK],
}

impl<W> UartSink<W> {
    pub const fn new(line: W) -> Self {
        UartSink {
            line,
            chunk: [0; TX_CHUNK],
        }
    }

    /// The transmitter, e.g. to change its baud rate.
    pub fn line_mut(&mut self) -> &mut W {
        &mut self.line
    }
}

impl<W: StreamSink> PacketSink for UartSink<W> {
    type Error = W::Error;
    type Framing = UartFraming;
    type Key = ();

    fn switch_to(&mut self, _to: ()) {}

    async fn write_packet(&mut self, packet: &[u8]) -> Result<(), W::Error> {
        let mut encoder = Encoder::new(packet);
        loop {
            let len = encoder.fill(&mut self.chunk);
            if len == 0 {
                return Ok(());
            }
            self.line.write_all(&self.chunk[..len]).await?;
        }
    }
}

/// [PacketSource] over the receiver of a serial line.
pub struct UartSource<'a, R> {
    line: R,
    decoder: Decoder<&'a mut [u8]>,
}

impl<'a, R> UartSource<'a, R> {
    /// `buf` takes the line's bytes, the longer the more per read.
    ///
    /// # Panics
    ///
    /// When `buf` is shorter than [decoder_len_min] of [UART_HOST_FRAME_LEN_MAX].
    pub fn new(line: R, buf: &'a mut [u8]) -> Self {
        UartSource {
            line,
            decoder: Decoder::new(buf, UART_HOST_FRAME_LEN_MAX),
        }
    }

    /// The receiver, e.g. to change its baud rate.
    pub fn line_mut(&mut self) -> &mut R {
        &mut self.line
    }

    /// Packets dropped so far.
    pub fn stats(&self) -> UartStats {
        self.decoder.stats()
    }
}

impl<R: StreamSource> PacketSource for UartSource<'_, R> {
    type Error = R::Error;
    type Framing = UartFraming;
    type Key = ();

    fn max_packet_len(&self) -> usize {
        self.decoder.frame_len_max()
    }

    /// Cancel-safe as [StreamSource::read] is: what was read is kept in the decoder.
    async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, ()), R::Error> {
        loop {
            if let Some(packet) = self.decoder.next_packet() {
                let len = packet.len();
                buf[..len].copy_from_slice(packet);
                return Ok((len, ()));
            }
            let len = self.line.read(self.decoder.staging_buf()).await?;
            self.decoder.commit(len);
        }
    }

    async fn wait_connected(&mut self) {
        self.line.wait_connected().await
    }
}

/// The transmitter of a serial line for [BlockingUartSink].
pub trait BlockingWrite {
    type Error;

    /// Writes all the bytes, or puts them where an interrupt or DMA sends them from. Should fail eventually when the
    /// other side holds the line with flow control.
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;

    /// How long the next writes may block, see
    /// [blocking::PacketSink::limit_wait](crate::blocking::PacketSink::limit_wait).
    fn limit_wait(&mut self, limit: Option<core::time::Duration>) {
        let _ = limit;
    }
}

/// [blocking::PacketSink] over the transmitter of a serial line. Received bytes go through a [Decoder], each packet
/// it gives to [blocking::Server::on_packet]:
/// ```ignore
/// decoder.staging_buf()[..len].copy_from_slice(received);
/// decoder.commit(len);
/// while let Some(packet) = decoder.next_packet() {
///     server.on_packet(now, packet, &mut state);
/// }
/// ```
pub struct BlockingUartSink<W> {
    line: W,
    chunk: [u8; TX_CHUNK],
}

impl<W> BlockingUartSink<W> {
    pub const fn new(line: W) -> Self {
        BlockingUartSink {
            line,
            chunk: [0; TX_CHUNK],
        }
    }

    /// The transmitter, e.g. to change its baud rate.
    pub fn line_mut(&mut self) -> &mut W {
        &mut self.line
    }
}

impl<W: BlockingWrite> blocking::PacketSink for BlockingUartSink<W> {
    type Error = W::Error;
    type Framing = UartFraming;

    fn limit_wait(&mut self, limit: Option<core::time::Duration>) {
        self.line.limit_wait(limit);
    }

    fn write_packet(&mut self, packet: &[u8]) -> Result<(), W::Error> {
        let mut encoder = Encoder::new(packet);
        loop {
            let len = encoder.fill(&mut self.chunk);
            if len == 0 {
                return Ok(());
            }
            self.line.write_all(&self.chunk[..len])?;
        }
    }
}

/// The receiver of a serial line for [BlockingUartSource].
#[cfg(feature = "client")]
pub trait BlockingRead {
    type Error;

    /// The bytes received since the last call, as many as `buf` takes, and their number: 0 when there are none. Never
    /// waits. The driver keeps what comes in between; after a line error it goes on reading.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error>;
}

/// [client::blocking::PacketSource](crate::client::blocking::PacketSource) over the receiver of a serial line.
#[cfg(feature = "client")]
pub struct BlockingUartSource<R> {
    line: R,
    decoder: Decoder<[u8; LINE_LEN]>,
}

#[cfg(feature = "client")]
impl<R> BlockingUartSource<R> {
    pub fn new(line: R) -> Self {
        BlockingUartSource {
            line,
            decoder: Decoder::new([0; LINE_LEN], UART_HOST_FRAME_LEN_MAX),
        }
    }

    /// The receiver, e.g. to change its baud rate.
    pub fn line_mut(&mut self) -> &mut R {
        &mut self.line
    }

    /// Packets dropped so far.
    pub fn stats(&self) -> UartStats {
        self.decoder.stats()
    }
}

#[cfg(feature = "client")]
impl<R: BlockingRead> crate::client::blocking::PacketSource for BlockingUartSource<R> {
    type Error = R::Error;

    fn read_packet(&mut self, buf: &mut [u8]) -> Result<Option<usize>, R::Error> {
        loop {
            while let Some(packet) = self.decoder.next_packet() {
                // a packet longer than `buf` is dropped
                if let Some(to) = buf.get_mut(..packet.len()) {
                    to.copy_from_slice(packet);
                    return Ok(Some(packet.len()));
                }
            }
            let len = self.line.read(self.decoder.staging_buf())?;
            if len == 0 {
                return Ok(None);
            }
            self.decoder.commit(len);
        }
    }
}

/// The line of a [blocking client](crate::client::blocking) over the halves of a UART driver.
///
/// It takes frames of up to [UART_HOST_FRAME_LEN_MAX] bytes, which is what a device sends unless its [UartBuffers]
/// say otherwise.
#[cfg(feature = "client")]
pub fn blocking_line<W: BlockingWrite, R: BlockingRead>(
    tx: W,
    rx: R,
) -> crate::client::blocking::Duplex<BlockingUartSink<W>, BlockingUartSource<R>> {
    crate::client::blocking::Duplex {
        sink: BlockingUartSink::new(tx),
        source: BlockingUartSource::new(rx),
    }
}

pub type UartTx<'a, W> = FramedTx<'a, UartSink<W>>;
pub type UartRx<'a, R> = FramedRx<'a, UartSource<'a, R>>;
/// WireWeaver server on a serial line, see [Server] on how to use it.
pub type UartServer<'a, W, R, C, M = ()> = Server<'a, UartTx<'a, W>, UartRx<'a, R>, C, M>;

/// Buffers used by [UartServer]. `MAX_MESSAGE_LEN` is the longest message the device accepts and the longest reply it
/// can serialize, reported to the host exactly as is. `FRAME_LEN` is the longest frame the device sends, up to
/// [UART_DEVICE_FRAME_LEN_MAX]; longer messages are split.
///
/// Takes `3 * MAX_MESSAGE_LEN + FRAME_LEN + 202` bytes, in addition to the driver's own.
pub struct UartBuffers<
    const MAX_MESSAGE_LEN: usize,
    const FRAME_LEN: usize = UART_HOST_FRAME_LEN_MAX,
> {
    /// Bytes of the line are decoded into packets here
    line: [u8; LINE_LEN],
    /// Packets are reassembled into messages here
    rx: RxBuffer<UART_HOST_FRAME_LEN_MAX, MAX_MESSAGE_LEN>,
    /// Outgoing frame is accumulated here
    tx: [u8; FRAME_LEN],
    /// Used to serialize replies and link messages
    scratch: [u8; MAX_MESSAGE_LEN],
    /// Used to serialize events sent from handlers and through `server.sink()`
    event_scratch: [u8; MAX_MESSAGE_LEN],
}

impl<const MAX_MESSAGE_LEN: usize, const FRAME_LEN: usize> UartBuffers<MAX_MESSAGE_LEN, FRAME_LEN> {
    pub const fn new() -> Self {
        const {
            assert!(
                FRAME_LEN <= UART_DEVICE_FRAME_LEN_MAX,
                "a host drops longer frames"
            );
            assert!(
                FRAME_LEN >= FRAME_LEN_MIN,
                "a frame holds its prefix, a message head and a hello"
            );
        }
        UartBuffers {
            line: [0; LINE_LEN],
            rx: RxBuffer::new(),
            tx: [0; FRAME_LEN],
            scratch: [0; MAX_MESSAGE_LEN],
            event_scratch: [0; MAX_MESSAGE_LEN],
        }
    }
}

/// The shortest frame a device can be set to send: the hello goes into one.
const FRAME_LEN_MIN: usize = UartPrefix::LEN + ww_link::hello::HELLO_FRAME_MAX;

impl<const MAX_MESSAGE_LEN: usize, const FRAME_LEN: usize> Default
    for UartBuffers<MAX_MESSAGE_LEN, FRAME_LEN>
{
    fn default() -> Self {
        Self::new()
    }
}

/// Server on a serial line, from the halves of its UART driver, e.g.:
/// ```ignore
/// let (tx, rx) = uart.split();
/// let buffers = UART_BUFFERS.init(UartBuffers::<256>::new());
/// let mut server = uart_server(link_config, Tx(tx), Rx(rx), EmbassyClock, buffers);
/// server.run(&mut state).await;
/// ```
pub fn uart_server<'a, const MAX_MESSAGE_LEN: usize, const FRAME_LEN: usize, W, R, C>(
    link_config: LinkConfig<'a>,
    tx: W,
    rx: R,
    clock: C,
    buffers: &'a mut UartBuffers<MAX_MESSAGE_LEN, FRAME_LEN>,
) -> UartServer<'a, W, R, C>
where
    W: StreamSink,
    R: StreamSource,
    C: Clock,
{
    Server::new(
        link_config,
        FramedTx::new(UartSink::new(tx), &mut buffers.tx),
        FramedRx::new(
            UartSource::new(rx, &mut buffers.line),
            buffers.rx.assembly_buf(UART_HOST_FRAME_LEN_MAX),
        ),
        clock,
        &mut buffers.scratch,
        &mut buffers.event_scratch,
    )
}
