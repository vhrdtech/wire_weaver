//! The bus's time over several buses: a time leader, a node that follows on all buses and one on each bus alone.

use crate::chorus_node::{Board, Running, node_id};
use crate::station::{COUNTS, World, ms, run};

/// The time stays this close, in µs.
const CLOSE: i64 = 3;

fn assert_close(node: &Running, what: &str) {
    let off = node.off().expect("has the time");
    assert!(off.abs() <= CLOSE, "{what}: {off} µs");
}

/// Lets `seconds` pass, with the leader's clock steered by a host. The time of `close` stays right all along.
async fn pass(world: &World, leader: &Running, seconds: usize, close: &[&Running], what: &str) {
    for _ in 0..seconds {
        leader.set_time();
        for _ in 0..10 {
            world.sleep(ms(97)).await;
            for node in close {
                assert_close(node, what);
            }
        }
    }
}

fn worlds() -> impl Iterator<Item = World> {
    let classic = COUNTS.into_iter().map(World::classic);
    classic.chain(COUNTS.into_iter().map(World::fd))
}

/// A leader on all buses loses one after the other, and gets each back.
#[tokio::test(start_paused = true)]
async fn a_leader_on_several_buses_loses_one_and_no_time_jumps() {
    run(async {
        for world in worlds() {
            let count = world.buses.len();
            let leader = Running::new(&world, Board::new(1, 30_000));
            let all = Running::new(&world, Board::new(2, -40_000));
            let single: Vec<_> = (0..count)
                .map(|bus| Running::single(&world, Board::new(3 + bus as u8, 10_000), bus))
                .collect();
            pass(&world, &leader, 9, &[], "start").await;
            assert!(leader.leads());
            assert_eq!(leader.follows(), None);
            for node in single.iter().chain([&all]) {
                assert_eq!(node.follows(), Some(node_id(1)));
                assert_close(node, "after the start");
            }
            for failed in 0..count {
                let what = format!("bus {failed} of {count}, fd {}", world.is_fd);
                let mut close = vec![&all];
                let works = single.iter().enumerate();
                close.extend(
                    works
                        .filter(|(bus, _)| *bus != failed)
                        .map(|(_, node)| node),
                );
                leader.nodes[failed].set_connected(false);
                pass(&world, &leader, 8, &close, &what).await;
                assert_eq!(all.follows(), Some(node_id(1)), "{what}");
                assert!(leader.leads(), "{what}");
                leader.nodes[failed].set_connected(true);
                pass(&world, &leader, 8, &close, &what).await;
                // the node that had only this bus follows again
                assert_eq!(single[failed].follows(), Some(node_id(1)), "{what}");
                assert_close(&single[failed], &what);
            }
        }
    })
    .await;
}

/// The node that follows loses its buses one after the other, down to any single one.
#[tokio::test(start_paused = true)]
async fn a_node_follows_through_any_bus_that_works() {
    run(async {
        for world in worlds() {
            let count = world.buses.len();
            let leader = Running::new(&world, Board::new(1, -20_000));
            let all = Running::new(&world, Board::new(2, 45_000));
            pass(&world, &leader, 9, &[], "start").await;
            for left in 0..count {
                let what = format!("only bus {left} of {count}, fd {}", world.is_fd);
                for (bus, node) in all.nodes.iter().enumerate() {
                    node.set_connected(bus == left);
                }
                pass(&world, &leader, 5, &[&all], &what).await;
                for node in &all.nodes {
                    node.set_connected(true);
                }
                pass(&world, &leader, 3, &[&all], &what).await;
                assert_eq!(all.follows(), Some(node_id(1)), "{what}");
            }
        }
    })
    .await;
}

/// A leader that is on one bus only, whichever it is, gives the time to the nodes on all of them.
#[tokio::test(start_paused = true)]
async fn a_leader_on_one_bus_is_followed() {
    run(async {
        for world in worlds() {
            for bus in 0..world.buses.len() {
                let leader = Running::single(&world, Board::new(1, 5_000), bus);
                let all = Running::new(&world, Board::new(2, -5_000));
                pass(&world, &leader, 9, &[], "start").await;
                assert_eq!(all.follows(), Some(node_id(1)));
                pass(&world, &leader, 3, &[&all], "on one bus").await;
            }
        }
    })
    .await;
}

/// Controllers that leave the bus after errors do not take the time with them.
#[tokio::test(start_paused = true)]
async fn a_bus_off_of_the_leader_moves_no_time() {
    run(async {
        for count in COUNTS {
            let world = World::classic(count);
            let leader = Running::new(&world, Board::new(1, 30_000));
            let all = Running::new(&world, Board::new(2, -40_000));
            pass(&world, &leader, 9, &[], "start").await;
            for n in 0..12 {
                leader.nodes[n % count].force_bus_off();
                pass(&world, &leader, 1, &[&all], "bus-off").await;
            }
            assert!(leader.leads());
        }
    })
    .await;
}
