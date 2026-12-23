//! [udp_server]: several hosts on one socket (TR-28), a session each, keyed by the sender's address.

use core::cell::RefCell;
use core::task::Poll;
use std::boxed::Box;
use std::collections::VecDeque;

use ww_framer::prefix::FrameReport;
use ww_link::{Framing, UDP_MAX_DATAGRAM_LEN, UdpFraming};

use super::async_server::{Echo, FixedClock};
use super::*;
use crate::link::SessionEvent;
use crate::transport::{PacketSink, PacketSource};
use crate::udp::{
    DatagramSocket, RECV_ERRORS_MAX, SocketSink, SocketSource, UdpBuffers, UdpError, UdpServer,
    udp_server,
};

const MAX_MESSAGE_LEN: usize = 256;

/// Datagrams to be received `(from, bytes)`, `None` for a failed receive, and sent ones `(to, bytes)`. Receiving
/// with nothing queued stays pending.
#[derive(Default)]
struct MockSocket {
    input: RefCell<VecDeque<(u8, Option<Vec<u8>>)>>,
    output: RefCell<Vec<(u8, Vec<u8>)>>,
}

impl DatagramSocket for MockSocket {
    type Addr = u8;
    type RecvError = ();
    type SendError = ();

    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, u8), ()> {
        let (from, d) = core::future::poll_fn(|_| match self.input.borrow_mut().pop_front() {
            Some(d) => Poll::Ready(d),
            None => Poll::Pending,
        })
        .await;
        let d = d.ok_or(())?;
        buf[..d.len()].copy_from_slice(&d);
        Ok((d.len(), from))
    }

    async fn send_to(&self, datagram: &[u8], addr: u8) -> Result<(), ()> {
        self.output.borrow_mut().push((addr, datagram.to_vec()));
        Ok(())
    }
}

/// A host's end: its framers and what it received.
struct Host<'b> {
    addr: u8,
    tx: TxFramer<'b, UdpFraming>,
    rx: RxFramer<'b, UdpFraming>,
    received: Vec<(Kind, Vec<u8>)>,
}

impl<'b> Host<'b> {
    fn new(addr: u8, tx: &'b mut [u8], rx: &'b mut [u8]) -> Self {
        Host {
            addr,
            tx: TxFramer::<UdpFraming>::new(tx),
            rx: RxFramer::<UdpFraming>::new(rx),
            received: vec![],
        }
    }

    /// Sends `m` as the host does: a hello in its frozen datagram, anything else through the framer.
    fn send(&mut self, socket: &MockSocket, m: &Message<'_>) {
        let mut input = socket.input.borrow_mut();
        if let Message::Hello(hello) = m {
            input.push_back((self.addr, Some(ww_link::hello::udp::frame(hello).to_vec())));
            return;
        }
        let mut scratch = [0u8; MAX_MESSAGE_LEN];
        let (kind, payload) = m.encode(&mut scratch).expect("a test message fits");
        while !self.tx.write(kind, payload).expect("a frame is free") {
            let len = self.tx.flush();
            input.push_back((self.addr, Some(self.tx.buf()[..len].to_vec())));
        }
        let len = self.tx.flush();
        input.push_back((self.addr, Some(self.tx.buf()[..len].to_vec())));
    }

    /// Takes the device's datagrams to this host.
    fn receive(&mut self, socket: &MockSocket) {
        let mut output = socket.output.borrow_mut();
        for (_, d) in output.extract_if(.., |(to, _)| *to == self.addr) {
            if let Some(hello) = UdpFraming::find_hello(&d) {
                assert_eq!(
                    d,
                    ww_link::hello::udp::frame(&hello),
                    "the hello is a datagram of its own"
                );
                self.received.push((Kind::Hello, hello.to_bytes().to_vec()));
                continue;
            }
            let report = self.rx.stage(&d).expect("a datagram fits the framer");
            assert!(
                matches!(
                    report,
                    FrameReport::Synced(_) | FrameReport::InOrder | FrameReport::NewEpoch(_)
                ),
                "host {}: {report:?}",
                self.addr
            );
            loop {
                self.rx.reassemble();
                let Some((kind, m)) = self.rx.message() else {
                    break;
                };
                let kind = Kind::from_repr(kind).expect("the device sends known kinds");
                self.received.push((kind, m.to_vec()));
            }
        }
    }

