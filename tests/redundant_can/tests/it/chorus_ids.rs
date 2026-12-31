//! Node ids and bit rates of Chorus nodes on several buses.

use wire_weaver::shrink_wrap::UNib32;
use ww_chorus::ChorusMessageOwned;
use ww_chorus::discovery::{Event, request};
use ww_chorus::ww_chorus_api::{BitRate, BusBitRates, UniqueId};

use crate::chorus_node::{Board, Running, ask, node_id};
use crate::station::{COUNTS, World, ms, run};

/// A board that acknowledges the frames on every bus. One alone repeats its frame without end, and a bus where nobody
/// acknowledges counts as stuck: it gets no answer until a frame went out there again.
fn neighbour(world: &World) -> Running {
    Running::new(world, Board::new(9, 0))
}

/// Every heartbeat comes once per bus: no node takes one for that of another board with its id.
#[tokio::test(start_paused = true)]
async fn copies_of_a_heartbeat_are_no_conflict() {
    run(async {
        for count in COUNTS {
            for is_fixed in [false, true] {
                let world = World::classic(count);
                let boards = [(1, 20_000), (2, -20_000), (3, 0)];
                let nodes = boards.map(|(id, ppb)| {
                    let board = Board {
                        is_fixed,
                        ..Board::new(id, ppb)
                    };
                    Running::new(&world, board)
                });
                for n in 0..20 {
                    let cable = &nodes[0].nodes[n % count];
                    cable.set_connected(false);
                    world.sleep(ms(700)).await;
                    cable.set_connected(true);
                    world.sleep(ms(700)).await;
                }
                for node in &nodes {
                    assert_eq!(node.events(), []);
                }
            }
        }
    })
    .await;
}

/// A second board with an id in use finds out, on all buses and on any one of them.
#[tokio::test(start_paused = true)]
async fn two_boards_with_one_id_are_a_conflict() {
    run(async {
        for count in COUNTS {
            for only in (0..count).map(Some).chain([None]) {
                let world = World::classic(count);
                let fixed = |uid| Board {
                    uid,
                    is_fixed: true,
                    ..Board::new(5, 1_000)
                };
                let _neighbour = neighbour(&world);
                let first = Running::new(&world, fixed(7));
                world.sleep(ms(5_000)).await;
                let second = match only {
                    Some(bus) => Running::single(&world, fixed(8), bus),
                    None => Running::new(&world, fixed(8)),
                };
                world.sleep(ms(5_000)).await;
                assert_eq!(first.events(), [], "bus {only:?}");
                let conflict = [Event::IdConflict(node_id(5))];
                assert_eq!(second.events(), conflict, "bus {only:?}");
            }
        }
    })
    .await;
}

/// A bit rate is for all buses: one event, or a refusal when a controller can't run at it.
#[tokio::test(start_paused = true)]
async fn a_bit_rate_is_for_all_buses_or_refused() {
    run(async {
        for count in COUNTS {
            let world = World::classic(count);
            let board = Board {
                // one controller runs at up to 1 Mbit/s, the others at up to 500 kbit/s
                can_run_at: |rates| {
                    [1_000_000, 500_000]
                        .iter()
                        .all(|max| rates.nominal.get() <= *max)
                },
                ..Board::new(5, 0)
            };
            let _neighbour = neighbour(&world);
            let node = Running::new(&world, board);
            world.sleep(ms(500)).await;
            for bus in &world.buses {
                let before = node.events().len();
                let set = |rate| {
                    let rates = BusBitRates {
                        nominal: BitRate::new(rate),
                        data: None,
                    };
                    let mut buf = [0; 64];
                    let uid = UniqueId([board.uid; 16]);
                    let message = request::set_bit_rate(UNib32(7), uid, rates, &mut buf);
                    (rates, message.expect("it fits").to_vec())
                };
                let (_, too_fast) = set(1_000_000);
                let replies = ask(bus, &too_fast).await;
                let [ChorusMessageOwned::Refused { error, .. }] = &replies[..] else {
                    panic!("{replies:?}");
                };
                let error = format!("{error:?}");
                assert!(error.contains("bit rate not supported"), "{error}");
                assert_eq!(node.events().len(), before, "nothing changes");

                let (rates, slower) = set(500_000);
                let replies = ask(bus, &slower).await;
                assert!(
                    matches!(replies[..], [ChorusMessageOwned::Value { .. }]),
                    "{replies:?}"
                );
                assert_eq!(node.events()[before..], [Event::TryBitRate(rates)]);
                // a keep right after the set is no proof of the new bit rates
                world.sleep(ms(60)).await;
                let mut buf = [0; 64];
                let uid = UniqueId([board.uid; 16]);
                let keep = request::keep_bit_rate(UNib32(8), uid, rates, &mut buf);
                let replies = ask(bus, keep.expect("it fits")).await;
                assert!(
                    matches!(replies[..], [ChorusMessageOwned::Value { .. }]),
                    "{replies:?}"
                );
                assert_eq!(node.events()[before + 1..], [Event::SetBitRate(rates)]);
            }
        }
    })
    .await;
}
