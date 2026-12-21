//! The ignored tests need a vcan interface, `vcan0` or the one `WW_VCAN` names: `just hw-vcan` runs them once root
//! added it (`ip link add dev vcan0 type vcan && ip link set vcan0 mtu 72 up`).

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
