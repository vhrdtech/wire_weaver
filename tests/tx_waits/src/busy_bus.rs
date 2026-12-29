//! A node measures its waits on the simulated bus. What another node's controller stamped the frames with says when they
//! really started.

use std::time::Duration;

use wire_weaver::Priority;
use ww_can_sim::{
    BitRate, Bus, BusConfig, Crystal, Fault, Field, Frame, Id, Node, NodeConfig, SendError,
};
use ww_device::Clock;
use ww_device::can::TxStamp;
use ww_device::can::waits::LevelWaits;

use crate::id_of;
use crate::node::Waits;

const OWN: u8 = 1;
const RIVAL: u8 = 2;

fn frame(priority: Priority, source: u8, count: u8) -> Frame {
    let id = Id::extended(id_of(priority, source, count)).expect("29 bits");
    Frame::classic(id, &[count; 8]).expect("8 bytes")
}

/// A node with a TX FIFO of three frames, driven as a CAN driver does.
struct Driven {
    bus: Bus,
    node: Node,
    clock: Crystal,
    waits: Waits,
    stamps: Vec<TxStamp>,
}

impl Driven {
    fn new(bus: &Bus) -> Self {
        Driven {
            bus: bus.clone(),
            node: bus.attach(NodeConfig::default()),
            clock: Crystal::new(bus, Duration::ZERO, 0),
            waits: Waits::new(),
            stamps: Vec::new(),
        }
    }

    fn read_events(&mut self) {
        while let Some(event) = self.node.take_started() {
            let stamp = self.waits.started(event.mark, self.clock.at(event.at));
            self.stamps.extend(stamp);
        }
    }

    async fn send(&mut self, priority: Priority, count: u8, mark: Option<u8>) {
        let called = self.clock.now();
        let id = id_of(priority, OWN, count);
        loop {
            self.read_events();
            let marker = self.waits.queued(id, mark, called, self.clock.now());
            match self
                .node
                .try_send_marked(frame(priority, OWN, count), marker)
            {
                Ok(()) => return,
                Err(SendError::Full) => self.waits.refused(),
                Err(e) => panic!("the bus takes classic frames: {e}"),
            }
            self.bus.sleep(Duration::from_micros(1)).await;
        }
    }

    /// The numbers after the bus went idle.
    async fn settled(&mut self, priority: Priority) -> LevelWaits {
        for _ in 0..2 {
            self.read_events();
            if self.node.waiting() == 0 {
                self.waits.idle(self.clock.now());
            }
            self.bus.sleep(Duration::from_millis(1)).await;
        }
        self.waits.of(priority)
    }
}

fn observer(bus: &Bus) -> Node {
    bus.attach(NodeConfig {
        rx_fifo_len: 1000,
        ..NodeConfig::default()
    })
}

/// When the node's frames started, in µs, by the observer's controller.
fn starts(observer: &Node, bus_clock: &Crystal) -> Vec<u64> {
    let received = std::iter::from_fn(|| observer.try_recv());
    received
        .filter(|r| r.frame.id() == own_id(r.frame.data()[0]))
        .map(|r| bus_clock.at(r.started).as_micros())
        .collect()
}

fn own_id(count: u8) -> Id {
    Id::extended(id_of(Priority::NORMAL, OWN, count)).expect("29 bits")
}

fn classic_bus() -> Bus {
    Bus::new(BusConfig::classic(BitRate::M1))
}

