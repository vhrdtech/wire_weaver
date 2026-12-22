//! The ignored tests need a vcan interface, `vcan0` or the one `WW_VCAN` names: `just hw-vcan` runs them once root
//! added it (`ip link add dev vcan0 type vcan && ip link set vcan0 mtu 72 up`). The one on a real controller needs the
//! interface `WW_CAN` names, up on a bus with another node, and `CAP_NET_ADMIN`: `just hw-socketcan`.

use std::num::NonZeroU8;
use std::sync::Arc;
use std::time::Duration;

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

/// What a switch changes, without a socket.
fn link() -> Link {
    Link {
        window: TxWindow::new(InFlight::new()),
        switches: AtomicU32::new(0),
    }
}

#[test]
fn an_interface_down_by_us_is_told_from_one_down_by_others() {
    let link = link();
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
