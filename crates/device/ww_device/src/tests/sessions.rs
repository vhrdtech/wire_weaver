//! Several hosts on one medium (TR-28): the [LinkTable]'s slots, and the async server routing replies and events.

use super::*;
use crate::link::{LinkTable, SessionEvent};
use wire_weaver::ConnectionId;

type Table = LinkTable<'static, u8, 2>;

fn feed_from<'m, const N: usize>(
    table: &mut LinkTable<'static, u8, N>,
    now: Instant,
    key: u8,
    msg: &Message<'_>,
    scratch: &'m mut [u8],
) -> Option<(usize, Received<'m>)> {
    let (kind, payload) = msg.encode(scratch).unwrap();
    let len = payload.len();
    let copy: Vec<u8> = payload.to_vec();
    scratch[..len].copy_from_slice(&copy);
    table.handle_message(now, key, kind, &scratch[..len])
}

/// Transmits of the table, each with its slot.
fn drain_table<const N: usize>(
    table: &mut LinkTable<'static, u8, N>,
    now: Instant,
) -> Vec<(usize, Option<Kind>)> {
    let mut scratch = [0u8; 256];
    let mut out = vec![];
    while let Some((slot, t)) = table.poll_transmit(now, &mut scratch) {
        out.push((
            slot,
            match t {
                Transmit::NewSession | Transmit::Flush => None,
                Transmit::Message { kind, .. } => Some(Kind::from_repr(kind).unwrap()),
                Transmit::Hello(_) => Some(Kind::Hello),
            },
        ));
    }
    out
}

/// Link setup of the host `key` at `now`, returns its session's event.
fn connect_host<const N: usize>(
    table: &mut LinkTable<'static, u8, N>,
    key: u8,
    now: Instant,
) -> SessionEvent {
    let mut scratch = [0u8; 256];
    assert!(feed_from(table, now, key, &get_device_info(), &mut scratch).is_none());
    drain_table(table, now);
    let host = FullVersion::new("test_api", Version::new(0, 3, 0));
    assert!(feed_from(table, now, key, &link_setup(host), &mut scratch).is_none());
    drain_table(table, now);
    let event = table.poll_event().expect("the session is up");
    assert_eq!(event.event, LinkEvent::Up);
    assert_eq!(table.key(event.slot), Some(key));
    event
}

fn data(bytes: &[u8]) -> Message<'_> {
    Message::Data { channel: 0, bytes }
}

/// Each host gets a slot and a connection of its own, its messages and transmits stay in its slot.
#[test]
fn two_hosts_get_their_own_sessions() {
    let t0 = Instant::from_millis(100);
    let mut table = Table::new(config(), 512);
    table.on_transport_up(t0);
    let a = connect_host(&mut table, 1, t0);
    let b = connect_host(&mut table, 2, t0);
    assert_eq!((a.slot, b.slot), (0, 1));
    assert_ne!(a.connection, b.connection);
    assert_ne!(a.connection, ConnectionId::LOCAL);
    assert_eq!(table.connection(a.slot), a.connection);
    assert_eq!(table.slot_of(b.connection), Some(b.slot));

    let mut scratch = [0u8; 64];
    let r = feed_from(&mut table, t0, 2, &data(&[1, 2]), &mut scratch);
    assert!(matches!(r, Some((1, Received::Data(&[1, 2])))));

    // a host's hello again starts a new session in its slot: the old connection is gone
    let mut scratch = [0u8; 256];
    feed_from(&mut table, t0, 1, &get_device_info(), &mut scratch);
    let down = table.poll_event().unwrap();
    assert_eq!(
        down,
        SessionEvent {
            slot: 0,
            connection: a.connection,
            event: LinkEvent::Down(DownReason::NewSession)
        }
    );
    assert_ne!(table.connection(0), a.connection);
    assert_eq!(table.slot_of(a.connection), None);
    assert!(table.is_up(1), "the other host stays up");
}

