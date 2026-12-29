//! Random faults, from fixed seeds.

use std::ops::Range;

use wire_weaver::Priority;
use ww_can_sim::{Attempt, Bus, Fault, Field};

use crate::station::{Rule, Setup, Station, WRONG, World, ms, run, us};

/// A small generator (xorshift64*): the same numbers on every PC.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % end
    }

    pub fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// Destroys one frame in `one_in` on `bus`.
fn errors_on(bus: &Bus, seed: u64, one_in: u64) {
    let mut random = Random::new(seed);
    bus.set_faults(move |_: &Attempt<'_>| {
        if !random.one_in(one_in) {
            return None;
        }
        Some(match random.below(5) {
            0 => Fault::Error(Field::Control),
            1 => Fault::Error(Field::Data),
            2 => Fault::Error(Field::Crc),
            3 => Fault::Error(Field::Eof),
            _ => Fault::LastEofBit { missed_by: vec![] },
        })
    });
}

const PRIORITIES: [Priority; 3] = [Priority::NORMAL, Priority::URGENT, Priority::LOWEST];

/// Lengths of the messages.
const CLASSIC: &[usize] = &[2, 3, 4, 5, 6, 7, 8];
const FD: &[usize] = &[2, 8, 16, 64];
/// No burst of them keeps a bus busy for a window.
const FD_SHORT: &[usize] = &[2, 8, 12];

/// Sends the next message of `station`, `said` by priority, with one of the `lengths`.
fn say(random: &mut Random, station: &Station, said: &mut [u16; 3], lengths: &[usize]) {
    let level = random.below(3) as usize;
    let len = lengths[random.below(lengths.len() as u64) as usize];
    station.say_with(said[level], PRIORITIES[level], len);
    said[level] += 1;
}

fn check(buses: usize, seed: u64, to: &Station, from: &Station, said: [u16; 3]) {
    for (priority, said) in PRIORITIES.into_iter().zip(said) {
        let heard = to.heard_at(from, Some(priority));
        let all: Vec<_> = (0..said).collect();
        assert_eq!(
            heard, all,
            "{buses} buses, seed {seed}: {} from {}",
            to.id, from.id
        );
    }
}

fn setup(random: &mut Random) -> Setup {
    Setup {
        tx_queue: 1 + random.below(8) as usize,
        stamps: random.one_in(2),
        first_count: random.below(64) as u8,
        ..Setup::default()
    }
}

fn world(random: &mut Random, buses: usize) -> World {
    if random.one_in(3) {
        World::fd(buses)
    } else {
        World::classic(buses)
    }
}

/// One bus works for every node. The others have errors, their senders go bus-off or are cut off, and a node on one bus
/// makes the good one busier. Nothing is lost, repeated or out of order.
///
/// The good bus sends every frame within the window: one that others keep busy for longer counts as stuck.
async fn with_one_bus_that_works_nothing_is_lost(buses: usize, seeds: Range<u64>) {
    run(async {
        for seed in seeds {
            let mut random = Random::new(seed);
            let world = world(&mut random, buses);
            let lengths = if world.is_fd { FD_SHORT } else { CLASSIC };
            // bus 0 has the node on one bus, so it is the good one then
            let extra = random.one_in(2);
            let good = if extra {
                0
            } else {
                random.below(buses as u64) as usize
            };
            let senders = [1, 2].map(|id| Station::new(&world, id, setup(&mut random)));
            let hosts = [3, 4].map(|id| Station::new(&world, id, setup(&mut random)));
            let old = extra.then(|| Station::single(&world, 5, Setup::default()));
            for bus in (0..buses).filter(|bus| *bus != good) {
                errors_on(
                    &world.buses[bus],
                    seed ^ (bus as u64) << 32,
                    2 + random.below(20),
                );
            }
            let mut said = [[0; 3]; 2];
            let mut old_said = [0; 3];
            for _ in 0..100 {
                for _ in 0..random.below(6) {
                    let who = random.below(2) as usize;
                    say(&mut random, &senders[who], &mut said[who], lengths);
                }
                if let Some(old) = &old {
                    say(&mut random, old, &mut old_said, lengths);
                }
                let bad = (good + 1 + random.below(buses as u64 - 1) as usize) % buses;
                let node = &senders[random.below(2) as usize].nodes[bad];
                match random.below(12) {
                    0 => node.force_bus_off(),
                    1 | 2 => node.set_connected(false),
                    3..6 => node.set_connected(true),
                    _ => {}
                }
                let pause = if world.is_fd { 4000 } else { 2500 };
                world.sleep(us(random.below(pause))).await;
            }
            world.sleep(ms(150)).await;
            for sender in &senders {
                assert_eq!(
                    sender.health()[good].tx.cancelled,
                    0,
                    "{buses} buses, seed {seed}"
                );
            }
            for host in &hosts {
                for (sender, said) in senders.iter().zip(said) {
                    check(buses, seed, host, sender, said);
                    assert_eq!(sender.failed.get(), 0, "{buses} buses, seed {seed}");
                }
                if let Some(old) = &old {
                    check(buses, seed, host, old, old_said);
                }
                let health = host.health();
                assert!(health.iter().all(|bus| bus.rx.differing == 0));
            }
        }
    })
    .await;
}