#[tokio::test(start_paused = true)]
async fn frames_wait_for_more_urgent_ones_and_for_room() {
    let bus = classic_bus();
    let mut own = Driven::new(&bus);
    let observer = observer(&bus);
    let rival = bus.attach(NodeConfig {
        mailboxes: 10,
        ..NodeConfig::default()
    });
    for count in 0..10 {
        rival
            .try_send(frame(Priority::HIGHEST, RIVAL, count))
            .unwrap();
    }
    for count in 0..4 {
        own.send(Priority::NORMAL, count, (count == 2).then_some(77))
            .await;
    }
    bus.wait_idle().await;

    let waits = own.settled(Priority::NORMAL).await;
    let starts = starts(&observer, &own.clock);
    assert_eq!(starts.len(), 4);
    assert_eq!(waits.started.get(), 4);
    assert_eq!(waits.never_sent.get() + waits.events_lost.get(), 0);
    // All were called at 0. The fourth had no room until the first was out.
    let longest = waits.longest.expect("four went out");
    let (before, in_controller) = (longest.before.get(), longest.in_controller.get());
    assert_eq!(longest.id, id_of(Priority::NORMAL, OWN, 3));
    assert_eq!(u64::from(before) + u64::from(in_controller), starts[3]);
    assert!(u64::from(before) > starts[0], "until the first one was out");
    assert!(in_controller > 0, "two frames were ahead");
    assert_eq!(waits.before.0[0], 3, "the others had room at once");
    let stamps: Vec<_> = own.stamps.iter().map(|s| (s.mark, s.started)).collect();
    assert_eq!(stamps.len(), 1);
    assert_eq!((stamps[0].0, stamps[0].1.as_micros()), (77, starts[2]));
}

/// A failed attempt and its error frame are part of the wait in the controller.
#[tokio::test(start_paused = true)]
async fn a_repeated_frame_counts_until_its_last_attempt() {
    let bus = classic_bus();
    let mut own = Driven::new(&bus);
    let observer = observer(&bus);
    bus.inject(Fault::Error(Field::Data));
    own.send(Priority::NORMAL, 0, None).await;
    bus.wait_idle().await;
    let waits = own.settled(Priority::NORMAL).await;
    let starts = starts(&observer, &own.clock);
    let longest = waits.longest.expect("it went out");
    assert_eq!(starts, [u64::from(longest.in_controller.get())]);
    assert!(starts[0] > 0, "the failed attempt came before");
}

/// On a single bus the waiting frame stays in the controller and goes out once it is back.
#[tokio::test(start_paused = true)]
async fn a_bus_off_is_part_of_the_wait() {
    let bus = classic_bus();
    let mut own = Driven::new(&bus);
    let observer = observer(&bus);
    own.node.force_bus_off();
    own.send(Priority::NORMAL, 0, None).await;
    let received = observer.recv().await;
    let waits = own.settled(Priority::NORMAL).await;
    let longest = waits.longest.expect("it went out");
    let started = own.clock.at(received.started).as_micros();
    assert_eq!(u64::from(longest.in_controller.get()), started);
    // 128 times 11 recessive bits, at 1 Mbit/s
    assert!(started >= 1408, "{started} us");
}

#[tokio::test(start_paused = true)]
async fn the_newest_frame_goes_out_when_the_others_are_cancelled() {
    let bus = classic_bus();
    let mut own = Driven::new(&bus);
    let observer = observer(&bus);
    for count in 0..3 {
        own.send(Priority::NORMAL, count, None).await;
    }
    own.node.abort_all_but(1);
    own.waits.cancelled_all_but(1);
    bus.wait_idle().await;
    let waits = own.settled(Priority::NORMAL).await;
    let arrived = starts(&observer, &own.clock).len() as u32;
    assert!((1..=2).contains(&arrived), "with the one on the wire");
    assert_eq!(waits.started.get(), arrived);
    assert_eq!(waits.never_sent.get(), 3 - arrived);
    assert_eq!(waits.events_lost.get(), 0);
}

#[tokio::test(start_paused = true)]
async fn cancelled_frames_are_never_sent() {
    let bus = classic_bus();
    let mut own = Driven::new(&bus);
    let observer = observer(&bus);
    for count in 0..3 {
        own.send(Priority::NORMAL, count, None).await;
    }
    own.node.abort_pending();
    own.waits.cancelled();
    bus.wait_idle().await;
    let waits = own.settled(Priority::NORMAL).await;
    let arrived = starts(&observer, &own.clock).len() as u32;
    assert!(arrived <= 1, "only the one on the wire");
    assert_eq!(waits.started.get(), arrived);
    assert_eq!(waits.never_sent.get(), 3 - arrived);
    assert_eq!(waits.events_lost.get(), 0);
}