/// What another device of the bus sends, in the session it has the other way with this node, takes no slot and
/// evicts nobody; from the node of a session it keeps the silent host of it no longer.
#[test]
fn what_a_device_sends_touches_no_session() {
    let t0 = Instant::from_millis(100);
    let mut table = Table::new(config(), 512);
    table.on_transport_up(t0);
    let a = connect_host(&mut table, 1, t0);
    let sent = [
        Message::DevicePing,
        Message::Data {
            channel: 2,
            bytes: &[1],
        },
        Message::DeviceLoopback {
            repeat: 1,
            seq: 0,
            data: &[1],
        },
        Message::Disconnect {
            from: Role::Device,
            reason: DisconnectReason::RequestByUser,
        },
    ];
    let mut scratch = [0u8; 64];
    let late = t0 + (PEER_TIMEOUT - ACC);
    for message in &sent {
        for key in [1, 3] {
            assert!(feed_from(&mut table, late, key, message, &mut scratch).is_none());
        }
    }
    assert!(table.is_up(a.slot));
    assert_eq!(table.key(1), None, "node 3 took no slot");

    table.handle_timeout(t0 + PEER_TIMEOUT);
    let down = table.poll_event().expect("the host was silent");
    assert_eq!(down.event, LinkEvent::Down(DownReason::PeerTimeout));
}

/// A host's hello into a full table takes over the session heard from longest ago; anything else from a new sender
/// is dropped.
#[test]
fn a_hello_evicts_the_session_heard_from_longest_ago() {
    let t0 = Instant::from_millis(100);
    let mut table = Table::new(config(), 512);
    table.on_transport_up(t0);
    let a = connect_host(&mut table, 1, t0);
    let b = connect_host(&mut table, 2, t0 + ACC);
    // host 1 heard from since: host 2 is the oldest
    let mut scratch = [0u8; 64];
    feed_from(&mut table, t0 + ACC * 2, 1, &Message::Ping, &mut scratch);

    let t1 = t0 + ACC * 3;
    assert!(feed_from(&mut table, t1, 3, &data(&[1]), &mut scratch).is_none());
    assert_eq!(table.key(b.slot), Some(2), "data does not evict");

    let c = connect_host_evicting(&mut table, 3, t1);
    assert_eq!(c.slot, b.slot);
    assert_eq!(table.slot_of(b.connection), None);
    assert_eq!(table.slot_of(a.connection), Some(a.slot));
}

/// The same in a table of one session, which looks for no slot: the last hello wins.
#[test]
fn a_hello_evicts_the_only_session() {
    let t0 = Instant::from_millis(100);
    let mut table = LinkTable::<u8, 1>::new(config(), 512);
    table.on_transport_up(t0);
    let a = connect_host(&mut table, 1, t0);
    let mut scratch = [0u8; 64];
    assert!(feed_from(&mut table, t0, 2, &data(&[1]), &mut scratch).is_none());
    assert_eq!(table.slot_of(a.connection), Some(0), "data does not evict");
    let got = feed_from(&mut table, t0, 1, &data(&[1, 2]), &mut scratch);
    assert!(matches!(got, Some((0, Received::Data(&[1, 2])))));

    let b = connect_host_evicting(&mut table, 2, t0 + ACC);
    assert_eq!(table.slot_of(a.connection), None);
    assert_eq!(table.slot_of(b.connection), Some(0));

    // an idle session goes without an event of its own
    let silent = t0 + ACC + PEER_TIMEOUT;
    table.handle_timeout(silent);
    let down = table.poll_event().unwrap();
    assert_eq!(down.event, LinkEvent::Down(DownReason::PeerTimeout));
    let c = connect_host(&mut table, 1, silent);
    assert_ne!(c.connection, a.connection);
}

/// A straggler of the evicted host takes no slot from the host in link setup: only a hello takes a slot that has a
/// sender.
#[test]
fn a_straggler_takes_no_slot_in_link_setup() {
    type One = LinkTable<'static, u8, 1>;
    let t0 = Instant::from_millis(100);
    let mut table = One::new(config(), 512);
    table.on_transport_up(t0);
    let mut scratch = [0u8; 256];
    let (kind, payload) = get_device_info().encode(&mut scratch).unwrap();
    let hello = payload.to_vec();
    assert!(table.handle_message(t0, 1, kind, &hello).is_none());
    assert_eq!(table.key(0), Some(1));

    let mut scratch = [0u8; 64];
    let (kind, payload) = data(&[1]).encode(&mut scratch).unwrap();
    let straggler = payload.to_vec();
    assert!(table.handle_message(t0, 2, kind, &straggler).is_none());
    assert_eq!(table.key(0), Some(1), "host 2's data takes no slot");
}