/// Two of three buses work for every node, and the controller of the third gives wrong bytes too. A majority passes on
/// every message once, in order, and with its own bytes.
async fn two_of_three_outvote_one(rule: Rule, seeds: Range<u64>) {
    run(async {
        for seed in seeds {
            let mut random = Random::new(seed);
            let world = world(&mut random, 3);
            let lengths = if world.is_fd { FD_SHORT } else { CLASSIC };
            let bad = random.below(3) as usize;
            let nodes = [1, 2, 3].map(|id| {
                let setup = Setup {
                    rule,
                    wrong_on: Some(bad),
                    ..setup(&mut random)
                };
                Station::new(&world, id, setup)
            });
            errors_on(&world.buses[bad], seed, 2 + random.below(20));
            let mut said = [[0; 3]; 3];
            for _ in 0..100 {
                for _ in 0..random.below(5) {
                    let who = random.below(3) as usize;
                    say(&mut random, &nodes[who], &mut said[who], lengths);
                }
                let node = &nodes[random.below(3) as usize].nodes[bad];
                match random.below(12) {
                    0 => node.force_bus_off(),
                    1 | 2 => node.set_connected(false),
                    3..6 => node.set_connected(true),
                    _ => {}
                }
                world.sleep(us(random.below(3000))).await;
            }
            world.sleep(ms(150)).await;
            for to in &nodes {
                for (from, said) in nodes.iter().zip(said).filter(|(from, _)| from.id != to.id) {
                    check(3, seed, to, from, said);
                }
            }
            let differing = |node: &Station| node.health()[bad].rx.differing;
            assert!(nodes.iter().any(|node| differing(node) > 0), "seed {seed}");
        }
    })
    .await;
}

/// [with_all_buses_failing_nothing_runs_twice] with a majority of three.
async fn with_votes_nothing_runs_twice(rule: Rule, seeds: Range<u64>) {
    with_failing_buses(3, rule, seeds).await;
}

async fn with_all_buses_failing_nothing_runs_twice(buses: usize, seeds: Range<u64>) {
    with_failing_buses(buses, Rule::FirstCopy, seeds).await;
}

