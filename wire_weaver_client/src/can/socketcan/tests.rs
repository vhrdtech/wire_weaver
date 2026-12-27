//! The ignored tests need a vcan interface, `vcan0` or the one `WW_VCAN` names: `just hw-vcan` runs them once root
//! added it (`ip link add dev vcan0 type vcan && ip link set vcan0 mtu 72 up`). The one on a real controller needs the
//! interface `WW_CAN` names, up on a bus with another node, and `CAP_NET_ADMIN`: `just hw-socketcan`.

use std::num::NonZeroU8;
use std::os::unix::net::UnixDatagram;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures_lite::future::poll_once;

use super::*;

/// Frames sent in one test: past the count's 64, so a split message would wrap.
const FRAMES: u32 = 200;
/// How long a test waits for its frames before it fails as hung.
const HANG: Duration = Duration::from_secs(10);

fn vcan() -> String {
    std::env::var("WW_VCAN").unwrap_or_else(|_unset| "vcan0".to_owned())
}

#[tokio::test]
async fn an_unknown_interface_is_named() {
    let Err(e) = SocketCan::open("ww_none0", InFlight::new()) else {
        panic!("no such interface");
    };
    assert!(
        e.to_string().contains("no network interface ww_none0"),
        "{e}"
    );
}

#[tokio::test]
async fn a_name_too_long_is_refused() {
    let Err(e) = SocketCan::open("a_name_of_sixteen", InFlight::new()) else {
        panic!("IFNAMSIZ is 16 with its NUL");
    };
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
}

#[test]
fn an_interface_down_by_us_is_told_from_one_down_by_others() {
    let link = Link::new(InFlight::new());
    let idle = link.switches();
    assert!(!link.was_switched(idle), "somebody else took it down");
    let switching = Switching::start(&link);
    assert!(link.was_switched(idle), "a call that began before");
    let during = link.switches();
    drop(switching);
    assert!(link.was_switched(during), "a call that began during it");
    assert!(link.was_switched(idle), "a call that spans it");
    assert!(!link.was_switched(link.switches()), "it is over");
}

/// A datagram socket in place of the CAN one, and the end that writes to it.
fn on_a_pair() -> (SocketCan, UnixDatagram) {
    let (socket, other) = UnixDatagram::pair().expect("a pair of sockets");
    socket.set_nonblocking(true).expect("a socket");
    // SAFETY: an OwnedFd stays open and keeps its descriptor until the AsyncFd drops it.
    let fd = unsafe { AsyncFd::register(OwnedFd::from(socket)) };
    let can = SocketCan {
        fd: fd.expect("a runtime with IO"),
        interface: "pair".to_owned(),
        index: 0,
        fd_frames: false,
        link: Arc::new(Link::new(InFlight::new())),
        rates: None,
        confirm_timeout: InFlight::new().timeout(),
        lost: AtomicU32::new(0),
        drops: AtomicU32::new(0),
    };
    (can, other)
}

fn refused() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

#[tokio::test]
async fn a_link_that_stays_down_ends_a_waiting_receive() {
    let (can, _other) = on_a_pair();
    let mut receiving = pin!(can.receive());
    assert!(poll_once(&mut receiving).await.is_none(), "no frame yet");

    let settle = |switched| can.link.settle(switched, can.fd.get_ref());
    settle(Ok(())).expect("switched");
    settle(Err(NotSwitched::Untouched(refused()))).expect_err("not switched");
    settle(Err(NotSwitched::Back(refused()))).expect_err("not switched");
    let waits = poll_once(&mut receiving).await.is_none();
    assert!(waits, "the link is up after each of them");

    // nothing waits on the socket: a receive during the switch took the error
    settle(Err(NotSwitched::Down(refused()))).expect_err("not switched");
    let e = receiving.await.expect_err("the link is down");
    assert_eq!(e.kind(), io::ErrorKind::NetworkDown, "{e}");
    let again = can.receive().await.expect_err("still down");
    assert_eq!(again.kind(), io::ErrorKind::NetworkDown);

    settle(Ok(())).expect("switched");
    assert!(poll_once(can.receive()).await.is_none(), "up again");
}

#[tokio::test(start_paused = true)]
async fn only_a_link_that_went_down_frees_the_frames_in_flight() {
    let (can, _other) = on_a_pair();
    let window = &can.link.window;
    let frame = |id| CanFrame::new(id, true, &[]).expect("a classic frame");
    window.reserve(frame(1)).await.expect("a free place");
    let settled = can
        .link
        .settle(Err(NotSwitched::Untouched(refused())), can.fd.get_ref());
    settled.expect_err("not switched");
    let e = window.reserve(frame(2)).await;
    let e = e.expect_err("still in flight");
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);

    let settled = can
        .link
        .settle(Err(NotSwitched::Back(refused())), can.fd.get_ref());
    settled.expect_err("not switched");
    let reserved = window.reserve(frame(3)).await;
    reserved.expect("the frame in flight is lost");
}

/// The controller of a `vcan` never restarts, so nothing else frees the place.
#[tokio::test]
async fn taking_back_on_a_virtual_interface_frees_the_window() {
    let (can, _other) = on_a_pair();
    let frame = CanFrame::new(1, true, &[]).expect("a classic frame");
    can.send(&frame).await.expect("written");
    assert!(poll_once(can.settled()).await.is_none(), "in flight");
    assert_eq!(can.take_back().await.unwrap(), TakeBack::Dropped);
    assert!(poll_once(can.settled()).await.is_some(), "a free window");
}

