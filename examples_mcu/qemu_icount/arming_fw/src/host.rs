//! The host's side of the link: frames the requests, hands them to the device and checks what it did.

use core::fmt::Write;

use cortex_m_semihosting::hio::{self, HostStream};
use wire_weaver::Priority;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::UNib32;
use ww_client_server::ResourceIndex;
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::util::{Reply, read_reply};
use ww_device::Instant;
use ww_device::transport::{RxFramer, TxFramer};
use ww_link::{Hello, Kind, LinkSetup, Message, Role, UsbFraming};

use crate::STEP;
use crate::board::{MESSAGE_LEN_MAX, OUTPUTS, PACKET_LEN, Packets};
use crate::steps::{high_water, mark_end, mark_start, paint};

/// The host's token of the link setup.
const TOKEN: u64 = 0x5EED_0000_0000_0001;
/// The seq of each request.
const SEQ: u32 = 7;
/// The property `on` of a level, after the trait.
const ON: u32 = cfg!(feature = "arming") as u32;
/// The program's secret.
#[cfg(feature = "arming")]
const ID: ww_arming::ArmId = ww_arming::ArmId::from_random(0xA11C_E000_1111_2222);
/// How long a level waits for a ping.
#[cfg(feature = "arming")]
pub const TIME: core::time::Duration = core::time::Duration::from_millis(500);

/// The device as the host and the time drive it.
pub trait Drive {
    fn now(&self) -> Instant;
    fn set_now(&mut self, now: Instant);
    fn packet(&mut self, packet: &[u8; PACKET_LEN], len: usize);
    /// The device's own work comes due at `at`: only the async one waits for it.
    fn plan(&mut self, at: Instant);
    fn idle(&mut self);
    fn is_on(&self) -> [bool; OUTPUTS];
    fn sent<R>(&mut self, read: impl FnOnce(&mut Packets) -> R) -> R;
}

/// The bench.
pub struct Host<D> {
    device: D,
    stdout: HostStream,
    steps: usize,
    pub run: usize,
    #[cfg(feature = "arming")]
    pinged: [Instant; OUTPUTS],
}

/// Prints how much static memory `what` takes.
#[cfg(feature = "arming")]
pub fn print_static(size: usize, what: &str) {
    let mut stdout = hio::hstdout().expect("semihosting stdout");
    writeln!(stdout, "static {size} {what}").expect("semihosting write");
}

impl<D: Drive> Host<D> {
    pub fn new(device: D) -> Self {
        Self {
            device,
            stdout: hio::hstdout().expect("semihosting stdout"),
            steps: 0,
            run: 0,
            #[cfg(feature = "arming")]
            pinged: [Instant::from_micros(0); OUTPUTS],
        }
    }

    pub fn link_up(&mut self) {
        let hello = Message::Hello(Hello::new(Role::Host, ww_client_server::GENERATION, TOKEN));
        let setup = Message::LinkSetup(LinkSetup {
            host_user_version: flash_budget_api::FLOOR_FULL_GID,
            host_max_message_len: 200,
            token: TOKEN,
            client_meta: None,
            host_user_wire: Some(flash_budget_api::FLOOR_WIRE_VERSION),
            host_model_wire: None,
        });
        for message in [hello, setup] {
            let (packet, len) = framed(&message);
            self.device.packet(&packet, len);
            assert!(
                self.device.sent(|sent| sent.iter().count()) > 0,
                "link setup"
            );
            self.device.sent(Packets::clear);
        }
    }

    /// Runs one measured step.
    fn step(&mut self, label: &str, step: impl FnOnce(&mut D)) {
        self.device.sent(Packets::clear);
        let top = paint();
        mark_start();
        step(&mut self.device);
        mark_end();
        let stack = high_water(top);
        let (steps, run) = (self.steps, self.run);
        writeln!(self.stdout, "bracket={steps} {label} run={run} ops=1")
            .expect("semihosting write");
        writeln!(self.stdout, "stack {stack} {label}").expect("semihosting write");
        self.steps += 1;
    }

    /// Sends a request, whose value has to be `expected`.
    fn request(&mut self, label: &str, path: &[u32], kind: PlainKind<'_>, expected: &[u8]) {
        let now = self.device.now() + STEP;
        self.device.set_now(now);
        let mut ids = [const { ResourceIndex::new(UNib32(0)) }; 4];
        for (to, id) in ids.iter_mut().zip(path) {
            *to = ResourceIndex::new(UNib32(*id));
        }
        let ids = ids.get(..path.len()).expect("a path of 4 ids at most");
        let mut message = [0; MESSAGE_LEN_MAX];
        let bytes = write_request(&mut message, SEQ, Priority::NORMAL, ids, kind).expect("fits");
        let (packet, len) = framed(&Message::Data { channel: 0, bytes });
        self.step(label, |device| device.packet(&packet, len));
        self.device.sent(|sent| check_answer(sent, expected, label));
    }

    pub fn write(&mut self, label: &str, level: u32, is_on: bool) {
        let mut buf = [0; 4];
        let value = is_on.to_ww_bytes(&mut buf).expect("fits");
        self.request(label, &[level, ON], PlainKind::Write(value), &[]);
        assert_eq!(self.device.is_on()[level as usize], is_on, "{label}");
    }

