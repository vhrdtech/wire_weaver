//! Several hosts on one bus (CBUS-27): who keeps the node id and who hands out the node ids, on a bus in memory.

use wire_weaver::shrink_wrap::prelude::*;
use wire_weaver::shrink_wrap::un::{U2, U23};
use ww_chorus::ChorusMessage;
use ww_chorus::discovery::host::{HOSTS_MAX, HostEvent, HostPresence};
use ww_chorus::discovery::roster::Roster;
use ww_chorus::discovery::{Destination, Source};
use ww_chorus::ww_chorus_api::{HostHeartbeat, HostId, NodeId, UidHash, Uptime};
use ww_si::Millis;
use ww_si::origins::DeviceMicros;

use super::discovery::{HOST, node};
use super::discovery_host::heartbeat;

const PERIOD: Millis<u16> = Millis::new(1000);

/// The first of two hosts and the second, by their [HostId]s: [LOW] keeps what both have.
const LOW: HostId = HostId(1);
const HIGH: HostId = HostId(0x8000_0000);

struct Program {
    presence: HostPresence,
    /// What was heard on the bus, for a free id
    roster: Roster<64>,
    events: Vec<HostEvent>,
    sent: usize,
    is_plugged: bool,
}

/// Hosts that hear each other's announcements, in 1 ms steps.
#[derive(Default)]
struct Bus {
    now: u64,
    programs: Vec<Program>,
    /// Nobody hears another one: each is on a bus of its own
    is_split: bool,
}

impl Bus {
    fn now(&self) -> DeviceMicros<u64> {
        DeviceMicros::from_raw(self.now)
    }

    /// Plugs in a host on [HOST], with the role of the allocator when it announces itself.
    fn plug(&mut self, host: HostId, announces: bool) -> usize {
        let mut presence = HostPresence::new(self.now(), host, HOST, PERIOD);
        presence.set_announces(announces);
        presence.set_wants_allocator(self.now(), announces);
        self.programs.push(Program {
            presence,
            roster: Roster::new(HOST, PERIOD).listen_only(),
            events: vec![],
            sent: 0,
            is_plugged: true,
        });
        self.programs.len() - 1
    }

    fn run(&mut self, millis: u64) {
        for _ in 0..millis {
            self.now += 1000;
            let now = self.now();
            let mut frames = vec![];
            for (index, program) in self.programs.iter_mut().enumerate() {
                if !program.is_plugged {
                    continue;
                }
                let presence = &mut program.presence;
                if presence.move_due(now) {
                    let free = presence.free_id(&program.roster, |_| false);
                    presence.set_own(now, free.expect("63 ids"));
                }
                while let Some(event) = presence.poll(now) {
                    program.events.push(event);
                }
                let mut buf = [0u8; 8];
                if let Some(transmit) = presence.poll_transmit(now, &mut buf) {
                    assert_eq!(transmit.destination, Destination::All);
                    program.sent += 1;
                    frames.push((index, transmit.source, transmit.bytes.to_vec()));
                }
            }
            for (from, source, bytes) in frames {
                let message = ChorusMessage::from_ww_bytes(&bytes).unwrap();
                self.deliver(Some(from), source, &message);
            }
        }
    }

    /// Everybody but the program `from` hears `message`.
    fn deliver(&mut self, from: Option<usize>, source: Source, message: &ChorusMessage<'_>) {
        let now = self.now();
        if self.is_split && from.is_some() {
            return;
        }
        for (index, program) in self.programs.iter_mut().enumerate() {
            if program.is_plugged && from != Some(index) {
                let event = program.presence.handle(now, source, message);
                program.events.extend(event);
            }
        }
    }

    fn own(&self, index: usize) -> NodeId {
        self.programs[index].presence.own()
    }

    /// Who hands out the node ids.
    fn allocators(&self) -> Vec<usize> {
        let programs = self.programs.iter().enumerate();
        let allocators =
            programs.filter(|(_, program)| program.is_plugged && program.presence.allocates());
        allocators.map(|(index, _)| index).collect()
    }

