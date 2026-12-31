//! [uart_server] and the blocking server on a serial line against a host's framer: over a clean line, and with a
//! byte of it damaged.

use core::cell::RefCell;
use core::task::Poll;
use std::collections::VecDeque;
use std::rc::Rc;

use ww_framer::uart::{Decoder, Encoder, decoder_len_min};
use ww_link::Framing;

use super::async_server::{Echo, FixedClock};
use super::*;
use crate::transport::{PacketSink, StreamSink, StreamSource};
use crate::uart::{
    BlockingUartSink, BlockingWrite, UART_DEVICE_FRAME_LEN_MAX, UART_HOST_FRAME_LEN_MAX,
    UartBuffers, UartFraming, UartSink, uart_server,
};

const MAX_MESSAGE_LEN: usize = 256;

/// One direction of the line: what was sent and not read yet.
#[derive(Clone, Default)]
struct Line(Rc<RefCell<VecDeque<u8>>>);

impl Line {
    fn take(&self) -> Vec<u8> {
        self.0.borrow_mut().drain(..).collect()
    }

    fn put(&self, bytes: &[u8]) {
        self.0.borrow_mut().extend(bytes);
    }
}

impl StreamSink for Line {
    type Error = ();

    async fn write_all(&mut self, bytes: &[u8]) -> Result<(), ()> {
        self.put(bytes);
        Ok(())
    }
}

impl StreamSource for Line {
    type Error = ();

    /// A few bytes at a time, as a driver gives them; pending while there are none.
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
        core::future::poll_fn(|_| {
            let mut line = self.0.borrow_mut();
            if line.is_empty() {
                return Poll::Pending;
            }
            let len = buf.len().min(5).min(line.len());
            for (to, byte) in buf.iter_mut().zip(line.drain(..len)) {
                *to = byte;
            }
            Poll::Ready(Ok(len))
        })
        .await
    }

    async fn wait_connected(&mut self) {}
}

impl BlockingWrite for Line {
    type Error = ();

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), ()> {
        self.put(bytes);
        Ok(())
    }
}

impl crate::blocking::LimitWait for Line {
    /// Nothing to limit: the bytes are copied to memory.
    fn limit_wait(&mut self, _until: Option<crate::Instant>) {}

    fn now(&self) -> Option<crate::Instant> {
        None
    }
}

/// The bytes of `frame` on the line.
fn packet(frame: &[u8]) -> Vec<u8> {
    let mut line = vec![0; 2 * frame.len() + 16];
    let len = Encoder::new(frame).fill(&mut line);
    line.truncate(len);
    line
}

/// The host's end: its framer and its decoder.
struct Host<'b> {
    tx: TxFramer<'b, UartFraming>,
    rx: RxFramer<'b, UartFraming>,
    decoder: Decoder<Vec<u8>>,
}

impl<'b> Host<'b> {
    fn new(tx: &'b mut [u8; UART_HOST_FRAME_LEN_MAX], rx: &'b mut [u8]) -> Self {
        Host {
            tx: TxFramer::<UartFraming>::new(tx),
            rx: RxFramer::<UartFraming>::new(rx),
            decoder: Decoder::new(
                vec![0; decoder_len_min(UART_DEVICE_FRAME_LEN_MAX)],
                UART_DEVICE_FRAME_LEN_MAX,
            ),
        }
    }

    /// The line's bytes of `m`, in as many packets as it takes.
    fn line_of(&mut self, m: &Message<'_>) -> Vec<u8> {
        let mut scratch = [0u8; MAX_MESSAGE_LEN];
        let (kind, payload) = m.encode(&mut scratch).expect("a test message fits");
        let mut line = vec![];
        while !self.tx.write(kind, payload).expect("a frame is free") {
            let len = self.tx.flush();
            line.extend(packet(&self.tx.buf()[..len]));
        }
        let len = self.tx.flush();
        line.extend(packet(&self.tx.buf()[..len]));
        line
    }

    /// The messages in `line`.
    fn messages(&mut self, mut line: &[u8]) -> Vec<(Kind, Vec<u8>)> {
        let mut messages = vec![];
        while !line.is_empty() {
            let staging = self.decoder.staging_buf();
            let len = staging.len().min(line.len());
            staging[..len].copy_from_slice(&line[..len]);
            line = &line[len..];
            self.decoder.commit(len);
            while let Some(frame) = self.decoder.next_packet() {
                if let Some(hello) = UartFraming::find_hello(frame) {
                    self.rx.reset();
                    messages.push((Kind::Hello, hello.to_bytes().to_vec()));
                    continue;
                }
                self.rx.stage(frame).expect("a frame fits");
                loop {
                    self.rx.reassemble();
                    let Some((kind, m)) = self.rx.message() else {
                        break;
                    };
                    let kind = Kind::from_repr(kind).expect("the device sends known kinds");
                    messages.push((kind, m.to_vec()));
                }
            }
        }
        messages
    }

    fn setup(&mut self) -> Vec<u8> {
        // the hello goes outside the framer
        let Message::Hello(hello) = get_device_info() else {
            unreachable!("link setup starts with a hello")
        };
        let mut buf = [0; ww_link::hello::HELLO_FRAME_MAX];
        let len = UartFraming::hello_frame(&hello, &mut buf).expect("a serial line has one");
        let mut line = packet(&buf[..len]);
        line.extend(self.line_of(&link_setup(FullVersion::new(
            "test_api",
            Version::new(0, 3, 0),
        ))));
        line
    }
}

/// An urgent request of `len` bytes with zeros in it: its seq, its priority, arguments. Its reply goes out at once.
fn request(seq: u8, len: usize) -> Vec<u8> {
    let mut bytes: Vec<u8> = (0..len).map(|i| (i % 5) as u8).collect();
    bytes[0] = seq;
    bytes[1] = wire_weaver::Priority::URGENT.level() << 5;
    bytes
}

