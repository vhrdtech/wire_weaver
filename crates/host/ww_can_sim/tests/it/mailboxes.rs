use std::time::Duration;

use ww_can_sim::{FifoFull, NodeConfig, Outcome, SendError, TxOrder};

use crate::{attach, classic_bus, frame, observer, payloads};

/// Frames with one identifier, queued as mailboxes get free, as the receiver gets them
async fn order_of(tx_order: TxOrder) -> Vec<u8> {
    let bus = classic_bus();
    let sender = bus.attach(NodeConfig {
        tx_order,
        ..NodeConfig::default()
    });
    let receiver = observer(&bus);
    for byte in 0..6 {
        sender.send(frame(0x123, &[byte])).await.unwrap();
    }
    bus.wait_idle().await;
    payloads(&receiver).concat()
}

#[tokio::test(start_paused = true)]
async fn priority_order_mixes_up_equal_identifiers() {
    assert_eq!(order_of(TxOrder::Request).await, [0, 1, 2, 3, 4, 5]);
    // frame 3 takes mailbox 0 as soon as it is free and goes before 1 and 2, and so on (RM0008, transmit priority
    // by identifier)
    assert_eq!(order_of(TxOrder::Priority).await, [0, 3, 4, 5, 1, 2]);
}

#[tokio::test(start_paused = true)]
async fn priority_order_sends_the_lowest_identifier_first() {
    let bus = classic_bus();
    let sender = bus.attach(NodeConfig {
        tx_order: TxOrder::Priority,
        ..NodeConfig::default()
    });
    let receiver = observer(&bus);
    for id in [3, 1, 2] {
        sender.try_send(frame(id, &[id as u8])).unwrap();
    }
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver).concat(), [1, 2, 3]);
}

#[tokio::test(start_paused = true)]
async fn a_full_node_waits_or_refuses() {
    let bus = classic_bus();
    let (sender, _receiver) = (attach(&bus), attach(&bus));
    for byte in 0..3 {
        sender.try_send(frame(1, &[byte])).unwrap();
    }
    assert_eq!(sender.try_send(frame(1, &[3])), Err(SendError::Full));
    sender.send(frame(1, &[3])).await.unwrap();
    assert_eq!(sender.stats().sent, 1, "one mailbox had to get free");
    sender.flush().await;
    assert_eq!(sender.stats().sent, 4);
}

#[tokio::test(start_paused = true)]
async fn an_unread_fifo_overflows() {
    for (fifo_full, kept) in [
        (FifoFull::DropNew, [0, 1, 2]),
        (FifoFull::ReplaceNewest, [0, 1, 4]),
        (FifoFull::ReplaceOldest, [2, 3, 4]),
    ] {
        let bus = classic_bus();
        let sender = attach(&bus);
        let receiver = bus.attach(NodeConfig {
            fifo_full,
            ..NodeConfig::default()
        });
        for byte in 0..5 {
            sender.send(frame(1, &[byte])).await.unwrap();
        }
        bus.wait_idle().await;
        assert_eq!(payloads(&receiver).concat(), kept, "{fifo_full:?}");
        assert_eq!(receiver.stats().rx_lost, 2, "{fifo_full:?}");
        assert_eq!(sender.stats().sent, 5, "the sender doesn't notice");
    }
}

#[tokio::test(start_paused = true)]
async fn queued_frames_can_be_dropped() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), observer(&bus));
    for byte in 0..3 {
        sender.try_send(frame(1, &[byte])).unwrap();
    }
    receiver.recv().await;
    // the second one waits for the intermission to end
    assert_eq!(sender.abort_pending(), 2);
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), Vec::<Vec<u8>>::new());
}

#[tokio::test(start_paused = true)]
async fn the_oldest_frames_can_be_dropped() {
    for is_on_wire in [false, true] {
        let bus = classic_bus();
        let (sender, receiver) = (attach(&bus), observer(&bus));
        for byte in 0..3 {
            sender.try_send(frame(1, &[byte])).unwrap();
        }
        if is_on_wire {
            bus.sleep(Duration::from_micros(20)).await;
        }
        assert_eq!(sender.abort_all_but(3), 0);
        // the one on the wire ends its attempt
        let dropped = if is_on_wire { 1 } else { 2 };
        assert_eq!(sender.abort_all_but(1), dropped);
        assert_eq!(sender.try_send(frame(1, &[3])).is_ok(), !is_on_wire);
        bus.wait_idle().await;
        let sent: &[&[u8]] = if is_on_wire {
            &[&[0], &[2]]
        } else {
            &[&[2], &[3]]
        };
        assert_eq!(payloads(&receiver), sent);
    }
}

