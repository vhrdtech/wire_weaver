//! Buses that break and come back.

use wire_weaver::Priority;
use ww_can_sim::ErrorState;

use crate::station::{COUNTS, Setup, Station, WINDOW, World, ms, run, us};

fn numbers(range: std::ops::Range<u16>) -> Vec<u16> {
    range.collect()
}

/// Bus 1 breaks after every few bits of a long message, and works again later.
#[tokio::test(start_paused = true)]
async fn a_cut_in_the_middle_of_a_message_is_not_noticed() {
    run(async {
        for buses in COUNTS {
            for cut_at in (0..2000).step_by(73) {
                for cut_a in [false, true] {
                    let world = World::classic(buses);
                    let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
                    let cable = if cut_a {
                        &node.nodes[0]
                    } else {
                        &node.nodes[1]
                    };
                    for n in 0..43 {
                        node.say(n);
                    }
                    world.sleep(us(cut_at)).await;
                    cable.set_connected(false);
                    world.sleep(ms(12)).await;
                    cable.set_connected(true);
                    for n in 43..86 {
                        node.say(n);
                    }
                    world.sleep(ms(20)).await;
                    assert_eq!(host.heard(&node), numbers(0..86), "{cut_at} {cut_a}");
                    assert_eq!(node.failed.get(), 0);
                    assert_eq!(host.link.get(), (0, 0));
                    // both carry everything again
                    assert!(node.health().iter().all(|bus| bus.tx.works));
                    // waits once, and shorter than the 100 ms of a node on one bus
                    let (_, longest) = node.done.get();
                    assert!(longest < WINDOW.sender() * 2, "{longest:?}");
                }
            }
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_bus_off_in_the_middle_of_a_message_is_not_noticed() {
    run(async {
        for buses in COUNTS {
            for off_at in (0..3000).step_by(97) {
                let world = World::classic(buses);
                let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
                for n in 0..200 {
                    node.say(n);
                }
                world.sleep(us(off_at)).await;
                node.nodes[1].force_bus_off();
                world.sleep(ms(40)).await;
                assert_eq!(host.heard(&node), numbers(0..200), "{off_at}");
                assert_eq!(host.link.get(), (0, 0));
                let b = node.health()[1];
                assert_eq!((b.tx.times_off, b.tx.works), (1, true));
                assert!(b.tx.skipped > 0);
            }
        }
    })
    .await;
}

/// Bus 0 always has frames waiting. Bus 1 gets in again all the same, and overtakes nothing.
#[tokio::test(start_paused = true)]
async fn a_bus_comes_back_beside_a_busy_one() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let setup = Setup {
                tx_queue: 8,
                ..Setup::default()
            };
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, setup));
            for n in 0..3000 {
                node.say(n);
            }
            world.sleep(ms(5)).await;
            node.nodes[1].force_bus_off();
            world.sleep(ms(200)).await;
            assert!(node.nodes[0].waiting() > 1, "bus 0 is busy");
            assert!(node.health()[1].tx.works, "bus 1 is kept out");
            world.sleep(ms(400)).await;
            assert_eq!(host.heard(&node), numbers(0..3000));
            assert_eq!(host.health()[0].rx.late, 0);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_health_names_the_bus_that_is_silent() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            node.say(0);
            world.sleep(ms(10)).await;
            let heard = host.health()[1].rx.last_frame;
            node.nodes[1].set_connected(false);
            for n in 1..11 {
                node.say(n);
                world.sleep(ms(10)).await;
            }
            let [a, b] = [0, 1].map(|bus| host.health()[bus]);
            assert!(a.rx.works && !b.rx.works);
            assert_eq!(b.rx.last_frame, heard);
            assert!(b.rx.missing >= 9, "{b:?}");
            assert!(!node.health()[1].tx.works);
            node.nodes[1].set_connected(true);
            node.say(11);
            node.say(12);
            world.sleep(ms(10)).await;
            assert!(host.health()[1].rx.works);
            assert!(node.health()[1].tx.works);
            assert_eq!(host.heard(&node), numbers(0..13));
        }
    })
    .await;
}

/// The third node acknowledges on bus 0, so the sender sees nothing. Bus 1 brings the copies.
#[tokio::test(start_paused = true)]
async fn a_receiver_cut_off_from_one_bus_loses_nothing() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host, third] =
                [1, 2, 3].map(|id| Station::new(&world, id, Setup::default()));
            for n in 0..300 {
                node.say(n);
                if n % 100 == 50 {
                    host.nodes[0].set_connected(false);
                }
                if n % 100 == 90 {
                    host.nodes[0].set_connected(true);
                }
                if n % 10 == 0 {
                    world.sleep(ms(2)).await;
                }
            }
            world.settle().await;
            assert_eq!(host.heard(&node), numbers(0..300));
            assert_eq!(third.heard(&node), numbers(0..300));
            assert_eq!(node.failed.get(), 0);
            assert!(host.health()[0].rx.missing > 0);
            assert_eq!(third.health()[0].rx.missing, 0);
        }
    })
    .await;
}

