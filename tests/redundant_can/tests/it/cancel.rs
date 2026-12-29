//! Every row of the table of cancelled frames, and what happens without cancelling.

use crate::station::{COUNTS, Rule, Setup, Station, World, ms, run, us};

const FAULTY: Setup = Setup {
    tx_queue: 3,
    rx_queue: 31,
    cancels: false,
    stamps: true,
    first_count: 0,
    rule: Rule::FirstCopy,
    wrong_on: None,
};

/// Node 1 sends 0 while its bus 1 is cut, and bus-off or not, then 1..=3 on the others. Bus 1 is back 30 ms later. What node 2 hears.
async fn stale(buses: usize, setup: Setup, bus_off: bool) -> Vec<u16> {
    let world = World::classic(buses);
    let node = Station::new(&world, 1, setup);
    let host = Station::new(&world, 2, Setup::default());
    node.say(0);
    // on its way on both buses
    world.sleep(us(30)).await;
    if bus_off {
        node.nodes[1].force_bus_off();
    }
    node.nodes[1].set_connected(false);
    world.sleep(ms(1)).await;
    for n in 1..4 {
        node.say(n);
    }
    world.sleep(ms(30)).await;
    node.nodes[1].set_connected(true);
    world.settle().await;
    host.heard(&node)
}

/// The danger the cancelling is for: the frame that waited on bus 1 runs its request twice.
#[tokio::test(start_paused = true)]
async fn without_cancelling_a_stale_frame_passes_as_a_new_one() {
    run(async {
        for buses in COUNTS {
            assert_eq!(stale(buses, FAULTY, true).await, [0, 1, 2, 3, 0]);
            // cut, the bus got the next ones too, until its queue was full
            assert_eq!(stale(buses, FAULTY, false).await, [0, 1, 2, 3, 0, 1, 2]);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_stale_frame_is_never_delivered() {
    run(async {
        for buses in COUNTS {
            for bus_off in [true, false] {
                let setup = Setup::default();
                assert_eq!(
                    stale(buses, setup, bus_off).await,
                    [0, 1, 2, 3],
                    "{bus_off}"
                );
            }
        }
    })
    .await;
}

/// Bus 1 is cut. Bus 0 sends the first frame and leaves, so only bus 1 has the later ones, and sends them when it is back.
#[tokio::test(start_paused = true)]
async fn the_frames_that_no_bus_sent_stay() {
    run(async {
        for (cut, taken) in [(1, 0), (5, 1), (40, 1)] {
            let world = World::classic(2);
            let setup = Setup {
                tx_queue: 8,
                ..Setup::default()
            };
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, setup));
            node.nodes[1].set_connected(false);
            for n in 0..6 {
                node.say(n);
            }
            // the first frame is over, and the second one is on the wire
            world.sleep(us(200)).await;
            node.nodes[0].force_bus_off();
            world.sleep(ms(cut)).await;
            assert_eq!(node.nodes[1].waiting(), 6 - taken, "{cut} ms");
            assert_eq!(node.health()[1].tx.cancelled, taken as u32);
            node.nodes[1].set_connected(true);
            world.settle().await;
            assert_eq!(host.heard(&node), [0, 1, 2, 3, 4, 5], "{cut} ms");
            assert_eq!(host.link.get(), (0, 0));
            assert_eq!(node.failed.get(), 0);
            assert!(node.health()[1].tx.works);
        }
    })
    .await;
}

/// Bus 1 is stuck for any time around the window: what waits there comes in time as a copy, or not at all.
#[tokio::test(start_paused = true)]
async fn a_bus_stuck_for_any_time_repeats_nothing() {
    run(async {
        for buses in COUNTS {
            for stuck in (100..9000).step_by(97) {
                let world = World::classic(buses);
                let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
                node.nodes[1].set_connected(false);
                node.say(0);
                node.say(1);
                world.sleep(us(stuck)).await;
                node.nodes[1].set_connected(true);
                world.settle().await;
                node.say(2);
                world.settle().await;
                assert_eq!(host.heard(&node), [0, 1, 2], "{stuck}");
            }
        }
    })
    .await;
}

/// Nothing got through on any bus, so what waits is sent when one of them works again.
#[tokio::test(start_paused = true)]
async fn nothing_is_cancelled_while_all_buses_are_stuck() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            for bus in &node.nodes {
                bus.set_connected(false);
            }
            for n in 0..3 {
                node.say(n);
            }
            world.sleep(ms(80)).await;
            assert!(node.nodes.iter().all(|bus| bus.waiting() == 3));
            node.nodes[1].set_connected(true);
            world.settle().await;
            assert_eq!(host.heard(&node), [0, 1, 2]);
            assert!(
                node.nodes.iter().all(|bus| bus.waiting() == 0),
                "taken back once bus 1 sent them"
            );
            node.nodes[0].set_connected(true);
            node.say(3);
            world.settle().await;
            assert_eq!(host.heard(&node), [0, 1, 2, 3]);
            assert_eq!(node.failed.get(), 0);
        }
    })
    .await;
}

/// The send timeout ends it, as on one bus: the frame that finds no room fails, and those that waited are dropped.
#[tokio::test(start_paused = true)]
async fn the_send_timeout_drops_the_frames_of_all_stuck_buses() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            for bus in &node.nodes {
                bus.set_connected(false);
            }
            for n in 0..4 {
                node.say(n);
            }
            world.sleep(ms(99)).await;
            assert_eq!((node.failed.get(), node.nodes[0].waiting()), (0, 3));
            world.sleep(ms(2)).await;
            assert_eq!(node.failed.get(), 1);
            assert!(node.nodes.iter().all(|bus| bus.waiting() == 0));
            for bus in &node.nodes {
                bus.set_connected(true);
            }
            node.say(4);
            world.settle().await;
            assert_eq!(host.heard(&node), [4]);
        }
    })
    .await;
}

/// It joins with the next frame, without any setup.
#[tokio::test(start_paused = true)]
async fn a_bus_that_is_back_gets_the_next_frame() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            node.nodes[1].force_bus_off();
            node.say(0);
            world.sleep(ms(30)).await;
            let before = node.nodes[1].stats().sent;
            node.say(1);
            world.settle().await;
            assert_eq!(node.nodes[1].stats().sent, before + 1);
            assert_eq!(host.heard(&node), [0, 1]);
        }
    })
    .await;
}