    /// The changes of the allocator's role `index` was told.
    fn roles(&self, index: usize) -> Vec<bool> {
        let role = |event: &HostEvent| match event {
            HostEvent::Allocates(allocates) => Some(*allocates),
            _ => None,
        };
        self.programs[index]
            .events
            .iter()
            .filter_map(role)
            .collect()
    }
}

/// An announcement of a host with every role.
fn announcement(host: HostId) -> ChorusMessage<'static> {
    announcement_at(100, host)
}

/// [announcement], sent at `uptime` seconds of the host.
fn announcement_at(uptime: u32, host: HostId) -> ChorusMessage<'static> {
    ChorusMessage::Host(HostHeartbeat {
        allocator: true,
        time_leader: false,
        starting: false,
        reserved: U2::new(0).unwrap(),
        uptime: Uptime::new(U23::new(uptime).unwrap()),
        host,
    })
}

#[test]
fn two_hosts_started_together_share_neither_node_id_nor_role() {
    for (first, second) in [(LOW, HIGH), (HIGH, LOW)] {
        let mut bus = Bus::default();
        let hosts = [bus.plug(first, true), bus.plug(second, true)];
        bus.run(5_000);
        let [low, high] = if first == LOW {
            hosts
        } else {
            [hosts[1], hosts[0]]
        };
        assert_eq!((bus.own(low), bus.own(high)), (HOST, node(62)));
        assert_eq!(bus.allocators(), [low]);
        assert!(bus.roles(high).is_empty(), "it never had the role");
        for (host, other) in [(low, HIGH), (high, LOW)] {
            let others: Vec<_> = bus.programs[host].presence.hosts().collect();
            assert_eq!(others.len(), 1);
            assert_eq!(others[0].host, other);
            assert!(!others[0].starting);
        }
    }
}

#[test]
fn a_host_that_comes_later_takes_nothing_from_one_that_is_there() {
    // also with the lower host id
    let mut bus = Bus::default();
    let there = bus.plug(HIGH, true);
    bus.run(5_000);
    assert_eq!(bus.allocators(), [there]);
    let newcomer = bus.plug(LOW, true);
    bus.run(5_000);
    assert_eq!((bus.own(there), bus.own(newcomer)), (HOST, node(62)));
    assert_eq!(bus.allocators(), [there]);
    assert_eq!(bus.roles(there), [true]);

    // it takes over when the other leaves, and leaves the role to the other from then on
    bus.programs[there].is_plugged = false;
    bus.run(2_000);
    assert!(bus.allocators().is_empty(), "it may be lost frames");
    bus.run(2_000);
    assert_eq!(bus.allocators(), [newcomer]);
    let left = |event: &HostEvent| matches!(event, HostEvent::Left(other) if other.host == HIGH);
    assert!(bus.programs[newcomer].events.iter().any(left));
}

#[test]
fn one_false_message_changes_nothing() {
    let mut bus = Bus::default();
    let host = bus.plug(HIGH, true);
    bus.run(5_000);
    let from = Source::Node(HOST);
    for message in [announcement(LOW), heartbeat(1, UidHash(7), 0)] {
        // one copy from each of three buses, the last one late
        for wait in [0, 1, 800] {
            bus.run(wait);
            bus.deliver(None, from, &message);
        }
        bus.run(10_000);
        assert_eq!(bus.own(host), HOST);
        assert_eq!(bus.allocators(), [host]);
        assert_eq!(bus.roles(host), [true]);
    }
}

#[test]
fn a_running_host_gives_way_to_what_it_hears_twice() {
    let mut bus = Bus::default();
    let host = bus.plug(HIGH, true);
    bus.run(5_000);
    // a board's heartbeat takes the node id alone
    for uptime in 1..3 {
        bus.deliver(None, Source::Node(HOST), &heartbeat(uptime, UidHash(7), 0));
        bus.run(1_000);
    }
    assert_eq!(bus.own(host), node(62));
    assert_eq!(bus.allocators(), [host]);

    // a host with a lower host id takes the role, until it is silent
    for uptime in 1..3 {
        let message = announcement_at(uptime, LOW);
        bus.deliver(None, Source::Node(node(40)), &message);
        bus.run(1_000);
    }
    assert_eq!(bus.own(host), node(62));
    assert!(bus.allocators().is_empty());
    bus.run(3_000);
    assert_eq!(bus.roles(host), [true, false, true]);
}