fn connect_host_evicting<const N: usize>(
    table: &mut LinkTable<'static, u8, N>,
    key: u8,
    now: Instant,
) -> SessionEvent {
    let mut scratch = [0u8; 256];
    assert!(feed_from(table, now, key, &get_device_info(), &mut scratch).is_none());
    let down = table.poll_event().unwrap();
    assert_eq!(down.event, LinkEvent::Down(DownReason::Evicted));
    assert_eq!(table.key(down.slot), Some(key));
    drain_table(table, now);
    let host = FullVersion::new("test_api", Version::new(0, 3, 0));
    feed_from(table, now, key, &link_setup(host), &mut scratch);
    drain_table(table, now);
    let up = table.poll_event().unwrap();
    assert_eq!(up.event, LinkEvent::Up);
    assert_eq!(up.slot, down.slot);
    up
}

/// Pings and the peer timeout run per session: one host going quiet takes only its own session down.
#[test]
fn ping_and_peer_timeout_per_session() {
    let t0 = Instant::from_millis(100);
    let mut table = Table::new(config(), 512);
    table.on_transport_up(t0);
    let a = connect_host(&mut table, 1, t0);
    let half = PING / 2;
    let b = connect_host(&mut table, 2, t0 + half);

    table.handle_timeout(t0 + PING);
    assert_eq!(
        drain_table(&mut table, t0 + PING),
        [(a.slot, Some(Kind::DevicePing)), (a.slot, None)]
    );
    table.handle_timeout(t0 + half + PING);
    assert_eq!(
        drain_table(&mut table, t0 + half + PING),
        [(b.slot, Some(Kind::DevicePing)), (b.slot, None)]
    );

    // host 2 keeps talking, host 1 went quiet
    let mut scratch = [0u8; 64];
    feed_from(
        &mut table,
        t0 + (PEER_TIMEOUT - ACC),
        2,
        &Message::Ping,
        &mut scratch,
    );
    table.handle_timeout(t0 + PEER_TIMEOUT);
    assert_eq!(
        table.poll_event(),
        Some(SessionEvent {
            slot: a.slot,
            connection: a.connection,
            event: LinkEvent::Down(DownReason::PeerTimeout)
        })
    );
    assert!(table.is_up(b.slot));
    assert_eq!(table.check_send(a.slot, 1), Err(SendError::NotConnected));

    // the idle slot is the one a new host takes
    let c = connect_host(&mut table, 3, t0 + PEER_TIMEOUT);
    assert_eq!(c.slot, a.slot);
}

/// The longest message is the one some connected host takes; without a host there is no limit.
#[test]
fn longest_message_of_the_connected_hosts() {
    let t0 = Instant::from_millis(100);
    let mut table = Table::new(config(), 512);
    table.on_transport_up(t0);
    assert_eq!(table.longest_message(), usize::MAX, "nobody is connected");
    let a = connect_host(&mut table, 1, t0);
    let longest = table.longest_message();
    assert_eq!(longest, table.agreed_max_message_len(a.slot));
    assert_eq!(table.check_send(a.slot, longest), Ok(()));
    let too_big = table.check_send(a.slot, longest + 1);
    assert_eq!(too_big, Err(SendError::TooBig));
}

/// [DeviceLink] is the table of one session, and goes on numbering its connections.
#[test]
fn device_link_connections() {
    let t0 = Instant::from_millis(100);
    let mut link = DeviceLink::new(config(), 512);
    connect(&mut link, t0);
    let first = link.connection();
    assert_eq!(link.table().slot_of(first), Some(0));
    connect(&mut link, t0);
    assert_ne!(link.connection(), first);
    assert_eq!(link.table().slot_of(first), None);
}

mod server {
    use super::*;
    use crate::server::Server;
    use crate::tests::async_server::{Echo, FixedClock, Out};
    use crate::transport::{MessageRx, MessageTx};
    use core::cell::RefCell;
    use core::task::Poll;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use wire_weaver::{EventOut, Priority, Route};

    type Queue = Rc<RefCell<VecDeque<(u8, u8, Vec<u8>)>>>;
    /// What was written, with the host it went to.
    type Log = Rc<RefCell<Vec<(u8, Out)>>>;

