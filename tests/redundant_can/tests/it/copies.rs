//! Copies, and buses that work.

use ww_can_sim::{Event, Fault};

use crate::station::{COUNTS, Setup, Station, World, ms, run, us};
use wire_weaver::Priority;

fn frames_of(bus: &ww_can_sim::Bus) -> Vec<(u32, Vec<u8>)> {
    bus.log()
        .into_iter()
        .filter_map(|entry| match entry.event {
            Event::Frame { frame, .. } => Some((frame.id().raw(), frame.data().to_vec())),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn both_buses_carry_the_same_frames_in_the_same_order() {
    run(async {
        for buses in COUNTS {
            for world in [World::classic(buses), World::fd(buses)] {
                let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
                // over the wrap of the count, two priorities, lengths of a DLC
                let lengths: &[usize] = if world.is_fd {
                    &[8, 12, 64]
                } else {
                    &[2, 5, 8]
                };
                for n in 0..200 {
                    let priority = match n % 5 {
                        0 => Priority::URGENT,
                        _ => Priority::NORMAL,
                    };
                    node.say_with(n, priority, lengths[usize::from(n) % 3]);
                }
                world.sleep(ms(100)).await;
                let frames = frames_of(&world.buses[0]);
                assert_eq!(frames.len(), 200);
                for bus in &world.buses {
                    assert_eq!(frames, frames_of(bus));
                }
                assert_eq!(host.heard(&node), (0..200).collect::<Vec<_>>());
                assert_eq!(host.link.get(), (0, 0), "no gap, no repeat");
                for bus in host.health() {
                    assert!(bus.rx.works);
                    assert_eq!((bus.rx.missing, bus.rx.differing, bus.rx.late), (0, 0, 0));
                }
            }
        }
    })
    .await;
}

/// The same setpoint twice in a row is two messages.
#[tokio::test(start_paused = true)]
async fn two_equal_messages_are_both_delivered() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            node.say(7);
            node.say(7);
            world.settle().await;
            assert_eq!(host.heard(&node), [7, 7]);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_frame_received_twice_on_one_bus_is_delivered_once() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            world.buses[0].inject(Fault::LastEofBit { missed_by: vec![] });
            node.say(1);
            node.say(2);
            world.settle().await;
            assert_eq!(host.heard(&node), [1, 2]);
        }
    })
    .await;
}

/// A node on bus 0 only makes that one busier: its copies come later, and in time.
#[tokio::test(start_paused = true)]
async fn a_busier_bus_carries_the_copies() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            let old = Station::single(&world, 3, Setup::default());
            for n in 0..300 {
                node.say(n);
                if n % 5 == 4 {
                    for more in 0..4 {
                        old.say_with(n / 5 * 4 + more, Priority::URGENT, 8);
                    }
                    world.sleep(us(1800)).await;
                }
            }
            world.settle().await;
            assert_eq!(host.heard(&node), (0..300).collect::<Vec<_>>());
            assert_eq!(host.heard(&old), (0..240).collect::<Vec<_>>());
            for bus in host.health() {
                assert_eq!((bus.rx.missing, bus.rx.late), (0, 0));
            }
            assert!(node.health().iter().all(|bus| bus.tx.cancelled == 0));
        }
    })
    .await;
}

/// More than the busier bus can carry goes on, as fast as it takes the frames, and everything arrives once.
#[tokio::test(start_paused = true)]
async fn a_busier_bus_that_is_full_loses_nothing() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            let old = Station::single(&world, 3, Setup::default());
            for n in 0..500 {
                node.say(n);
                old.say(n);
            }
            world.sleep(ms(300)).await;
            assert_eq!(host.heard(&node), (0..500).collect::<Vec<_>>());
            assert_eq!(host.heard(&old), (0..500).collect::<Vec<_>>());
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn nodes_on_one_bus_talk_with_redundant_ones() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            let old = Station::single(&world, 3, Setup::default());
            for n in 0..100 {
                node.say(n);
                old.say(n);
                host.say(n);
            }
            world.sleep(ms(100)).await;
            let all: Vec<_> = (0..100).collect();
            for (to, from) in [
                (&node, &old),
                (&host, &old),
                (&old, &node),
                (&old, &host),
                (&host, &node),
            ] {
                assert_eq!(to.heard(from), all, "{} from {}", to.id, from.id);
            }
            // the other buses don't miss what the old node says only on bus 0
            for bus in host.health() {
                assert_eq!((bus.rx.missing, bus.rx.works), (0, true));
            }
        }
    })
    .await;
}

/// It starts at its first count again, close to the last frames of its life before.
#[tokio::test(start_paused = true)]
async fn a_node_that_starts_again_is_heard_at_once() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let host = Station::new(&world, 2, Setup::default());
            for (lives, said) in [3u16, 20, 40, 64, 70].into_iter().enumerate() {
                let node = Station::new(&world, 1, Setup::default());
                for n in 0..said {
                    node.say(n);
                }
                world.sleep(ms(10)).await;
                assert_eq!(host.heard(&node).len(), usize::from(said), "life {lives}");
                host.forget();
                drop(node);
                // it takes a boot of 5 ms, and one after it is cut off in the middle of its frames
                world.sleep(ms(5)).await;
            }
        }
    })
    .await;
}

/// The host reads nothing for 4 ms, longer than the count takes to come round, then everything at once.
#[tokio::test(start_paused = true)]
async fn a_stalled_receiver_tells_copies_from_new_frames() {
    run(async {
        for buses in COUNTS {
            for stamps in [true, false] {
                let world = World::classic(buses);
                let node = Station::new(&world, 1, Setup::default());
                let setup = Setup {
                    stamps,
                    ..Setup::default()
                };
                let host = Station::new(&world, 2, setup);
                for round in 0..10 {
                    host.stalled.set(true);
                    // the task that reads sees it with the first of them
                    for n in 0..28 {
                        node.say(round * 28 + n);
                    }
                    world.sleep(ms(5)).await;
                    host.wake();
                    world.sleep(ms(1)).await;
                }
                assert_eq!(host.heard(&node), (0..280).collect::<Vec<_>>(), "{stamps}");
                assert_eq!(host.link.get(), (0, 0));
            }
        }
    })
    .await;
}