    /// The device looks at its deadlines, and none is over.
    pub fn idle(&mut self, label: &str) {
        let now = self.device.now() + STEP;
        self.device.plan(now);
        self.device.set_now(now);
        let before = self.device.is_on();
        self.step(label, D::idle);
        assert_eq!(self.device.is_on(), before, "{label}: the outputs");
    }

    pub fn finish(mut self) {
        writeln!(self.stdout, "arming: ok").expect("semihosting write");
    }
}

#[cfg(feature = "arming")]
impl<D: Drive> Host<D> {
    fn call(&mut self, label: &str, level: u32, method: u32, args: &[u8], expected: &[u8]) {
        self.request(label, &[level, 0, method], PlainKind::Call(args), expected);
    }

    /// Arms a level for the time of the API's author.
    pub fn arm(&mut self, label: &str, level: u32) {
        let take = ww_arming::Take {
            time: None,
            who: "conveyor",
        };
        let args = ww_arming::calls::ArmArgs { id: ID, take };
        let granted = ww_arming::Granted {
            time: ww_client_server::terms::Millis::new(UNib32(TIME.as_millis() as u32)),
            keeps_going: false,
        };
        let (mut buf, mut answer) = ([0; 64], [0; 16]);
        let args = args.to_ww_bytes(&mut buf).expect("fits");
        let granted = granted.to_ww_bytes(&mut answer).expect("fits");
        self.call(label, level, ww_arming::calls::ARM, args, granted);
        self.pinged[level as usize] = self.device.now();
    }

    pub fn ping(&mut self, label: &str, level: u32) {
        let (mut buf, mut answer) = ([0; 16], [0; 4]);
        let args = ww_arming::calls::PingArgs { id: ID };
        let args = args.to_ww_bytes(&mut buf).expect("fits");
        self.call(
            label,
            level,
            ww_arming::calls::PING,
            args,
            done(&mut answer),
        );
        self.pinged[level as usize] = self.device.now();
    }

    pub fn disarm(&mut self, label: &str, level: u32) {
        let (mut buf, mut answer) = ([0; 16], [0; 4]);
        let how = ww_arming::End::Closed;
        let args = ww_arming::calls::DisarmArgs { id: ID, how };
        let args = args.to_ww_bytes(&mut buf).expect("fits");
        self.call(
            label,
            level,
            ww_arming::calls::DISARM,
            args,
            done(&mut answer),
        );
        assert!(is_ended(level, ww_arming::Ended::Closed), "{label}");
    }

    /// When a level ends without another ping.
    pub fn deadline(&self, level: u32) -> Instant {
        self.pinged[level as usize] + TIME
    }

    pub fn now(&self) -> Instant {
        self.device.now()
    }

    /// The time goes on to the deadline of a level that is on.
    pub fn pass_deadline(&mut self, label: &str, level: u32) {
        assert!(self.device.is_on()[level as usize], "{label}: on before");
        self.device.set_now(self.deadline(level));
        self.step(label, D::idle);
        assert!(!self.device.is_on()[level as usize], "{label}: off after");
        assert!(is_ended(level, ww_arming::Ended::TimeOver), "{label}");
    }
}

/// The answer of a call that did what it was asked.
#[cfg(feature = "arming")]
fn done(buf: &mut [u8]) -> &[u8] {
    let done: Result<(), ww_arming::NotArmed> = Ok(());
    done.to_ww_bytes(buf).expect("fits")
}

/// Whether the last arming of a level ended by `why`, with its safe value written.
#[cfg(feature = "arming")]
fn is_ended(level: u32, why: ww_arming::Ended) -> bool {
    let state = crate::board::ARMS.state(wire_weaver::lifecycle::Place::new(level as u8));
    matches!(state, ww_arming::ArmState::Ended { end, .. } if end.why == why && end.done)
}

/// One message in one packet, as the host's framer writes it.
fn framed(message: &Message<'_>) -> ([u8; PACKET_LEN], usize) {
    let mut packet = [0; PACKET_LEN];
    let mut scratch = [0; MESSAGE_LEN_MAX];
    let (kind, payload) = message.encode(&mut scratch).expect("fits");
    let mut framer = TxFramer::<UsbFraming>::new(&mut packet);
    assert!(
        framer.write(kind, payload).expect("fits"),
        "one packet is enough"
    );
    let len = framer.flush();
    (packet, len)
}

/// The device sent one answer, with the value `expected`.
fn check_answer(sent: &mut Packets, expected: &[u8], label: &str) {
    let mut buf = [0; MESSAGE_LEN_MAX + PACKET_LEN];
    let mut framer = RxFramer::<UsbFraming>::new(&mut buf);
    let mut answers = 0;
    for packet in sent.iter() {
        framer.stage(packet).expect("a packet of the device");
        loop {
            framer.reassemble();
            let Some((kind, message)) = framer.message() else {
                break;
            };
            if Kind::from_repr(kind) != Some(Kind::Data2) {
                continue;
            }
            let (seq, reply) = read_reply(message).expect("an event");
            assert_eq!(seq, SEQ, "{label}: the request's seq");
            assert!(
                matches!(reply, Reply::Ran(value) if value == expected),
                "{label}: the answer, {reply:?}"
            );
            answers += 1;
        }
    }
    assert_eq!(answers, 1, "{label}: one answer");
}