/// Any node loses any bus at any time. Every message is delivered at most once and in order, and what a node misses
/// shows: a gap in the counts, a late frame or a failed send.
///
/// With [Rule::Stop] one controller of each node gives wrong bytes too, and none are delivered.
async fn with_failing_buses(buses: usize, rule: Rule, seeds: Range<u64>) {
    run(async {
        for seed in seeds {
            let mut random = Random::new(seed);
            let world = world(&mut random, buses);
            let lengths = if world.is_fd { FD } else { CLASSIC };
            let nodes = [1, 2, 3].map(|id| {
                let setup = setup(&mut random);
                let setup = Setup {
                    rule,
                    wrong_on: (rule == Rule::Stop).then_some(usize::from(id) - 1),
                    ..setup
                };
                Station::new(&world, id, setup)
            });
            for (bus, on) in world.buses.iter().enumerate() {
                errors_on(on, seed ^ (bus as u64) << 32, 2 + random.below(20));
            }
            let mut said = [[0; 3]; 3];
            for _ in 0..100 {
                for _ in 0..random.below(5) {
                    let who = random.below(3) as usize;
                    say(&mut random, &nodes[who], &mut said[who], lengths);
                }
                let node = &nodes[random.below(3) as usize];
                let node = &node.nodes[random.below(buses as u64) as usize];
                match random.below(12) {
                    0 => node.force_bus_off(),
                    1 | 2 => node.set_connected(false),
                    3..6 => node.set_connected(true),
                    _ => {}
                }
                world.sleep(us(random.below(3000))).await;
            }
            for bus in &world.buses {
                bus.set_faults(|_: &Attempt<'_>| None);
            }
            for node in nodes.iter().flat_map(|node| &node.nodes) {
                node.set_connected(true);
            }
            world.sleep(ms(300)).await;
            // one more of each priority, so that a loss at the end shows as a gap
            for (node, said) in nodes.iter().zip(&mut said) {
                for (level, priority) in PRIORITIES.into_iter().enumerate() {
                    node.say_with(said[level], priority, 8);
                    said[level] += 1;
                }
            }
            world.sleep(ms(50)).await;
            for to in &nodes {
                let mut lost = 0;
                for (from, said) in nodes.iter().zip(said).filter(|(from, _)| from.id != to.id) {
                    for (priority, said) in PRIORITIES.into_iter().zip(said) {
                        let heard = to.heard_at(from, Some(priority));
                        let rises = heard.is_sorted_by(|a, b| a < b);
                        assert!(
                            rises,
                            "{buses} buses, seed {seed}: {} from {}: {heard:?}",
                            to.id, from.id
                        );
                        assert!(!heard.contains(&WRONG), "seed {seed}: wrong bytes");
                        // nothing tells a node of messages before the first one it hears
                        let first = heard.first().copied().unwrap_or(said);
                        lost += usize::from(said - first) - heard.len();
                    }
                }
                let (gaps, _) = to.link.get();
                let late: u32 = to.health().iter().map(|bus| bus.rx.late).sum();
                assert!(
                    lost == 0 || gaps + late > 0,
                    "{buses} buses, seed {seed}: {lost} lost unseen"
                );
            }
        }
    })
    .await;
}

/// A test for each number of buses and part of the seeds, so that they run beside each other.
macro_rules! seeds {
    ($($name:ident: $test:ident($buses:expr, $seeds:expr);)*) => {$(
        #[tokio::test(start_paused = true)]
        async fn $name() {
            $test($buses, $seeds).await;
        }
    )*};
}

seeds! {
    one_of_two_works_1: with_one_bus_that_works_nothing_is_lost(2, 0..35);
    one_of_two_works_2: with_one_bus_that_works_nothing_is_lost(2, 35..70);
    one_of_two_works_3: with_one_bus_that_works_nothing_is_lost(2, 70..105);
    one_of_two_works_4: with_one_bus_that_works_nothing_is_lost(2, 105..140);
    one_of_three_works_1: with_one_bus_that_works_nothing_is_lost(3, 0..35);
    one_of_three_works_2: with_one_bus_that_works_nothing_is_lost(3, 35..70);
    one_of_three_works_3: with_one_bus_that_works_nothing_is_lost(3, 70..105);
    one_of_three_works_4: with_one_bus_that_works_nothing_is_lost(3, 105..140);
    two_outvote_one_1: two_of_three_outvote_one(Rule::Stop, 2000..2030);
    two_outvote_one_2: two_of_three_outvote_one(Rule::Stop, 2030..2060);
    two_outvote_one_3: two_of_three_outvote_one(Rule::GoOn, 2060..2090);
    votes_while_all_fail_1: with_votes_nothing_runs_twice(Rule::Stop, 3000..3025);
    votes_while_all_fail_2: with_votes_nothing_runs_twice(Rule::Stop, 3025..3050);
    votes_while_all_fail_3: with_votes_nothing_runs_twice(Rule::GoOn, 3050..3075);
    votes_while_all_fail_4: with_votes_nothing_runs_twice(Rule::GoOn, 3075..3100);
    all_of_two_fail_1: with_all_buses_failing_nothing_runs_twice(2, 1000..1025);
    all_of_two_fail_2: with_all_buses_failing_nothing_runs_twice(2, 1025..1050);
    all_of_two_fail_3: with_all_buses_failing_nothing_runs_twice(2, 1050..1075);
    all_of_two_fail_4: with_all_buses_failing_nothing_runs_twice(2, 1075..1100);
    all_of_two_fail_5: with_all_buses_failing_nothing_runs_twice(2, 108_160..108_185);
    all_of_two_fail_6: with_all_buses_failing_nothing_runs_twice(2, 108_710..108_735);
    all_of_three_fail_1: with_all_buses_failing_nothing_runs_twice(3, 1000..1025);
    all_of_three_fail_2: with_all_buses_failing_nothing_runs_twice(3, 1025..1050);
    all_of_three_fail_3: with_all_buses_failing_nothing_runs_twice(3, 1050..1075);
    all_of_three_fail_4: with_all_buses_failing_nothing_runs_twice(3, 1075..1100);
}
