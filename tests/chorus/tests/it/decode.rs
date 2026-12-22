//! What `ww_chorus_decode` shows of the frames that boards on the simulated bus send (CBUS-8).

use std::fmt::Write;
use std::path::Path;
use std::time::Duration;

use tokio::task::LocalSet;
use wire_weaver_client::snapshots::Resolver;
use ww_can_sim::{BitRate, Bus, BusConfig};
use ww_chorus::discovery::BUS_NODE_GID;
use ww_chorus::ww_chorus_api::args::bus_node::INFO;
use ww_chorus_decode::{Candump, CaptureSource, Decoder, Event, Names, discovery_version};
use ww_framer::traits::MessageKind;
use ww_link::can::{ALL, CanId, FIRST_GROUP};

use crate::bus::{EPOCH, HOST, Host, Robot, Served, TORSO, micros};
use crate::message::{JOINT, at, freeze, group_item, item, read, step, torques, write, write_each};
use crate::time::plug;

fn names() -> Names {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let robot = wire_weaver_core::load(&tests.join("chorus_bus_api"), None, false);
    let mut names = Names::new(robot.expect("the API crate loads")).expect("a bus API");
    let resolver = Resolver::offline(&tests.join(".."));
    let roles = resolver.snapshot(&discovery_version());
    let mut roles = roles.expect("ww_chorus_api has a snapshot").clone();
    let missing = resolver.inline_skipped(&mut roles).not_inlined;
    assert!(missing.is_empty(), "{missing:?}");
    names.add_roles(roles).expect("Chorus's own roles");
    names
}

fn decode(log: &str, names: Names) -> Vec<Event> {
    let mut source = Candump::new(log.as_bytes());
    let mut decoder = Decoder::new(names);
    let mut events = Vec::new();
    while let Some(record) = source.next_record() {
        events.extend(decoder.push(&record.expect("a frame in each line")));
    }
    events.extend(decoder.finish());
    events
}

fn texts(events: &[Event]) -> Vec<String> {
    events.iter().map(|e| e.kind.to_string()).collect()
}