    fn push(queue: &Queue, key: u8, m: &Message<'_>) {
        let mut scratch = [0u8; 256];
        let (kind, payload) = m.encode(&mut scratch).unwrap();
        queue.borrow_mut().push_back((key, kind, payload.to_vec()));
    }

    struct Rx {
        queue: Queue,
        current: Option<(u8, u8, Vec<u8>)>,
    }

    impl MessageRx for Rx {
        type Error = ();
        type Key = u8;

        async fn wait_message(&mut self) -> Result<(), ()> {
            if self.current.is_none() {
                let next = self.queue.borrow_mut().pop_front();
                match next {
                    Some(m) => self.current = Some(m),
                    None => core::future::pending::<()>().await,
                }
            }
            Ok(())
        }

        fn message(&self) -> Option<(u8, u8, &[u8])> {
            self.current
                .as_ref()
                .map(|(key, kind, m)| (*key, *kind, m.as_slice()))
        }

        fn consume(&mut self) {
            self.current = None;
        }

        async fn wait_connected(&mut self) {}

        fn reset(&mut self) {}

        fn max_message_len(&self) -> usize {
            128
        }
    }

    /// Sends to one host at a time. Its per-host state is the host's own key, so a state handed back for another
    /// host shows up as a panic.
    struct Tx {
        log: Log,
        to: u8,
        state: u8,
    }

    impl MessageTx for Tx {
        type Error = ();
        type Key = u8;
        type PeerState = u8;

        async fn write_message(
            &mut self,
            kind: u8,
            _priority: Priority,
            _message: &[u8],
        ) -> Result<(), ()> {
            assert!(self.state == 0 || self.state == self.to);
            self.state = self.to;
            self.log
                .borrow_mut()
                .push((self.to, Out::Message(Kind::from_repr(kind).unwrap())));
            Ok(())
        }

        async fn flush(&mut self) -> Result<(), ()> {
            self.log.borrow_mut().push((self.to, Out::Flush));
            Ok(())
        }

        fn reset(&mut self) {}

        fn switch_to(&mut self, to: u8, state: u8) -> u8 {
            self.to = to;
            core::mem::replace(&mut self.state, state)
        }
    }

    type TestServer<'a, Q = crate::timed::NoTimed> = Server<'a, Tx, Rx, FixedClock, (), 2, Q>;

