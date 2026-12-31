//! What a controller's timestamps say

use std::time::Duration;

use ww_can_sim::{Fault, Field, NodeConfig, Started};

use crate::{attach, classic_bus, frame};

#[tokio::test(start_paused = true)]
async fn a_marked_frame_tells_when_its_last_attempt_started() {
    let bus = classic_bus();
    let sender = attach(&bus);
    let near = attach(&bus);
    let far = bus.attach(NodeConfig {
        cable: Duration::from_nanos(500),
        ..NodeConfig::default()
    });
    bus.inject(Fault::Error(Field::Data));
    sender.send(frame(0x123, &[1])).await.unwrap();
    sender.send_marked(frame(0x124, &[2]), 9).await.unwrap();
    bus.wait_idle().await;

    let first = near.recv().await.started;
    let marked = near.recv().await.started;
    assert!(first > Duration::ZERO, "the failed attempt came before");
    assert!(marked > first);
    let started = Started {
        mark: 9,
        at: marked,
    };
    assert_eq!(sender.take_started(), Some(started));
    assert_eq!(sender.take_started(), None, "the other had no mark");
    let cable = Duration::from_nanos(500);
    assert_eq!(far.recv().await.started, first + cable);
    assert_eq!(far.recv().await.started, marked + cable);
}
