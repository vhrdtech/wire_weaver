//! An older hello that reaches the device late restarts its session during link setup (CLT-124): the client greets
//! again. The device is the real one, `ww_device`'s `DeviceLink`, and every message is handed over by hand, so the
//! order on both sides is the one a test's name says. T is this connection's token, S and R are older ones.

use super::*;
use crate::event_loop::device_e2e_tests::link_config;
use ww_device::link::{DeviceLink, Transmit};

/// The device's clock stands still: nothing here depends on it.
const DEVICE_NOW: ww_device::Instant = ww_device::Instant::from_millis(1);

type Answers = Vec<(u8, Vec<u8>)>;

struct Device(DeviceLink<'static>);

impl Device {
    /// The device takes one message, and answers it before the next one.
    fn hear(&mut self, kind: u8, payload: &[u8]) -> Answers {
        let received = self.0.handle_message(DEVICE_NOW, kind, payload);
        assert!(received.is_none(), "link setup carries no data");
        let mut scratch = [0u8; 256];
        let mut answers = vec![];
        while let Some(transmit) = self.0.poll_transmit(DEVICE_NOW, &mut scratch) {
            match transmit {
                Transmit::Hello(hello) => {
                    answers.push((Kind::Hello as u8, hello.to_bytes().to_vec()));
                }
                Transmit::Message { kind, bytes } => answers.push((kind, bytes.to_vec())),
                Transmit::NewSession | Transmit::Flush => {}
            }
        }
        answers
    }

    fn hear_all(&mut self, sent: &[Sent]) -> Answers {
        sent.iter()
            .flat_map(|sent| self.hear(sent.kind as u8, &sent.payload))
            .collect()
    }

    /// A hello of an older session arrives.
    fn hear_older_hello(&mut self, token: u64) -> Answers {
        self.hear(Kind::Hello as u8, &host_hello(token).to_bytes())
    }
}

struct Setup {
    now: Instant,
    client: Pair,
    device: Device,
    connected: oneshot::Receiver<ConnectionInfo>,
}

impl Setup {
    /// The client has sent its hello, the device has not heard it yet.
    fn greeted() -> Self {
        let now = now();
        let mut client = Pair::new();
        let (connected_tx, connected) = oneshot::channel();
        connect_with_timeout(&mut client, now, None, Some(connected_tx));
        client.tx.handle(now, TxInput::TransportUp);
        client.settle(now);
        let mut link = DeviceLink::new(link_config(), 512);
        link.on_transport_up(DEVICE_NOW);
        Setup {
            now,
            client,
            device: Device(link),
            connected,
        }
    }

    fn older(&self) -> u64 {
        self.client.tx.token() ^ 1
    }

    fn client_hears(&mut self, answers: Answers) {
        for (kind, message) in answers {
            let message = message.as_slice();
            self.client
                .rx
                .handle(self.now, RxInput::Message { kind, message });
            self.client.settle(self.now);
        }
    }

    /// Messages go both ways until both sides are quiet; the kinds the client sent.
    fn talk(&mut self) -> Vec<Kind> {
        self.talk_with(|_| vec![])
    }

    /// [Self::talk] where `after` happens at the device after each batch of the client's messages.
    fn talk_with(&mut self, mut after: impl FnMut(&mut Device) -> Answers) -> Vec<Kind> {
        let mut all = vec![];
        for _ in 0..50 {
            let sent = self.client.take_sent();
            if sent.is_empty() {
                return all;
            }
            all.extend(kinds(&sent));
            let mut answers = self.device.hear_all(&sent);
            answers.extend(after(&mut self.device));
            self.client_hears(answers);
        }
        panic!("the two sides never stop: {all:?}");
    }

    fn assert_connected(&mut self) {
        let connected = self.connected.try_recv().expect("the connect is answered");
        assert!(connected.result.is_ok(), "{:?}", connected.result.err());
        assert!(self.device.0.is_up(), "the device takes requests");
        assert!(self.client.tx_exit.is_none());
    }
}

#[test]
fn device_hears_hello_t_hello_s_link_setup_t_and_the_client_greets_again() {
    let mut s = Setup::greeted();
    let sent = s.client.take_sent();
    assert_eq!(kinds(&sent), [Kind::Nop, Kind::Hello]);
    let older = s.older();
    let mut answers = s.device.hear_all(&sent);
    answers.extend(s.device.hear_older_hello(older));
    s.client_hears(answers);
    assert!(s.connected.try_recv().is_err(), "not connected yet");
    assert_eq!(
        s.talk(),
        [Kind::LinkSetup, Kind::Nop, Kind::Hello, Kind::LinkSetup]
    );
    s.assert_connected();
}

#[test]
fn device_hears_hello_t_twice_then_link_setup_t_and_nobody_starts_over() {
    let mut s = Setup::greeted();
    s.now += RETRY;
    s.client.timers(s.now);
    let sent = s.client.take_sent();
    assert_eq!(
        kinds(&sent),
        [Kind::Nop, Kind::Hello, Kind::Nop, Kind::Hello]
    );
    let answers = s.device.hear_all(&sent);
    s.client_hears(answers);
    assert_eq!(s.talk(), [Kind::LinkSetup]);
    s.assert_connected();
}

#[test]
fn client_hears_each_answer_to_hello_t_twice_and_sends_one_link_setup() {
    let mut s = Setup::greeted();
    let sent = s.client.take_sent();
    let answers = s.device.hear_all(&sent);
    s.client_hears(answers.clone());
    s.client_hears(answers);
    assert_eq!(s.talk(), [Kind::LinkSetup]);
    s.assert_connected();
}

#[test]
fn device_hears_hello_t_hello_s_hello_r_link_setup_t_and_the_client_greets_again_once() {
    let mut s = Setup::greeted();
    let sent = s.client.take_sent();
    let mut answers = s.device.hear_all(&sent);
    for older in [s.older(), s.older() ^ 2] {
        answers.extend(s.device.hear_older_hello(older));
    }
    s.client_hears(answers);
    assert_eq!(
        s.talk(),
        [Kind::LinkSetup, Kind::Nop, Kind::Hello, Kind::LinkSetup]
    );
    s.assert_connected();
}

#[test]
fn device_hears_hello_s_after_every_hello_t_and_the_client_stops_after_five_more_greetings() {
    let mut s = Setup::greeted();
    let older = s.older();
    let sent = s.talk_with(|device| device.hear_older_hello(older));
    let hellos = sent.iter().filter(|kind| **kind == Kind::Hello).count();
    assert_eq!(hellos, 6, "{sent:?}");
    assert!(s.client.tx_exit.is_none(), "the deadline is not over");

    s.client.timers(s.now + Duration::from_secs(1));
    let Some(Err(e)) = &s.client.tx_exit else {
        panic!("link setup goes on")
    };
    let e = e.downcast_ref::<crate::Error>();
    assert!(matches!(e, Some(crate::Error::LinkSetupTimeout)), "{e:?}");
    assert!(s.client.rx_exited);
}