    fn take(&mut self, kind: Kind) -> Vec<Vec<u8>> {
        let (taken, rest) = core::mem::take(&mut self.received)
            .into_iter()
            .partition(|(k, _)| *k == kind);
        self.received = rest;
        taken.into_iter().map(|(_, m)| m).collect()
    }
}

/// Serves until nothing is left to receive, returns the session events.
fn run<const N: usize>(
    server: &mut UdpServer<'_, MockSocket, FixedClock, (), N>,
) -> Vec<SessionEvent> {
    let mut events = vec![];
    loop {
        let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) else {
            return events;
        };
        events.extend(embassy_futures::block_on(server.handle(ready, &mut Echo)));
    }
}

fn setup() -> Message<'static> {
    link_setup(FullVersion::new("test_api", Version::new(0, 3, 0)))
}

/// An urgent request: its reply goes out at once.
fn urgent(tag: u8) -> Vec<u8> {
    vec![tag, wire_weaver::Priority::URGENT.level() << 5]
}

fn data(bytes: &[u8]) -> Message<'_> {
    Message::Data { channel: 0, bytes }
}

/// Two hosts on one socket: a session each, and each reply goes to the host that asked.
#[test]
fn two_hosts_on_one_socket() {
    let socket = MockSocket::default();
    let mut buffers = Box::new(UdpBuffers::<MAX_MESSAGE_LEN, 2>::new());
    let mut server = udp_server(
        config(),
        &socket,
        FixedClock(Instant::from_millis(10)),
        &mut buffers,
    );
    let mut bufs = [[0u8; UDP_MAX_DATAGRAM_LEN]; 4];
    let [ta, ra, tb, rb] = &mut bufs;
    let mut a = Host::new(1, ta, ra);
    let mut b = Host::new(2, tb, rb);

    a.send(&socket, &get_device_info());
    b.send(&socket, &get_device_info());
    assert!(run(&mut server).is_empty());
    a.receive(&socket);
    b.receive(&socket);
    assert!(
        socket.output.borrow().is_empty(),
        "only hosts 1 and 2 get datagrams"
    );
    for host in [&mut a, &mut b] {
        let hello = host.take(Kind::Hello);
        assert_eq!(hello.len(), 1, "host {}", host.addr);
        let hello = Hello::from_bytes(&hello[0]).expect("the device's hello");
        assert_eq!(hello.role, Role::Device);
        assert_eq!(hello.token, TOKEN);
    }

    a.send(&socket, &setup());
    b.send(&socket, &setup());
    let events = run(&mut server);
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(events.iter().all(|e| e.event == LinkEvent::Up));
    assert_ne!(events[0].connection, events[1].connection);

    b.send(&socket, &data(&urgent(0xB)));
    a.send(&socket, &data(&urgent(0xA)));
    run(&mut server);
    a.receive(&socket);
    b.receive(&socket);
    assert_eq!(a.take(Kind::Data2), [urgent(0xA)]);
    assert_eq!(b.take(Kind::Data2), [urgent(0xB)]);
}

/// With one session, a new host's hello takes the device over; the previous host is not heard after that, not even
/// while the new one is in link setup.
#[test]
fn a_new_host_takes_the_device_over() {
    let socket = MockSocket::default();
    let mut buffers = Box::new(UdpBuffers::<MAX_MESSAGE_LEN>::new());
    let mut server = udp_server(
        config(),
        &socket,
        FixedClock(Instant::from_millis(10)),
        &mut buffers,
    );
    let mut bufs = [[0u8; UDP_MAX_DATAGRAM_LEN]; 4];
    let [ta, ra, tb, rb] = &mut bufs;
    let mut a = Host::new(1, ta, ra);
    let mut b = Host::new(2, tb, rb);
    // stray data before anyone's hello takes the free session, a hello then takes it over
    b.send(&socket, &data(&[1]));
    a.send(&socket, &get_device_info());
    a.send(&socket, &setup());
    let events = run(&mut server);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].event, LinkEvent::Up);
    let first = events[0].connection;

    b.send(&socket, &get_device_info());
    a.send(&socket, &data(&urgent(0xA)));
    let events = run(&mut server);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].event, LinkEvent::Down(DownReason::Evicted));
    assert_eq!(events[0].connection, first);
    b.send(&socket, &setup());
    b.send(&socket, &data(&urgent(0xB)));
    let events = run(&mut server);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].event, LinkEvent::Up);
    a.receive(&socket);
    b.receive(&socket);
    assert!(a.take(Kind::Data2).is_empty(), "host 1 is not served");
    assert_eq!(b.take(Kind::Data2), [urgent(0xB)]);
}