/// What it can't do: the host alone misses a frame on bus 1, which is ahead. The busier bus 0 brings it after the next
/// one.
#[tokio::test(start_paused = true)]
async fn a_frame_only_the_receiver_missed_on_the_faster_bus_is_counted_as_late() {
    run(async {
        let world = World::classic(2);
        let [node, host, third] = [1, 2, 3].map(|id| Station::new(&world, id, Setup::default()));
        let old = Station::single(&world, 4, Setup::default());
        for n in 0..4 {
            old.say_with(n, Priority::URGENT, 8);
        }
        for n in 0..3 {
            node.say(n);
        }
        // the first two frames on bus 1
        host.nodes[1].set_connected(false);
        world.sleep(us(160)).await;
        host.nodes[1].set_connected(true);
        world.settle().await;
        assert_eq!(third.heard(&node), [0, 1, 2]);
        assert_eq!(host.heard(&node), [2]);
        let late: Vec<_> = host.health().iter().map(|bus| bus.rx.late).collect();
        assert_eq!(late, [2, 0]);
    })
    .await;
}

/// Others keep bus 0 busy for about 20 ms, with 3 frames of the node behind theirs. Bus 1 comes back and doesn't pass them.
#[tokio::test(start_paused = true)]
async fn a_bus_that_is_back_waits_for_a_busy_one() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            let old = Station::single(&world, 4, Setup::default());
            for n in 0..150 {
                old.say_with(n, Priority::URGENT, 8);
            }
            world.sleep(us(20)).await;
            for bus in &node.nodes[1..] {
                bus.force_bus_off();
            }
            for n in 0..3 {
                node.say(n);
            }
            world.sleep(ms(10)).await;
            assert_eq!(node.nodes[0].waiting(), 3, "bus 0 is busy");
            assert_eq!(node.nodes[1].error_state(), ErrorState::Active);
            for n in 3..6 {
                node.say(n);
            }
            world.sleep(ms(40)).await;
            assert_eq!(host.heard(&node), numbers(0..6));
            assert_eq!(host.heard(&old), numbers(0..150));
            assert_eq!(node.failed.get(), 0);
            assert!(node.health()[1].tx.works);
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_node_without_any_bus_fails_its_sends_and_goes_on_later() {
    run(async {
        for buses in COUNTS {
            let world = World::classic(buses);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            node.nodes[0].force_bus_off();
            assert_eq!(node.nodes[0].error_state(), ErrorState::BusOff);
            for bus in &node.nodes {
                bus.set_connected(false);
            }
            for n in 0..5 {
                node.say(n);
            }
            world.sleep(ms(700)).await;
            assert!(node.failed.get() > 0);
            for bus in &node.nodes {
                bus.set_connected(true);
            }
            world.sleep(ms(200)).await;
            for n in 5..20 {
                node.say(n);
            }
            world.sleep(ms(50)).await;
            let heard = host.heard(&node);
            assert!(heard.is_sorted_by(|a, b| a < b), "{heard:?}");
            assert!(heard.ends_with(&numbers(5..20)), "{heard:?}");
        }
    })
    .await;
}

/// Two of three buses break, one after the other, and each of them comes back.
#[tokio::test(start_paused = true)]
async fn one_of_three_buses_is_enough() {
    run(async {
        for good in 0..3 {
            let world = World::classic(3);
            let [node, host] = [1, 2].map(|id| Station::new(&world, id, Setup::default()));
            let [first, second] = [(good + 1) % 3, (good + 2) % 3].map(|bus| &node.nodes[bus]);
            for n in 0..400 {
                node.say(n);
                match n {
                    50 => first.set_connected(false),
                    100 => second.force_bus_off(),
                    110 => second.set_connected(false),
                    200 => first.set_connected(true),
                    250 => second.set_connected(true),
                    _ => {}
                }
                world.sleep(us(200)).await;
            }
            world.settle().await;
            assert_eq!(host.heard(&node), numbers(0..400), "{good}");
            assert_eq!(node.failed.get(), 0);
            assert!(node.health().iter().all(|bus| bus.tx.works), "{good}");
        }
    })
    .await;
}