    fn run_ready<Q: crate::timed::TimedRequests>(
        server: &mut TestServer<'_, Q>,
    ) -> Vec<SessionEvent> {
        let mut events = vec![];
        loop {
            let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) else {
                return events;
            };
            events.extend(embassy_futures::block_on(server.handle(ready, &mut Echo)));
        }
    }

    fn connect<Q: crate::timed::TimedRequests>(
        server: &mut TestServer<'_, Q>,
        queue: &Queue,
        key: u8,
    ) -> ConnectionId {
        push(queue, key, &get_device_info());
        let host = FullVersion::new("test_api", Version::new(0, 3, 0));
        push(queue, key, &link_setup(host));
        let events = run_ready(server);
        let up = events
            .iter()
            .find(|e| e.event == LinkEvent::Up)
            .expect("the session is up");
        up.connection
    }

    /// A request's reply goes only to its host; an event to every host; a reply whose session is gone is dropped.
    #[test]
    fn replies_go_to_the_callers_session() {
        let queue = Queue::default();
        let log = Log::default();
        let mut scratch = [0u8; 128];
        let mut event_scratch = [0u8; 128];
        let rx = Rx {
            queue: queue.clone(),
            current: None,
        };
        let tx = Tx {
            log: log.clone(),
            to: 0,
            state: 0,
        };
        let mut server = Server::new(
            config(),
            tx,
            rx,
            FixedClock(Instant::from_millis(10)),
            &mut scratch,
            &mut event_scratch,
        )
        .with_sessions::<2>();
        let a = connect(&mut server, &queue, 1);
        let b = connect(&mut server, &queue, 2);
        assert_ne!(a, b);
        log.borrow_mut().clear();

        // host 2's request: its reply goes to host 2 alone
        let normal = Priority::NORMAL.level() << 5;
        push(&queue, 2, &data(&[1, normal]));
        run_ready(&mut server);
        assert_eq!(*log.borrow(), [(2, Out::Message(Kind::Data2))]);
        log.borrow_mut().clear();

        // an event goes to both; what host 2 had is flushed before the framer moves on to host 1
        embassy_futures::block_on(server.send(&[0, 0x55])).unwrap();
        assert_eq!(
            *log.borrow(),
            [
                (2, Out::Flush),
                (1, Out::Message(Kind::Data2)),
                (1, Out::Flush),
                (2, Out::Message(Kind::Data2)),
            ]
        );
        log.borrow_mut().clear();

        // a deferred reply to host 1's connection, then to a connection host 1 had before its new hello
        let reply = |scratch: &mut [u8]| {
            scratch[..2].copy_from_slice(&[5, 0x77]);
            Ok(2)
        };
        embassy_futures::block_on(
            server
                .sink()
                .send_reply_with(Route::reply(Priority::NORMAL, a), reply),
        )
        .unwrap();
        assert_eq!(
            *log.borrow(),
            [(2, Out::Flush), (1, Out::Message(Kind::Data2))]
        );
        let a2 = connect(&mut server, &queue, 1);
        assert_ne!(a2, a);
        log.borrow_mut().clear();
        embassy_futures::block_on(
            server
                .sink()
                .send_reply_with(Route::reply(Priority::NORMAL, a), reply),
        )
        .unwrap();
        assert!(log.borrow().is_empty(), "stale reply dropped");
    }

    /// Two hosts, their requests at a shared time in one queue (API-66).
    #[cfg(feature = "timed")]
    mod timed {
        use super::*;
        use crate::timed_tests::{commit_at, shared};
        use core::cell::Cell;
        use ww_client_server::timed::{AtQueue, SharedTime};

        const DATA: (u8, Out) = (1, Out::Message(Kind::Data2));

        fn data_to(host: u8) -> (u8, Out) {
            (host, DATA.1)
        }

        /// The data messages written, with their hosts.
        fn data_sent(log: &Log) -> Vec<(u8, Out)> {
            let log = log.borrow();
            log.iter()
                .filter(|(_, out)| *out == DATA.1)
                .cloned()
                .collect()
        }

        /// A request at a time goes to the session it came on when it runs, also when another host's message is
        /// what the server handles then.
        #[test]
        fn a_timed_reply_goes_to_the_callers_session() {
            let (queue, log) = (Queue::default(), Log::default());
            let (mut scratch, mut event_scratch) = ([0u8; 128], [0u8; 128]);
            let time = Cell::new(SharedTime::Locked(shared(0)));
            let mut at_queue = AtQueue::<2, 32>::new();
            let rx = Rx {
                queue: queue.clone(),
                current: None,
            };
            let tx = Tx {
                log: log.clone(),
                to: 0,
                state: 0,
            };
            let mut server = Server::new(
                config(),
                tx,
                rx,
                FixedClock(Instant::from_millis(10)),
                &mut scratch,
                &mut event_scratch,
            )
            .with_sessions::<2>()
            .with_timed(&mut at_queue, || time.get());
            connect(&mut server, &queue, 1);
            connect(&mut server, &queue, 2);
            log.borrow_mut().clear();

            push(&queue, 2, &data(&commit_at(7, 100)));
            run_ready(&mut server);
            assert_eq!(*log.borrow(), [data_to(2)], "queued, told to host 2");
            log.borrow_mut().clear();

            time.set(SharedTime::Locked(shared(100)));
            push(&queue, 1, &Message::Ping);
            run_ready(&mut server);
            let data: Vec<_> = log
                .borrow()
                .iter()
                .filter(|(_, out)| *out == DATA.1)
                .cloned()
                .collect();
            assert_eq!(data, [data_to(2)], "the reply goes to host 2 alone");
        }

        /// A session that goes down takes its waiting requests along: their slots are free for another host.
        #[test]
        fn a_session_going_down_frees_its_slots() {
            let (queue, log) = (Queue::default(), Log::default());
            let (mut scratch, mut event_scratch) = ([0u8; 128], [0u8; 128]);
            let time = Cell::new(SharedTime::Locked(shared(0)));
            let mut at_queue = AtQueue::<1, 32>::new();
            let rx = Rx {
                queue: queue.clone(),
                current: None,
            };
            let tx = Tx {
                log: log.clone(),
                to: 0,
                state: 0,
            };
            let mut server = Server::new(
                config(),
                tx,
                rx,
                FixedClock(Instant::from_millis(10)),
                &mut scratch,
                &mut event_scratch,
            )
            .with_sessions::<2>()
            .with_timed(&mut at_queue, || time.get());
            connect(&mut server, &queue, 1);
            connect(&mut server, &queue, 2);
            push(&queue, 2, &data(&commit_at(7, 100)));
            run_ready(&mut server);

            // host 2 starts a new session: its old one is gone, and what it queued with it
            connect(&mut server, &queue, 2);
            log.borrow_mut().clear();
            push(&queue, 1, &data(&commit_at(8, 100)));
            run_ready(&mut server);
            assert_eq!(
                data_sent(&log),
                [data_to(1)],
                "one answer: queued or refused"
            );
            log.borrow_mut().clear();

            time.set(SharedTime::Locked(shared(100)));
            push(&queue, 1, &Message::Ping);
            run_ready(&mut server);
            let data: Vec<_> = log
                .borrow()
                .iter()
                .filter(|(_, out)| *out == DATA.1)
                .cloned()
                .collect();
            assert_eq!(
                data,
                [data_to(1)],
                "host 1's request ran, nothing went to host 2"
            );
        }
    }
}

