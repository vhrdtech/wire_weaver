//! What a sign of life costs on CAN and on USB (SRV-118): one board feeds its hold on another over a simulated bus.

use std::fmt::Write;
use std::time::Duration;

use board_sim::can::{CanBuffers, TokioClock, node_id};
use tokio::task::LocalSet;
use ww_can_sim::{BitRate, Bus, BusConfig, Event, Frame, NodeConfig};
use ww_device::Server;
use ww_device::client::hold::{HOLD_SLOT_LEN, Holder};
use ww_device::client::{Client, LINK_MESSAGE_LEN_MAX, Peer};
use ww_link::can::CanId;
use ww_link::{CanFraming, FramingRx, FramingTx, UsbFraming};

use crate::board::token;
use crate::hold_tests::{Held, device_config, new_holds, remote};

/// The longest message.
const LEN_MAX: usize = 512;
/// A packet of USB full speed.
const USB_PACKET_LEN: usize = 64;
/// Signs a client gives in one hold time.
const SIGNS: u32 = 3;

/// The frames of one sign of life and of its answer.
async fn sign_of_life() -> Vec<Frame> {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let (holder, held) = (1, 2);
    let node = bus.attach(NodeConfig::default());
    tokio::task::spawn_local(async move {
        let mut buffers = CanBuffers::new(LEN_MAX);
        let (tx, rx) = buffers.halves(node, node_id(held));
        let (mut scratch, mut events) = ([0; LEN_MAX], [0; LEN_MAX]);
        let clock = TokioClock::start();
        let mut server = Server::new(device_config(), tx, rx, clock, &mut scratch, &mut events)
            .with_lifecycle(new_holds());
        loop {
            let ready = server.wait().await;
            server.handle(ready, &mut Held).await;
        }
    });

    let peer: &'static Peer<2, HOLD_SLOT_LEN, TokioClock> =
        Box::leak(Box::new(Peer::with_clock(TokioClock::start())));
    let node = bus.attach(NodeConfig::default());
    tokio::task::spawn_local(async move {
        let mut buffers = CanBuffers::new(LEN_MAX);
        let (tx, rx) = buffers.halves(node, node_id(holder));
        let mut scratch = [0; LINK_MESSAGE_LEN_MAX];
        let link = peer.at(node_id(held), remote::link_config(token));
        let mut client = Client::new(tx, rx, TokioClock::start(), &mut scratch, [link]);
        client.run().await
    });

    let remote = remote::Remote::new(peer);
    remote.connected().await;
    // a token is 64 random bits
    let me = Holder::new(0x9122_3344_5566_7788, "remote");
    let path = remote.motor().hold_path();
    let taken = remote.link().take_hold(me, path, None).await;
    let mut hold = taken.expect("nobody else holds it");
    // a sign is due after a third of the hold time, and what else the start of a session sends is over
    tokio::time::sleep(Duration::from_millis(200)).await;
    let before = bus.log().len();
    let fed = remote.link().feed_hold(&mut hold).await;
    assert!(fed.expect("answered").is_some(), "the sign was due");
    let log = bus.log();
    let frames = log[before..].iter().map(|entry| match entry.event {
        Event::Frame { frame, .. } => frame,
        other => panic!("{other:?} on a bus without faults"),
    });
    frames.collect()
}

/// The link layer's head of the frame's identifier.
fn head(frame: &Frame) -> CanId {
    CanId::from_raw(frame.id().raw()).expect("a frame of the link")
}

/// The messages in `frames`, each with its length in a USB packet, head included.
fn messages(frames: &[Frame]) -> Vec<(usize, usize)> {
    let mut assembly = [0; LEN_MAX];
    let mut rx = FramingRx::<CanFraming>::new(&mut assembly);
    let mut messages = vec![];
    for frame in frames {
        rx.stage_with((), head(frame).head, frame.data())
            .expect("room for a frame");
        rx.reassemble();
        if let Some((channel, message)) = rx.message() {
            let mut packet = [0; USB_PACKET_LEN];
            let mut tx = FramingTx::<UsbFraming>::new(&mut packet);
            assert!(tx.write(channel, message).expect("a short message"));
            messages.push((message.len(), tx.flush()));
        }
    }
    messages
}

/// How long `frames` keep a bus of 1 Mbit/s busy.
async fn busy(frames: Vec<Frame>) -> Duration {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let [from, to] = [(); 2].map(|()| bus.attach(NodeConfig::default()));
    for frame in &frames {
        from.send(*frame).await.expect("a bus without faults");
    }
    for _ in &frames {
        to.recv().await;
    }
    let log = bus.log();
    assert_eq!(log.len(), frames.len(), "each frame once");
    log.last().expect("frames were sent").at
}

fn paused<T>(future: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a runtime");
    LocalSet::new().block_on(&runtime, future)
}

#[test]
fn book_output_sign_of_life() {
    let frames = paused(sign_of_life());
    let asked = frames.iter().filter(|f| head(f).source == 1).count();
    let messages = messages(&frames);
    assert_eq!(messages.len(), 2, "a sign and its answer: {messages:?}");
    let [(sign, sign_usb), (answer, answer_usb)] = [messages[0], messages[1]];
    let busy = paused(busy(frames.clone()));

    let mut out = String::new();
    let mut row = |what: &str, sign: usize, answer: usize| {
        writeln!(out, "{what:<34} {sign:>4} {answer:>7}").expect("writes to a String");
    };
    row("message, bytes", sign, answer);
    row("in a USB packet, bytes", sign_usb, answer_usb);
    row("classic CAN, frames", asked, frames.len() - asked);
    let mut out = format!("{:<34} {:>4} {:>7}\n{out}", "", "sign", "answer");
    writeln!(
        out,
        "\nboth on CAN at 1 Mbit/s: {} us\nbus load with {SIGNS} signs in a hold time",
        busy.as_micros()
    )
    .expect("writes to a String");
    for (time, name) in [(100, "100 ms"), (500, "500 ms"), (2000, "2 s")] {
        let percent = 100.0 * f64::from(SIGNS) * busy.as_secs_f64() * 1000.0 / f64::from(time);
        writeln!(out, "  {name:>6}  {percent:.2} %").expect("writes to a String");
    }
    book_outputs::check("lifecycle/sign_of_life.txt", &out);
}
