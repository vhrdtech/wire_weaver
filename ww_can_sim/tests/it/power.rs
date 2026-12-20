use std::time::Duration;

use ww_can_sim::{Event, Fault, Field};

use crate::{attach, classic_bus, errors, frame, observer, payloads};

#[tokio::test(start_paused = true)]
async fn a_power_loss_breaks_the_frame_off() {
    let bus = classic_bus();
    let (sender, other, receiver) = (attach(&bus), attach(&bus), observer(&bus));
    sender.try_send(frame(0x123, &[1; 8])).unwrap();
    other.try_send(frame(0x124, &[2; 8])).unwrap();
    bus.sleep(Duration::from_micros(50)).await;
    drop(sender);
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), [[2; 8]]);
    assert_eq!(bus.log()[0].event, Event::Error { field: Field::Data });
}

#[tokio::test(start_paused = true)]
async fn a_power_loss_after_the_crc_is_not_seen() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), observer(&bus));
    sender.try_send(frame(0x123, &[1, 2, 3])).unwrap();
    // 72 bits, and the last 10 are the CRC delimiter, the ACK slot, its delimiter and the end of frame
    bus.sleep(Duration::from_micros(62)).await;
    drop(sender);
    assert_eq!(receiver.recv().await.frame.data(), [1, 2, 3]);
    assert_eq!(errors(&bus), 0);
}

#[tokio::test(start_paused = true)]
async fn a_frame_some_receivers_have_is_gone_with_its_sender() {
    let bus = classic_bus();
    let (sender, receiver, missed) = (attach(&bus), observer(&bus), observer(&bus));
    bus.inject(Fault::LastEofBit {
        missed_by: vec![missed.key()],
    });
    sender.send(frame(0x123, &[1])).await.unwrap();
    assert_eq!(receiver.recv().await.frame.data(), [1]);
    drop(sender);
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), Vec::<Vec<u8>>::new(), "not repeated");
    assert_eq!(payloads(&missed), Vec::<Vec<u8>>::new(), "never received");
}

#[tokio::test(start_paused = true)]
async fn a_node_attached_during_a_frame_gets_the_next_one() {
    let bus = classic_bus();
    let (sender, receiver) = (attach(&bus), observer(&bus));
    sender.try_send(frame(0x123, &[1])).unwrap();
    sender.try_send(frame(0x123, &[2])).unwrap();
    bus.sleep(Duration::from_micros(1)).await;
    let late = observer(&bus);
    bus.wait_idle().await;
    assert_eq!(payloads(&receiver), [[1], [2]]);
    assert_eq!(payloads(&late), [[2]]);
}