/// Two hosts on a medium of 8-byte packets (a CAN-like bus), too short for a frozen hello frame: each hello goes
/// through the framer both ways, and each host gets its own frames, counted apart.
mod framed {
    use super::*;
    use crate::server::Server;
    use crate::tests::async_server::{Echo, FixedClock};
    use crate::transport::{FramedRx, FramedTx, PacketSink, PacketSource};
    use core::cell::RefCell;
    use core::task::Poll;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use ww_framer::prefix::FrameReport;
    use ww_link::UsbSeqFraming;

    const PACKET: usize = 8;
    type Packets = Rc<RefCell<VecDeque<(u8, Vec<u8>)>>>;

    struct Source(Packets);

    impl PacketSource for Source {
        type Error = ();
        type Framing = UsbSeqFraming;
        type Key = u8;

        fn max_packet_len(&self) -> usize {
            PACKET
        }

        async fn read_packet(&mut self, buf: &mut [u8]) -> Result<(usize, u8), ()> {
            core::future::poll_fn(|_| match self.0.borrow_mut().pop_front() {
                Some((key, packet)) => {
                    buf[..packet.len()].copy_from_slice(&packet);
                    Poll::Ready(Ok((packet.len(), key)))
                }
                None => Poll::Pending,
            })
            .await
        }

        async fn wait_connected(&mut self) {}
    }

    struct Sink {
        sent: Packets,
        to: u8,
    }

    impl PacketSink for Sink {
        type Error = ();
        type Framing = UsbSeqFraming;
        type Key = u8;

        fn switch_to(&mut self, to: u8) {
            self.to = to;
        }

