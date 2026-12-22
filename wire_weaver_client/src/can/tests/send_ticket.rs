//! When a message has left the bus's queue ([ChorusPort::send_tracked]).

use wire_weaver::Priority;

use super::*;

/// Frames the host's controller holds.
const MAILBOXES: usize = 3;

/// The host on a simulated bus, whose controller sends its frames in the order it got them.
fn host(name: &str, bus: &Bus, config: CanBusConfig) -> CanBus {
    let node = bus.attach(NodeConfig {
        mailboxes: MAILBOXES,
        ..NodeConfig::default()
    });
    let fd = config.format != CanFormat::Classic;
    CanBus::attach(name, SimInterface::new(node, fd), config).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_ticket_waits_for_the_messages_ahead() {
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let host = host("ticket", &bus, CanBusConfig::new());
    let node = bus.attach(NodeConfig {
        rx_fifo_len: 256,
        ..NodeConfig::default()
    });
    let mut port = host.chorus();
    let mut track = async |priority, message: &[u8]| {
        let ticket = port.send_tracked(1, priority, message).await.unwrap();
        ticket.sent()
    };
    let long = track(Priority::NORMAL, &[0; 600]).await;
    let last = track(Priority::LOWEST, &[1]).await;
    // the first frame is on the bus
    node.recv().await;
    let urgent = track(Priority::URGENT, &[2]).await;

    let urgent_at = urgent.await.unwrap();
    let long_at = long.await.unwrap();
    last.await.unwrap();
    assert!(urgent_at < long_at, "it passed the split one");

    let received = || std::iter::from_fn(|| node.try_recv()).count();
    let before = received();
    bus.wait_idle().await;
    let after = received();
    assert!(before > 60, "the long message went first: {before}");
    assert!(
        (1..=MAILBOXES).contains(&after),
        "in the controller: {after}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_ticket_tells_that_the_bus_closed() {
    // nobody acknowledges: the first frames never leave the controller, the rest wait
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let closing = host("ticket-closed", &bus, CanBusConfig::new());
    let mut port = closing.chorus();
    let mut tickets = vec![];
    for message in [&[0; 100][..], &[1]] {
        let ticket = port.send_tracked(1, Priority::NORMAL, message).await;
        tickets.push(ticket.unwrap());
    }
    let sending = tickets.remove(0).sent();
    tokio::pin!(sending);
    let early = tokio::time::timeout(Duration::from_millis(10), &mut sending).await;
    assert!(early.is_err(), "not all frames are handed over");
    closing.close().await.unwrap();
    let why = "CAN bus closed: closed by the host";
    assert_eq!(sending.await.unwrap_err(), why);
    assert_eq!(tickets.remove(0).sent().await.unwrap_err(), why);
    let refused = port.send_tracked(1, Priority::NORMAL, &[2]).await;
    assert_eq!(refused.unwrap_err(), why);
}

#[tokio::test(start_paused = true)]
async fn a_ticket_tells_that_the_interface_failed() {
    // the bus takes no CAN FD frame, whatever the interface says
    let bus = Bus::new(BusConfig::classic(BitRate::M1));
    let config = CanBusConfig::new().format(CanFormat::Fd { rate_switch: true });
    let host = host("ticket-failed", &bus, config);
    let ticket = host.chorus().send_tracked(1, Priority::NORMAL, &[0]).await;
    let why = ticket.unwrap().sent().await.unwrap_err();
    assert!(why.starts_with("CAN bus closed: send: "), "{why}");
}