#[test]
fn two_halves_of_a_bus_that_are_joined_end_up_with_one_allocator() {
    let mut bus = Bus {
        is_split: true,
        ..Bus::default()
    };
    let (low, high) = (bus.plug(LOW, true), bus.plug(HIGH, true));
    bus.run(5_000);
    assert_eq!(bus.allocators(), [low, high]);
    bus.is_split = false;
    bus.run(5_000);
    assert_eq!(bus.allocators(), [low]);
    assert_eq!((bus.own(low), bus.own(high)), (HOST, node(62)));
}

#[test]
fn a_listener_sends_nothing_and_leaves_its_node_id_to_a_host() {
    let mut bus = Bus::default();
    let listener = bus.plug(LOW, false);
    let host = bus.plug(HIGH, true);
    bus.run(5_000);
    assert_eq!(bus.programs[listener].sent, 0);
    assert_eq!((bus.own(listener), bus.own(host)), (node(62), HOST));
    assert_eq!(bus.allocators(), [host]);
}

#[test]
fn a_host_sends_one_frame_a_second() {
    let mut bus = Bus::default();
    let host = bus.plug(LOW, true);
    bus.run(100_000);
    let sent = bus.programs[host].sent;
    // the second comes as soon as it has the role
    assert!((100..=102).contains(&sent), "{sent}");
}

#[test]
fn a_host_may_send_once_nobody_answers_for_its_node_id() {
    let mut bus = Bus::default();
    let there = bus.plug(HIGH, true);
    assert!(!bus.programs[there].presence.may_send());
    bus.run(120);
    assert!(bus.programs[there].presence.may_send());
    assert_eq!(bus.own(there), HOST);
    bus.run(5_000);

    // the running host answers at once: the new one asks who is there, once, and moves
    let newcomer = bus.plug(LOW, true);
    bus.run(80);
    let presence = &mut bus.programs[newcomer].presence;
    assert!(presence.is_contested() && !presence.may_send());
    assert!(presence.roll_call_due());
    assert!(!presence.roll_call_due(), "once");
    bus.run(170);
    assert!(bus.programs[newcomer].presence.may_send());
    assert_eq!((bus.own(there), bus.own(newcomer)), (HOST, node(62)));

    // one that only listens gets no answer to wait for
    let listener = HostPresence::new(bus.now(), HostId(5), HOST, PERIOD);
    assert!(listener.may_send());
}

/// More hosts than places: the one that hands out the node ids is always listed, so nobody takes its role.
#[test]
fn the_role_stays_with_a_host_beyond_the_places() {
    let mut bus = Bus::default();
    let host = bus.plug(LOW, true);
    let hosts_max = u32::try_from(HOSTS_MAX).unwrap();
    let allocator = HostId(100);
    for _ in 0..10 {
        for n in 0..hosts_max {
            let ChorusMessage::Host(mut other) = announcement(HostId(10 + n)) else {
                unreachable!("an announcement");
            };
            other.allocator = false;
            bus.deliver(
                None,
                Source::Node(node(20 + n)),
                &ChorusMessage::Host(other),
            );
        }
        bus.deliver(None, Source::Node(node(40)), &announcement(allocator));
        bus.run(1_000);
    }
    assert!(bus.roles(host).is_empty(), "it never had the role");
    let presence = &bus.programs[host].presence;
    assert_eq!(presence.hosts().count(), HOSTS_MAX);
    assert!(presence.hosts().any(|other| other.host == allocator));
    let left = |event: &&HostEvent| matches!(event, HostEvent::Left(_));
    let left = bus.programs[host].events.iter().filter(left).count();
    assert_eq!(left, 1, "the one that made room");
}