        async fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
            self.sent.borrow_mut().push_back((self.to, packet.to_vec()));
            Ok(())
        }
    }

    /// A host's end: its framer and what it received.
    struct Host<'b> {
        key: u8,
        tx: TxFramer<'b, UsbSeqFraming>,
        rx: RxFramer<'b, UsbSeqFraming>,
        received: Vec<(Kind, Vec<u8>)>,
    }

    impl Host<'_> {
        fn packets(&mut self, m: &Message<'_>) -> Vec<(u8, Vec<u8>)> {
            let mut scratch = [0u8; 256];
            let (kind, payload) = m.encode(&mut scratch).unwrap();
            let mut out = vec![];
            while !self.tx.write(kind, payload).unwrap() {
                let len = self.tx.flush();
                out.push((self.key, self.tx.buf()[..len].to_vec()));
            }
            let len = self.tx.flush();
            out.push((self.key, self.tx.buf()[..len].to_vec()));
            out
        }

        /// Takes the device's packets to this host: each one is the frame the host expects next.
        fn receive(&mut self, sent: &Packets) {
            let mine: Vec<_> = sent
                .borrow()
                .iter()
                .filter(|(to, _)| *to == self.key)
                .map(|(_, p)| p.clone())
                .collect();
            sent.borrow_mut().retain(|(to, _)| *to != self.key);
            for p in mine {
                let report = self.rx.stage(&p).unwrap();
                assert!(
                    matches!(
                        report,
                        FrameReport::Synced(_) | FrameReport::InOrder | FrameReport::NewEpoch(_)
                    ),
                    "host {}: {report:?}",
                    self.key
                );
                loop {
                    self.rx.reassemble();
                    let Some((kind, m)) = self.rx.message() else {
                        break;
                    };
                    self.received
                        .push((Kind::from_repr(kind).unwrap(), m.to_vec()));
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

    /// Packets of the hosts, one of each in turn.
    fn interleave(queue: &Packets, a: Vec<(u8, Vec<u8>)>, b: Vec<(u8, Vec<u8>)>) {
        let mut q = queue.borrow_mut();
        let (mut a, mut b) = (a.into_iter(), b.into_iter());
        loop {
            match (a.next(), b.next()) {
                (None, None) => break,
                (x, y) => q.extend(x.into_iter().chain(y)),
            }
        }
    }

    #[test]
    fn two_hosts_connect_on_8_byte_frames() {
        let queue = Packets::default();
        let sent = Packets::default();
        let mut tx_frame = [0u8; PACKET];
        let mut assembly = [0u8; 2 * 64 + PACKET];
        let mut scratch = [0u8; 128];
        let mut event_scratch = [0u8; 128];
        let tx = FramedTx::new(
            Sink {
                sent: sent.clone(),
                to: 0,
            },
            &mut tx_frame,
        );
        let rx: FramedRx<'_, Source, ww_tap::NoTap, RxFramer<'_, UsbSeqFraming, u8, 2>> =
            FramedRx::with_slots(Source(queue.clone()), &mut assembly, 64);
        let mut server = Server::new(
            config(),
            tx,
            rx,
            FixedClock(Instant::from_millis(10)),
            &mut scratch,
            &mut event_scratch,
        )
        .with_sessions::<2>();
        let mut run = || {
            let mut events = vec![];
            loop {
                let Poll::Ready(ready) = embassy_futures::poll_once(server.wait()) else {
                    return events;
                };
                events.extend(embassy_futures::block_on(server.handle(ready, &mut Echo)));
            }
        };

        let mut bufs = [[0u8; PACKET]; 2];
        let mut rx_bufs = [[0u8; 256]; 2];
        let [ta, tb] = &mut bufs;
        let [ra, rb] = &mut rx_bufs;
        let mut a = Host {
            key: 1,
            tx: TxFramer::<UsbSeqFraming>::new(ta),
            rx: RxFramer::<UsbSeqFraming>::new(ra),
            received: vec![],
        };
        let mut b = Host {
            key: 2,
            tx: TxFramer::<UsbSeqFraming>::new(tb),
            rx: RxFramer::<UsbSeqFraming>::new(rb),
            received: vec![],
        };

        // both hellos at once, their frames interleaved: each comes back framed, to its host only
        interleave(
            &queue,
            a.packets(&get_device_info()),
            b.packets(&get_device_info()),
        );
        assert!(run().is_empty());
        a.receive(&sent);
        b.receive(&sent);
        assert!(sent.borrow().is_empty());
        for host in [&mut a, &mut b] {
            let hello = host.take(Kind::Hello);
            assert_eq!(hello.len(), 1, "host {}", host.key);
            let hello = Hello::from_bytes(&hello[0]).unwrap();
            assert_eq!(hello.role, Role::Device);
            assert_eq!(hello.token, TOKEN);
        }

        let setup = link_setup(FullVersion::new("test_api", Version::new(0, 3, 0)));
        interleave(&queue, a.packets(&setup), b.packets(&setup));
        let events = run();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e.event == LinkEvent::Up));
        assert_ne!(events[0].connection, events[1].connection);

        // urgent requests: each reply goes out at once, to the host that asked
        let urgent = wire_weaver::Priority::URGENT.level() << 5;
        interleave(
            &queue,
            a.packets(&data(&[0xA, urgent])),
            b.packets(&data(&[0xB, urgent])),
        );
        run();
        a.receive(&sent);
        b.receive(&sent);
        assert_eq!(a.take(Kind::Data2), [vec![0xA, urgent]]);
        assert_eq!(b.take(Kind::Data2), [vec![0xB, urgent]]);
    }
}