fn data(bytes: &[u8]) -> Message<'_> {
    Message::Data { channel: 0, bytes }
}

fn replies(messages: Vec<(Kind, Vec<u8>)>) -> Vec<Vec<u8>> {
    messages
        .into_iter()
        .filter(|(kind, _)| *kind == Kind::Data2)
        .map(|(_, m)| m)
        .collect()
}

#[test]
fn async_server_answers_over_the_line_and_loses_only_the_damaged_request() {
    let (to_device, to_host) = (Line::default(), Line::default());
    // --8<-- [start:uart_server]
    // messages of up to MAX_MESSAGE_LEN bytes, sent in frames of up to 40 bytes
    let mut buffers = UartBuffers::<MAX_MESSAGE_LEN, 40>::new();
    let mut server = uart_server(
        config(),
        to_host.clone(),   // the transmitter, a StreamSink
        to_device.clone(), // the receiver, a StreamSource
        FixedClock(Instant::from_millis(10)),
        &mut buffers,
    );
    // --8<-- [end:uart_server]
    let (mut tx, mut rx) = ([0; UART_HOST_FRAME_LEN_MAX], [0; 2048]);
    let mut host = Host::new(&mut tx, &mut rx);
    let mut serve = |bytes: &[u8]| {
        to_device.put(bytes);
        while let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) {
            _ = embassy_futures::block_on(server.handle(ready, &mut Echo));
        }
        to_host.take()
    };

    let answered = serve(&host.setup());
    let kinds: Vec<Kind> = host.messages(&answered).iter().map(|(k, _)| *k).collect();
    assert_eq!(
        kinds,
        [Kind::Nop, Kind::Hello, Kind::DeviceInfo, Kind::LinkReady]
    );

    // longer than a frame, both ways
    let (first, second, third) = (request(1, 200), request(2, 30), request(3, 200));
    let answered = serve(&host.line_of(&data(&first)));
    assert_eq!(replies(host.messages(&answered)), [first]);

    let mut damaged = host.line_of(&data(&second));
    damaged[7] ^= 0x10;
    damaged.extend(host.line_of(&data(&third)));
    let answered = serve(&damaged);
    assert_eq!(replies(host.messages(&answered)), [third]);
}

/// A host that starts again counts its frames from 0, which the device takes for late ones of the last session unless
/// the hello, outside the framer, starts a new one.
#[test]
fn a_host_that_starts_again_is_answered_at_once() {
    let (to_device, to_host) = (Line::default(), Line::default());
    let mut buffers = UartBuffers::<MAX_MESSAGE_LEN, 40>::new();
    let mut server = uart_server(
        config(),
        to_host.clone(),
        to_device.clone(),
        FixedClock(Instant::from_millis(10)),
        &mut buffers,
    );
    // sessions that end at different counts of the prefix's 16
    for requests in [3, 1, 8, 15, 2] {
        let (mut tx, mut rx) = ([0; UART_HOST_FRAME_LEN_MAX], [0; 2048]);
        let mut host = Host::new(&mut tx, &mut rx);
        let mut line = host.setup();
        let sent: Vec<_> = (0..requests).map(|seq| request(seq + 1, 30)).collect();
        for m in &sent {
            line.extend(host.line_of(&data(m)));
        }
        to_device.put(&line);
        while let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) {
            _ = embassy_futures::block_on(server.handle(ready, &mut Echo));
        }
        assert_eq!(replies(host.messages(&to_host.take())), sent);
    }
}

#[test]
fn blocking_server_answers_over_the_line() {
    let to_host = Line::default();
    let (mut tx_frame, mut assembly) = ([0; UART_HOST_FRAME_LEN_MAX], [0; 512]);
    let (mut scratch, mut event_scratch) = ([0; MAX_MESSAGE_LEN], [0; MAX_MESSAGE_LEN]);
    let mut server = blocking::Server::new(
        config(),
        BlockingUartSink::new(to_host.clone()),
        &mut tx_frame,
        &mut assembly,
        &mut scratch,
        &mut event_scratch,
    )
    .with_medium(7u8);
    let mut now = Instant::from_millis(10);
    server.on_transport_up(now);

    let (mut tx, mut rx) = ([0; UART_HOST_FRAME_LEN_MAX], [0; 2048]);
    let mut host = Host::new(&mut tx, &mut rx);
    let long = request(1, 90);
    let mut line = host.setup();
    line.extend(host.line_of(&data(&long)));

    let mut decoder = Decoder::new(
        [0; decoder_len_min(UART_HOST_FRAME_LEN_MAX)],
        UART_HOST_FRAME_LEN_MAX,
    );
    for byte in line {
        decoder.staging_buf()[0] = byte;
        decoder.commit(1);
        while let Some(packet) = decoder.next_packet() {
            server.on_packet(now, packet, &mut EchoBackend);
        }
    }
    assert!(server.is_up());
    now = now + ACC;
    server.poll(now);
    let messages = host.messages(&to_host.take());
    let answers = replies(messages);
    let events: Vec<_> = answers
        .iter()
        .map(|m| Event::from_ww_bytes(m).expect("an event"))
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].seq, UVlq32(1));
}

#[test]
fn a_frame_longer_than_the_chunk_is_one_packet() {
    let line = Line::default();
    let mut sink = UartSink::new(line.clone());
    let frame = request(9, 700);
    assert_eq!(
        embassy_futures::block_on(PacketSink::write_packet(&mut sink, &frame)),
        Ok(())
    );
    assert_eq!(line.take(), packet(&frame));
}