#[tokio::test(start_paused = true)]
async fn messages_show_by_name() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new(Served::Async);
            robot.torso();
            let mut host = Host::new(&robot.bus, HOST);
            let values = torques(&[10, -20, 30]);
            let each = write_each(0, group_item(0), &values);
            host.ask(FIRST_GROUP + 2, each).await;
            host.ask(ALL, step(0, 1)).await;
            host.ask(7, read(5, item(JOINT, 1))).await;
            host.ask(TORSO, read(6, item(JOINT, 1))).await;
            let torque = torques(&[5]);
            host.ask(8, write(7, item(JOINT, 0), &torque)).await;
            let when = EPOCH + micros(robot.bus.now()) + 5000;
            let later = freeze(9);
            host.ask(8, at(8, when, &later)).await;

            let events = decode(&robot.bus.candump(), names());
            let when = Duration::from_micros(when);
            let when = format!("{}.{:06}", when.as_secs(), when.subsec_micros());
            let expected = [
                "node 48 -> leg[2]: write each joint.torque = [10 mN·m, -20 mN·m, 30 mN·m]",
                "node 48 -> all: sync step, number 1",
                "node 48 -> node 7: read joint.angle, seq 5",
                "node 7 -> node 48: reply joint.angle: 0.06 °, seq 5",
                "node 48 -> node 13: read joint.angle, seq 6",
                "node 13 -> node 48: refuse joint.angle: no such role on this node, seq 6",
                "node 48 -> node 8: write joint.torque = 5 mN·m, seq 7",
                "node 8 -> node 48: reply joint.torque: done, seq 7",
                &format!(
                    "node 48 -> node 8: at {when} call joint.freeze(), seq 9, queued as seq 8"
                ),
                "node 8 -> node 48: reply joint.freeze: queued, seq 8",
                "node 8 -> node 48: reply joint.freeze: done, seq 9",
            ];
            assert_eq!(texts(&events), expected);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn discovery_shows_by_name() {
    LocalSet::new()
        .run_until(async {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            plug(Served::Async, &bus, 4, 0, Duration::ZERO, true);
            // it listens first whether another board has its fixed id
            bus.sleep(Duration::from_secs(4)).await;
            let mut host = Host::new(&bus, HOST);
            host.ask(4, read(3, item(BUS_NODE_GID, INFO))).await;
            // it answers a roll call after a random wait of up to 65 ms
            bus.sleep(Duration::from_millis(100)).await;

            let texts = texts(&decode(&bus.candump(), names()));
            let heartbeat = |text: &String| {
                text.starts_with("node 4 -> all: heartbeat: ") && text.ends_with(" fixed id")
            };
            assert!(texts.iter().any(heartbeat), "{texts:#?}");
            let request = "node 48 -> node 4: read BusNode.info, seq 3";
            assert!(texts.iter().any(|t| t == request), "{texts:#?}");
            let reply = "node 4 -> node 48: reply BusNode.info: ";
            let reply = texts.iter().find(|t| t.starts_with(reply));
            let reply = reply.expect("the board answers");
            assert!(!reply.contains("not of its type"), "{reply}");
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn book_output_a_group_answers() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new(Served::Async);
            let mut host = Host::new(&robot.bus, HOST);
            let values = torques(&[10, -20, 30]);
            let each = write_each(0, group_item(0), &values);
            host.ask(FIRST_GROUP + 2, each).await;
            host.ask(ALL, step(0, 1)).await;
            host.ask(FIRST_GROUP + 2, read(5, group_item(1))).await;

            let events = decode(&robot.bus.candump(), names());
            let texts = texts(&events);
            for (node, angle) in [(7, "0.06"), (8, "0.07"), (9, "0.08")] {
                let reply = format!("node {node} -> node 48: reply joint.angle: {angle} °, seq 5");
                assert!(texts.contains(&reply), "{texts:#?}");
            }
            let mut text = String::new();
            for event in &events {
                writeln!(text, "{event}").expect("a string takes all");
            }
            book_outputs::check("chorus/decoded.txt", &text);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn without_the_api_numbers_show() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new(Served::Async);
            let mut host = Host::new(&robot.bus, HOST);
            host.ask(FIRST_GROUP + 2, read(0, group_item(1))).await;
            host.ask(ALL, step(0, 1)).await;
            let events = decode(&robot.bus.candump(), Names::default());
            let expected = [
                "node 48 -> group 2: read #1",
                "node 48 -> all: sync #0, number 1",
            ];
            assert_eq!(texts(&events), expected);
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn a_lost_frame_does_not_stop_it() {
    LocalSet::new()
        .run_until(async {
            let robot = Robot::new(Served::Async);
            let mut host = Host::new(&robot.bus, HOST);
            // a value for each joint, too long for one frame
            let values = torques(&[1; 12]);
            host.ask(ALL, write_each(0, item(JOINT, 0), &values)).await;
            host.ask(ALL, step(0, 1)).await;

            let log = robot.bus.candump();
            let mut lines: Vec<&str> = log.lines().collect();
            let goes_on = lines.iter().position(|line| {
                let id = line.split(' ').nth(2).and_then(|f| f.split_once('#'));
                let id = id.and_then(|(id, _)| u32::from_str_radix(id, 16).ok());
                id.and_then(CanId::from_raw).is_some_and(|id| {
                    let kind = id.head.kind;
                    id.source == HOST && !matches!(kind, MessageKind::Full | MessageKind::Start)
                })
            });
            lines.remove(goes_on.expect("the write takes more than one frame"));
            // frames of other protocols among them
            lines.insert(0, "(0000000000.000000) can0 123#0102");
            lines.insert(0, "(0000000000.000000) can0 1F334455#0102");

            let events = decode(&lines.join("\n"), names());
            let expected = [
                "foreign frame 1F334455 0x0102: another protocol",
                "foreign frame 123 0x0102: an 11-bit identifier",
                "node 48: frames lost before this one",
                "node 48 -> all: broken message, some of its frames are lost",
                "node 48 -> all: sync step, number 1",
            ];
            assert_eq!(texts(&events), expected);
        })
        .await;
}