#[test]
fn an_own_frame_is_known_by_its_identifier_and_data() {
    let fd = |id, data: &[u8], rate_switch| CanFrame::fd(id, true, data, rate_switch).unwrap();
    let sent = fd(1, &[7; 12], true);
    assert!(is_same(&sent, &fd(1, &[7; 12], false)));
    assert!(!is_same(&sent, &fd(2, &[7; 12], true)), "the next count");
    assert!(!is_same(&sent, &fd(1, &[8; 12], true)));
}

#[test]
fn an_interface_that_is_gone_holds_no_frame() {
    assert!(is_stopped(7, "ww_none0"));
}

#[tokio::test]
#[ignore = "needs a vcan interface: just hw-vcan"]
async fn a_virtual_interface_has_no_bit_rates_to_switch() {
    let socket = SocketCan::open(&vcan(), InFlight::new()).expect("a vcan interface");
    assert_eq!(socket.bit_rates(), None);
    let rates = BusBitRates {
        nominal: ww_si::Fixed::new(500_000),
        data: socket.is_fd().then_some(ww_si::Fixed::new(2_000_000)),
    };
    let e = socket.set_bit_rates(rates).await.expect_err("no bit rates");
    assert_eq!(e.kind(), io::ErrorKind::Unsupported);
}

/// Half the bit rate and back, with a receive and a send on their way each time.
#[tokio::test]
#[ignore = "needs a CAN controller and CAP_NET_ADMIN: just hw-socketcan"]
async fn a_real_controller_switches_and_returns() {
    let interface = std::env::var("WW_CAN").expect("WW_CAN names the interface");
    let socket =
        Arc::new(SocketCan::open(&interface, InFlight::new()).expect("a CAN interface that is up"));
    let found = socket.bit_rates().expect("the interface of a controller");
    let half = BusBitRates {
        nominal: ww_si::Fixed::new(found.nominal.get() / 2),
        data: found.data,
    };
    let timing = || {
        let rates = socket.rates.as_ref().expect("a controller");
        links::setup(rates.index)
            .expect("the kernel answers")
            .expect("a controller")
    };
    let before = timing();
    let receiver = tokio::spawn({
        let socket = socket.clone();
        async move {
            loop {
                if let Err(e) = socket.receive().await {
                    return e;
                }
            }
        }
    });
    socket.check_bit_rates(half).await.expect("CAP_NET_ADMIN");
    socket.set_bit_rates(half).await.expect("half the bit rate");
    assert_eq!(timing().rates, half);
    socket.set_bit_rates(found).await.expect("the old bit rate");
    assert_eq!(timing(), before, "the sample points too");
    assert!(!receiver.is_finished(), "the socket outlives both switches");
    let frame = CanFrame::new(1, false, &[]).expect("a classic frame");
    for _ in 0..3 {
        let sent = socket.send(&frame).await;
        sent.expect("another node acknowledges at the old bit rate");
    }
    receiver.abort();
}

/// Sends frames of falling identifiers, which a controller sending by identifier would reorder, and checks another
/// socket on the same interface sees them in request order.
async fn frames_arrive_in_request_order(in_flight: InFlight) {
    let interface = vcan();
    let tx =
        Arc::new(SocketCan::open(&interface, in_flight).expect("a vcan interface: just hw-vcan"));
    let rx = SocketCan::open(&interface, InFlight::new()).expect("a second socket");
    // the sender's own frames come back on its receive path, which confirms them
    let confirmations = tokio::spawn({
        let tx = tx.clone();
        async move { tx.receive().await }
    });
    let frames: Vec<CanFrame> = (0..FRAMES)
        .map(|n| {
            let id = 0x1FFF_FFFF - n;
            let data = n.to_le_bytes();
            if tx.is_fd() && n % 2 == 1 {
                let data: Vec<u8> = data.iter().copied().cycle().take(12).collect();
                CanFrame::fd(id, true, &data, true).expect("a DLC length")
            } else {
                CanFrame::new(id, true, &data).expect("a classic frame")
            }
        })
        .collect();
    let send = async {
        for frame in &frames {
            tx.send(frame).await.expect("confirmed by the interface");
        }
    };
    let receive = async {
        let mut received = Vec::new();
        while received.len() < frames.len() {
            received.push(rx.receive().await.expect("a frame"));
        }
        received
    };
    let ((), received) = tokio::time::timeout(HANG, async { tokio::join!(send, receive) })
        .await
        .expect("all frames within the hang limit");
    assert_eq!(received, frames);
    assert_eq!(rx.take_rx_overflows(), 0);
    confirmations.abort();
}

#[tokio::test]
#[ignore = "needs a vcan interface: just hw-vcan"]
async fn one_frame_in_flight_keeps_the_order() {
    frames_arrive_in_request_order(InFlight::new()).await;
}

#[tokio::test]
#[ignore = "needs a vcan interface: just hw-vcan"]
async fn a_window_of_frames_keeps_the_order_of_a_fifo() {
    let frames = NonZeroU8::new(8).expect("not zero");
    frames_arrive_in_request_order(InFlight::new().frames(frames)).await;
}

#[tokio::test]
#[ignore = "needs a vcan interface: just hw-vcan"]
async fn a_frame_nobody_confirms_times_out() {
    let in_flight = InFlight::new().confirm_timeout(Duration::from_millis(100));
    let tx = SocketCan::open(&vcan(), in_flight).expect("a vcan interface: just hw-vcan");
    let frame = CanFrame::new(1, false, &[]).expect("a classic frame");
    tx.send(&frame).await.expect("a free place");
    // nothing reads the sender's own frames, so nothing confirms the first
    let e = tx.send(&frame).await.expect_err("never confirmed");
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
}