/// The get index of a TX FIFO stays at the frame on the wire. Without a FIFO each mailbox is free at once.
#[tokio::test(start_paused = true)]
async fn cancelled_frames_behind_one_on_the_wire_keep_their_places() {
    for (tx_order, is_free) in [(TxOrder::Request, false), (TxOrder::Priority, true)] {
        let bus = classic_bus();
        let _receiver = observer(&bus);
        let sender = bus.attach(NodeConfig {
            tx_order,
            ..NodeConfig::default()
        });
        for byte in 0..3 {
            sender.try_send(frame(1, &[byte])).unwrap();
        }
        bus.sleep(Duration::from_micros(20)).await;
        assert_eq!(sender.abort_pending(), 2);
        assert_eq!(sender.try_send(frame(1, &[3])).is_ok(), is_free);
        bus.wait_idle().await;
        for byte in 4..7 {
            sender.try_send(frame(1, &[byte])).unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_reset_controller_forgets_its_frames() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), observer(&bus));
    for byte in 0..3 {
        sender.try_send(frame(1, &[byte])).unwrap();
    }
    bus.sleep(Duration::from_micros(20)).await;
    let taken = sender.take_back();
    sender.reset();
    assert_eq!(sender.waiting(), 0);
    for back in &taken {
        assert_eq!(sender.outcome(back.place), None);
    }
    for byte in 3..6 {
        sender.try_send(frame(1, &[byte])).unwrap();
    }
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver).concat(), [3, 4, 5]);
}

#[tokio::test(start_paused = true)]
async fn frames_are_taken_back_in_their_order_with_what_became_of_them() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), observer(&bus));
    for byte in 0..3 {
        sender.try_send(frame(1, &[byte])).unwrap();
    }
    bus.sleep(Duration::from_micros(20)).await;
    let taken = sender.take_back();
    let bytes: Vec<_> = taken.iter().map(|back| back.frame.data()[0]).collect();
    assert_eq!(bytes, [0, 1, 2]);
    assert_eq!(sender.take_back(), []);
    // the first one is on the wire
    assert_eq!(sender.outcome(taken[0].place), None);
    assert_eq!(sender.outcome(taken[1].place), Some(Outcome::NotSent));
    assert_eq!(
        sender.try_send(frame(1, &[3])),
        Err(SendError::Full),
        "no room before that attempt is over"
    );
    bus.wait_idle().await;
    assert_eq!(sender.outcome(taken[0].place), Some(Outcome::Sent));
    assert_eq!(sender.outcome(taken[0].place), None, "told once");
    sender.try_send(frame(1, &[3])).unwrap();
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), [vec![0], vec![3]]);
}

/// The buffer for the stop has its own place, and its frame goes before the first one of the mailboxes only with a lower
/// identifier.
#[tokio::test(start_paused = true)]
async fn the_stop_buffer_competes_with_the_mailboxes_by_identifier() {
    for (id, order) in [(1, [9, 0]), (3, [0, 9])] {
        let bus = classic_bus();
        let sender = bus.attach(NodeConfig {
            stop_buffer: true,
            ..NodeConfig::default()
        });
        let receiver = observer(&bus);
        sender.try_send(frame(2, &[0])).unwrap();
        let place = sender.try_send_stop(frame(id, &[9]), None).unwrap();
        assert!(sender.has_stop());
        assert_eq!(
            sender.try_send_stop(frame(id, &[9]), None),
            Err(SendError::Full)
        );
        bus.wait_idle().await;
        assert_eq!(payloads(&receiver).concat(), order);
        assert_eq!(sender.outcome(place), Some(Outcome::Sent));
    }
}

/// Taking the mailboxes back leaves the stop where it is, and it has a cancel of its own.
#[tokio::test(start_paused = true)]
async fn the_stop_buffer_is_cancelled_by_itself() {
    let bus = classic_bus();
    let sender = bus.attach(NodeConfig {
        stop_buffer: true,
        ..NodeConfig::default()
    });
    let receiver = observer(&bus);
    sender.try_send(frame(2, &[0])).unwrap();
    let place = sender.try_send_stop(frame(1, &[9]), None).unwrap();
    assert_eq!(sender.take_back().len(), 1);
    assert_eq!((sender.waiting(), sender.outcome(place)), (1, None));
    sender.cancel_stop();
    assert_eq!(sender.waiting(), 0);
    assert_eq!(sender.outcome(place), Some(Outcome::NotSent));
    bus.wait_idle().await;
    assert!(payloads(&receiver).is_empty());
}