/// The hello goes outside the framer both ways (EVO-23): a host whose framer is of another generation (a made-up
/// generation 2 datagram after its hello) still has its hello answered, in the frozen datagram. A hello after half
/// a split message of an earlier session starts over: the framer drops what it held for that host.
#[test]
fn hello_outside_the_framer() {
    let socket = MockSocket::default();
    let mut buffers = Box::new(UdpBuffers::<MAX_MESSAGE_LEN>::new());
    let mut server = udp_server(
        config(),
        &socket,
        FixedClock(Instant::from_millis(10)),
        &mut buffers,
    );
    let mut gen2 = Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN);
    gen2.generations.framer = 2;
    socket
        .input
        .borrow_mut()
        .push_back((1, Some(ww_link::hello::udp::frame(&gen2).to_vec())));
    socket
        .input
        .borrow_mut()
        .push_back((1, Some(vec![0xF7, 0x01, 0x02, 0x03, 0x04])));
    run(&mut server);
    {
        let out = socket.output.borrow();
        let hellos: Vec<_> = out
            .iter()
            .filter_map(|(_, d)| UdpFraming::find_hello(d))
            .collect();
        assert_eq!(hellos.len(), 1, "{out:?}");
        assert_eq!(hellos[0].role, Role::Device);
        let last = &out.last().expect("the device answered").1;
        assert!(
            UdpFraming::find_hello(last).is_some(),
            "nothing answers the generation 2 datagram: {out:?}"
        );
    }
    socket.output.borrow_mut().clear();

    // half a split message, then a hello of this build: only the hello and what follows it
    let mut bufs = [[0u8; UDP_MAX_DATAGRAM_LEN]; 2];
    let [ta, ra] = &mut bufs;
    let mut host = Host::new(1, ta, ra);
    let mut split_buf = [0u8; 64];
    let mut split = TxFramer::<UdpFraming>::new(&mut split_buf);
    assert_eq!(split.write(Kind::Data0 as u8, &[7u8; 100]), Ok(false));
    let len = split.flush();
    socket
        .input
        .borrow_mut()
        .push_back((1, Some(split.buf()[..len].to_vec())));
    host.send(&socket, &get_device_info());
    host.send(&socket, &setup());
    host.send(&socket, &data(&urgent(1)));
    let events = run(&mut server);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].event, LinkEvent::Up);
    host.receive(&socket);
    assert_eq!(host.take(Kind::Data2), [urgent(1)]);
}

#[test]
fn nothing_is_sent_without_a_peer() {
    let socket = MockSocket::default();
    let mut sink = SocketSink::new(&socket);
    assert_eq!(
        embassy_futures::block_on(sink.write_packet(&[1])),
        Err(UdpError::NoPeer)
    );
}

/// A failed receive drops one datagram, the sessions of the other hosts go on; [RECV_ERRORS_MAX] in a row end the
/// medium.
#[test]
fn a_failed_receive_drops_one_datagram() {
    let socket = MockSocket::default();
    let mut source = SocketSource::new(&socket);
    let mut buf = [0u8; UDP_MAX_DATAGRAM_LEN];
    socket.input.borrow_mut().push_back((1, None));
    socket.input.borrow_mut().push_back((2, Some(vec![9])));
    assert_eq!(
        embassy_futures::block_on(source.read_packet(&mut buf)),
        Ok((1, 2))
    );
    assert_eq!(source.recv_errors(), 1);

    for _ in 0..RECV_ERRORS_MAX {
        socket.input.borrow_mut().push_back((1, None));
    }
    assert_eq!(
        embassy_futures::block_on(source.read_packet(&mut buf)),
        Err(UdpError::Socket(()))
    );
    assert_eq!(source.recv_errors(), 1 + u32::from(RECV_ERRORS_MAX));
}
