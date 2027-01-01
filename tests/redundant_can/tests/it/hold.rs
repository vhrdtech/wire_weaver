//! Holding a node's frames back for the slots of a schedule (TR-51), against the simulated controller. A node under full
//! load with split messages loses, repeats and reorders none of them, also when a stop passes them (TR-53).

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use embassy_futures::select::{Either, select};
use tokio::task::{JoinHandle, spawn_local};
use wire_weaver::Priority;
use ww_can_sim::{
    Attempt, BitRate, Bus, BusConfig, Crystal, Driver, ErrorState, Fault, Field, HoldDriver, Node,
    NodeConfig, NodeKey, SendError,
};
use ww_device::can::hold::{Arming, CanHold, CanStop, SLOT_PRIORITY, StopState, TxFrame};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{RedundantCan, Slots};
use ww_device::can::{CanQueue, CanTx};
use ww_framer::can::CanHeadBits;
use ww_link::can::{ALL, CanNodeId, CanReceiver, CanSender, CanTransmitter};
use ww_link::{CanFdFraming, CanForm, CanFraming, CanId, FramingRx, FramingTx};

use crate::property::Random;
use crate::station::{COUNTS, WINDOW, World, ms, run, us};

mod armed;

/// The node whose frames are held.
const HELD: u8 = 1;
/// A node without a schedule, which keeps the bus busy.
const RIVAL: u8 = 2;
const HOST: u8 = 63;

fn node_id(id: u8) -> CanNodeId {
    CanNodeId::new(id).unwrap()
}

/// Every attempt to send a frame: when it started, whose, and its identifier.
type Attempts = Arc<Mutex<Vec<(Duration, NodeKey, u32)>>>;

/// A bus with the node [HELD] and a host that keeps all frames. The node is switched off when it is dropped.
struct Rig<const STOP_BUFFER: bool = false> {
    bus: Bus,
    node: Node,
    hold: HoldDriver<STOP_BUFFER>,
    host: Node,
    interrupt: JoinHandle<()>,
}

impl<const STOP_BUFFER: bool> Drop for Rig<STOP_BUFFER> {
    fn drop(&mut self) {
        self.interrupt.abort();
    }
}

impl Rig {
    fn new(bus: Bus, driver: impl Fn(Node) -> Driver, config: NodeConfig) -> Self {
        let node = bus.attach(config);
        let hold = HoldDriver::new(driver(node.clone()));
        Self::with(bus, node, hold)
    }

    fn classic(config: NodeConfig) -> Self {
        Self::new(
            Bus::new(BusConfig::classic(BitRate::M1)),
            Driver::new,
            config,
        )
    }
}

impl<const STOP_BUFFER: bool> Rig<STOP_BUFFER> {
    fn with(bus: Bus, node: Node, hold: HoldDriver<STOP_BUFFER>) -> Self {
        let host = bus.attach(NodeConfig {
            rx_fifo_len: 100_000,
            ..NodeConfig::default()
        });
        let interrupt = spawn_local(hold.clone().run());
        Rig {
            bus,
            node,
            hold,
            host,
            interrupt,
        }
    }

    /// Queues ordinary frames with these numbers, and lets the first one start.
    async fn start(&mut self, numbers: std::ops::Range<u8>) {
        for n in numbers {
            assert!(self.say(Priority::NORMAL, n));
        }
        self.bus.sleep(us(20)).await;
    }

    /// Queues the frame `number`, whose count that is too.
    fn say(&mut self, priority: Priority, number: u8) -> bool {
        let id = raw::<CanFraming>(priority, number);
        self.hold.try_send(id, &[number; 8], None).unwrap()
    }

    /// Sends a stop as an interrupt does.
    fn stop(&mut self, number: u8) -> bool {
        stop(&mut self.hold, number)
    }

    fn slot(&mut self, number: u8) {
        slot(&mut self.hold, number);
    }

    /// Another node, which queues a frame of the lowest level. It leaves the bus when it is dropped.
    fn rival_says(&self, number: u8) -> Driver {
        let mut rival = Driver::new(self.bus.attach(NodeConfig::default()));
        let id = raw::<CanFraming>(Priority::LOWEST, number);
        assert!(rival.try_send(id, &[number; 8], None).unwrap());
        rival
    }

    /// The first bytes of the frames the host got, repeats too.
    fn frames(&self) -> Vec<u8> {
        std::iter::from_fn(|| self.host.try_recv())
            .map(|received| received.frame.data()[0])
            .collect()
    }

    /// The same without the repeats a receiver finds by their counts.
    fn heard(&self) -> Vec<u8> {
        let mut link = CanReceiver::<64, 3, CanFraming>::new(node_id(HOST));
        std::iter::from_fn(|| self.host.try_recv())
            .filter(|received| {
                let id = received.frame.id().raw();
                link.receive(id, true, received.frame.data()).is_some()
            })
            .map(|received| received.frame.data()[0])
            .collect()
    }

    /// Until every frame is sent, those that are held too.
    async fn settle(&mut self) {
        while self.hold.is_held() || self.node.waiting() > 0 {
            self.bus.sleep(us(100)).await;
        }
        self.bus.wait_idle().await;
        // the interrupt has read what became of the last one
        self.bus.sleep(ms(1)).await;
    }
}

fn slot(hold: &mut impl CanHold, number: u8) {
    hold.send_slot(TxFrame {
        id: raw::<CanFraming>(SLOT_PRIORITY, 0),
        data: &[number; 8],
        mark: None,
    });
}

fn stop(stops: &mut impl CanStop, number: u8) -> bool {
    stops.send_stop(TxFrame {
        id: raw::<CanFraming>(Priority::HIGHEST, 0),
        data: &[number; 8],
        mark: None,
    })
}

/// The identifier of a one-frame message of [HELD].
fn raw<F: CanForm>(priority: Priority, count: u8) -> u32 {
    let id = CanId {
        priority,
        head: CanHeadBits::default(),
        packed: F::PACKED,
        destination: ALL,
        source: HELD,
        count: count % 64,
    };
    id.to_raw()
}

/// Records every attempt on `bus`, and spoils one in `one_in` when that isn't 0.
fn watch(bus: &Bus, seed: u64, one_in: u64) -> Attempts {
    let attempts = Attempts::default();
    let kept = attempts.clone();
    let mut random = Random::new(seed ^ 0x5EED);
    bus.set_faults(move |attempt: &Attempt<'_>| {
        let started = (attempt.at, attempt.sender, attempt.frame.id().raw());
        kept.lock().unwrap().push(started);
        if one_in == 0 || !random.one_in(one_in) {
            return None;
        }
        Some(match random.below(4) {
            0 => Fault::Error(Field::Control),
            1 => Fault::Error(Field::Data),
            2 => Fault::Error(Field::Eof),
            _ => Fault::LastEofBit { missed_by: vec![] },
        })
    });
    attempts
}

/// A message of a talker: its level and bytes.
type Message = (Priority, Vec<u8>);

/// Messages of 1 to 60 bytes at the levels a server has on a bus with a schedule, most of them split.
fn messages(random: &mut Random, source: u8, count: usize) -> Vec<Message> {
    let mut message = |n: usize| {
        let priority = Priority::saturating(random.below(5) as u8);
        let len = 1 + random.below(60) as usize;
        // different in each, so a mix of two fails its CRC
        let bytes = (0..len).map(|at| (at * 7 + n * 31) as u8 ^ source);
        (priority, bytes.collect())
    };
    (0..count).map(&mut message).collect()
}

/// Sends `messages` one after the other as fast as the bus takes them, as a server's sink does.
async fn talk<F: CanForm>(
    source: u8,
    mut tx: impl CanTx<Error = SendError>,
    messages: Vec<Message>,
) {
    let mut link = CanTransmitter::<F>::new(node_id(source));
    let mut buf = [0; 64];
    let mut framer = FramingTx::<F>::new(&mut buf[..F::FRAME_LEN]);
    let mut last = Priority::NORMAL;
    for (priority, message) in messages {
        if priority != last {
            flush::<F>(&mut framer, &mut link, &mut tx, last).await;
            last = priority;
        }
        while !framer.write(0, &message).expect("a frame has room") {
            flush::<F>(&mut framer, &mut link, &mut tx, priority).await;
        }
    }
    flush::<F>(&mut framer, &mut link, &mut tx, last).await;
}

async fn flush<F: CanForm>(
    framer: &mut FramingTx<'_, F>,
    link: &mut CanTransmitter<F>,
    tx: &mut impl CanTx<Error = SendError>,
    priority: Priority,
) {
    let Some((len, out_of_band)) = framer.flush_frame() else {
        return;
    };
    let data = &framer.buf()[..len];
    let id = link.next_id(ALL, F::id_head(data, out_of_band), priority);
    tx.send(id.to_raw(), data, None).await.unwrap();
}

/// The messages of `source` in `frames` (identifier and data), as a receiver with `LEVELS` classes puts them together.
fn assemble<F: CanForm, const LEVELS: usize>(
    frames: &[(u32, Vec<u8>)],
    source: u8,
) -> Vec<Message> {
    let mut link = CanReceiver::<64, LEVELS, F>::new(node_id(HOST));
    let mut buf = vec![0; 4096];
    let mut rx = FramingRx::<F, CanSender, 16>::with_slots(&mut buf, 200);
    let mut heard = Vec::new();
    for (id, data) in frames {
        let Some(delivery) = link.receive(*id, true, data) else {
            continue;
        };
        if delivery.priority >= SLOT_PRIORITY {
            continue;
        }
        if delivery.gap {
            rx.abort(delivery.sender);
        }
        rx.stage_with(delivery.sender, F::out_of_band(delivery.head), data)
            .expect("the frame fits");
        loop {
            rx.reassemble();
            let Some((sender, _, message)) = rx.keyed_message() else {
                break;
            };
            if sender.source.get() == source {
                heard.push((delivery.priority, message.to_vec()));
            }
        }
    }
    heard
}

/// What the interrupt of the schedule did.
#[derive(Default)]
struct Done {
    /// Frames of level 6 and level 7 that were taken, each with its number in the first two bytes
    passing: [u16; 2],
    slots: u32,
    last_stop: Option<Duration>,
    /// From each hold to its release
    held: Vec<(Duration, Duration)>,
}

/// Sends the next frame of level 6 or 7 past the schedule, as the sync and a stop go. Whether it was taken.
fn pass<F: CanForm, const STOP_BUFFER: bool>(
    rig: &mut Rig<STOP_BUFFER>,
    done: &mut Done,
    is_stop: bool,
) -> bool {
    let number = &mut done.passing[usize::from(is_stop)];
    let priority = match is_stop {
        true => Priority::HIGHEST,
        false => SLOT_PRIORITY,
    };
    let id = raw::<F>(priority, *number as u8);
    let data = u64::from(*number).to_le_bytes();
    let is_taken = rig.hold.try_send(id, &data, None).unwrap();
    *number += u16::from(is_taken);
    if is_stop && is_taken {
        done.last_stop = Some(rig.bus.now());
    }
    is_taken
}

/// One block: hold, up to three slots, close and release, each at a random time. With `has_resets` the controller forgets
/// its frames in some, and no sync goes out: one in the controller would be lost. A stop is not.
async fn block<F: CanForm, const STOP_BUFFER: bool>(
    random: &mut Random,
    rig: &mut Rig<STOP_BUFFER>,
    done: &mut Done,
    has_resets: bool,
) {
    let ns = Duration::from_nanos;
    rig.node.interrupt().await;
    rig.hold.hold();
    let from = rig.bus.now();
    // shorter than a frame at times, so the block starts with one on the wire
    rig.bus.sleep(ns(random.below(300_000))).await;
    if has_resets && random.one_in(3) {
        rig.hold.reset();
    }
    for _ in 0..random.below(4) {
        let data = u64::from(done.passing[0]).to_le_bytes();
        let frame = TxFrame {
            id: raw::<F>(SLOT_PRIORITY, 0),
            data: &data,
            mark: None,
        };
        if random.one_in(2) {
            rig.hold.prepare_slot(frame);
            rig.bus.sleep(ns(random.below(250_000))).await;
            // the time doesn't matter here: the hardware starts it below, somewhere before the interrupt or never
            let arming = rig.hold.arm_slot(ww_device::Instant::from_micros(0));
            let is_armed = arming != Arming::Never;
            if is_armed && random.one_in(3) {
                rig.hold.start_armed();
                rig.bus.sleep(ns(random.below(150_000))).await;
            }
            if random.one_in(4) {
                pass::<F, STOP_BUFFER>(rig, done, true);
                rig.bus.sleep(ns(random.below(150_000))).await;
            }
            if has_resets && random.one_in(6) {
                rig.hold.reset();
            }
            if is_armed && random.one_in(3) {
                rig.hold.start_armed();
                rig.bus.sleep(ns(random.below(150_000))).await;
            }
            rig.hold.start_slot(frame);
        } else {
            rig.hold.send_slot(frame);
        }
        done.passing[0] += 1;
        done.slots += 1;
        if random.one_in(3) {
            let is_stop = has_resets || random.one_in(2);
            // the one before is gone by then, also when it was repeated
            let is_gone = |last: Duration| last + ms(5) < rig.bus.now();
            let is_first = is_stop && done.last_stop.is_none_or(is_gone);
            let is_taken = pass::<F, STOP_BUFFER>(rig, done, is_stop);
            assert!(is_taken || !is_first, "a stop always finds room");
        }
        rig.bus.sleep(ns(random.below(250_000))).await;
        if has_resets && random.one_in(6) {
            rig.hold.reset();
        }
    }
    if random.one_in(2) {
        rig.hold.close();
        rig.bus.sleep(ns(random.below(150_000))).await;
    }
    done.held.push((from, rig.bus.now()));
    rig.hold.release();
}

/// The frames of level 6 or 7 in `frames` have increasing numbers, and their counts are the numbers.
fn check_passing(frames: &[(u32, Vec<u8>)], priority: Priority, told: &str) -> Vec<u16> {
    let ids = frames
        .iter()
        .map(|(id, data)| (CanId::from_raw(*id).unwrap(), data));
    let of_level = ids.filter(|(id, _)| id.priority == priority);
    let mut numbers: Vec<_> = of_level
        .map(|(id, data)| {
            let number = u16::from_le_bytes([data[0], data[1]]);
            assert_eq!(u16::from(id.count), number % 64, "{told}");
            number
        })
        .collect();
    // an error in the last bit repeats a frame at once
    numbers.dedup();
    assert!(numbers.is_sorted_by(|a, b| a < b), "{told}: {numbers:?}");
    numbers
}

async fn random_holds<F: CanForm + 'static, const STOP_BUFFER: bool>(
    seed: u64,
    driver: fn(Node) -> Driver,
    hold: fn(Driver) -> HoldDriver<STOP_BUFFER>,
    bus: Bus,
) {
    let mut random = Random::new(seed);
    let told = format!("seed {seed}, FD {}", F::PACKED);
    let has_faults = random.one_in(2);
    let has_resets = random.one_in(3);
    let rate = 12 + random.below(30);
    let node = bus.attach(NodeConfig {
        stop_buffer: STOP_BUFFER,
        ..NodeConfig::default()
    });
    let hold = hold(driver(node.clone()));
    let mut rig = Rig::with(bus, node, hold);
    let attempts = watch(&rig.bus, seed, if has_faults { rate } else { 0 });
    let delay = random.below(150_000);
    rig.node.set_interrupt_delay(Duration::from_nanos(delay));

    let said = [HELD, RIVAL].map(|source| messages(&mut random, source, 60));
    // kept here: a node leaves the bus with its last clone, and its waiting frames with it
    let rival = rig.bus.attach(NodeConfig::default());
    let talkers = [
        spawn_local(talk::<F>(HELD, rig.hold.clone(), said[0].clone())),
        spawn_local(talk::<F>(RIVAL, driver(rival.clone()), said[1].clone())),
    ];
    let mut done = Done::default();
    while !talkers[0].is_finished() {
        rig.bus
            .sleep(Duration::from_nanos(random.below(1_200_000)))
            .await;
        if random.one_in(5) {
            let is_stop = has_resets || random.one_in(2);
            pass::<F, STOP_BUFFER>(&mut rig, &mut done, is_stop);
        }
        block::<F, STOP_BUFFER>(&mut random, &mut rig, &mut done, has_resets).await;
    }
    for talker in talkers {
        talker.await.unwrap();
    }
    rig.settle().await;
    drop(rival);

    let frames: Vec<_> = std::iter::from_fn(|| rig.host.try_recv())
        .map(|received| (received.frame.id().raw(), received.frame.data().to_vec()))
        .collect();
    for (source, said) in [HELD, RIVAL].into_iter().zip(&said) {
        assert_eq!(&assemble::<F, 3>(&frames, source), said, "{told}, {source}");
        assert_eq!(&assemble::<F, 5>(&frames, source), said, "{told}, {source}");
        assert_eq!(&assemble::<F, 8>(&frames, source), said, "{told}, {source}");
    }

    let own = rig.node.key();
    for (at, sender, id) in attempts.lock().unwrap().iter() {
        let is_ordinary = CanId::from_raw(*id).unwrap().priority < SLOT_PRIORITY;
        let is_held = (done.held.iter()).any(|(from, to)| from < at && at < to);
        assert!(
            *sender != own || !is_ordinary || !is_held,
            "{told}: {id:#x} at {at:?}"
        );
    }

    let stops = check_passing(&frames, Priority::HIGHEST, &told);
    assert_eq!(
        stops,
        Vec::from_iter(0..done.passing[1]),
        "{told}: no stop is lost"
    );
    let passed = check_passing(&frames, SLOT_PRIORITY, &told);
    let slots = rig.hold.slots();
    assert_eq!(slots.sent.get() + slots.dropped.get(), done.slots, "{told}");
    // the rest of level 6 are syncs, of which none is lost
    let heard = u32::from(done.passing[0]) - slots.dropped.get();
    if has_faults || has_resets {
        // receivers may have a frame that its sender counts as failed, or whose outcome it never read
        assert!(passed.len() as u32 >= heard, "{told}");
    } else {
        assert_eq!(passed.len() as u32, heard, "{told}");
    }
}

#[tokio::test(start_paused = true)]
async fn random_holds_lose_repeat_and_reorder_nothing_on_a_classic_bus() {
    run(async {
        for seed in 0..40 {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            random_holds::<CanFraming, false>(seed, Driver::new, HoldDriver::new, bus).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn random_holds_lose_repeat_and_reorder_nothing_with_a_stop_buffer() {
    run(async {
        for seed in 200..240 {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let hold = HoldDriver::with_stop_buffer;
            random_holds::<CanFraming, true>(seed, Driver::new, hold, bus).await;
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn random_holds_lose_repeat_and_reorder_nothing_on_a_can_fd_bus() {
    run(async {
        for seed in 100..140 {
            let bus = Bus::new(BusConfig::fd(BitRate::M1, BitRate::M2));
            let driver = |node| Driver::fd(node, true);
            random_holds::<CanFdFraming, false>(seed, driver, HoldDriver::new, bus).await;
        }
    })
    .await;
}

/// The hold falls on every part of three frames, and to the nanosecond on the start and the end of each. The first one
/// is damaged or not.
#[tokio::test(start_paused = true)]
async fn a_cancel_at_the_moment_of_the_start_loses_nothing() {
    let faults = [
        None,
        Some(Fault::Error(Field::Crc)),
        Some(Fault::LastEofBit { missed_by: vec![] }),
    ];
    run(async {
        for fault in faults {
            let begin = async || {
                let mut rig = Rig::classic(NodeConfig::default());
                if let Some(fault) = fault.clone() {
                    rig.bus.inject(fault);
                }
                for n in 0..3 {
                    assert!(rig.say(Priority::NORMAL, n));
                }
                rig
            };
            let mut times: Vec<_> = (0..700).step_by(7).map(us).collect();
            let mut rig = begin().await;
            rig.settle().await;
            for received in std::iter::from_fn(|| rig.host.try_recv()) {
                for edge in [received.started, received.at] {
                    let ns = Duration::from_nanos(1);
                    times.extend([edge.saturating_sub(ns), edge, edge + ns]);
                }
            }
            for time in times {
                let mut rig = begin().await;
                rig.bus.sleep(time).await;
                rig.hold.hold();
                rig.bus.sleep(us(200)).await;
                let sent = rig.node.stats().sent;
                rig.bus.sleep(us(200)).await;
                assert_eq!(rig.node.stats().sent, sent, "{fault:?} {time:?}");
                rig.hold.release();
                rig.settle().await;
                assert_eq!(rig.heard(), [0, 1, 2], "{fault:?} {time:?}");
            }
        }
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_frame_that_was_sent_despite_the_cancel_is_not_queued_again() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.start(0..2).await;
        rig.hold.hold();
        rig.bus.sleep(ms(1)).await;
        assert_eq!(rig.frames(), [0]);
        assert_eq!(rig.hold.state().waiting, 1);
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [1]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_damaged_frame_waits_for_the_release() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        let attempts = watch(&rig.bus, 0, 0);
        rig.bus.inject(Fault::Error(Field::Crc));
        rig.start(0..3).await;
        rig.hold.hold();
        rig.bus.sleep(ms(1)).await;
        // the damaged attempt itself isn't recorded
        assert_eq!(attempts.lock().unwrap().len(), 0);
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [0, 1, 2]);
        assert_eq!(attempts.lock().unwrap().len(), 3);
    })
    .await;
}

/// The frames stay and go out once the node is back, or its driver drops them: as without a hold.
#[tokio::test(start_paused = true)]
async fn held_frames_follow_the_rule_of_the_driver_at_a_bus_off() {
    run(async {
        for drops in [false, true] {
            let mut rig = Rig::classic(NodeConfig {
                cancel_at_bus_off: drops,
                ..NodeConfig::default()
            });
            rig.start(0..3).await;
            rig.hold.hold();
            rig.node.force_bus_off();
            assert_eq!(rig.hold.state().waiting, if drops { 0 } else { 3 });
            // nobody is told of a slot that can't go out
            rig.slot(9);
            rig.hold.close();
            assert_eq!(rig.hold.slots().dropped.get(), 1);
            rig.hold.release();
            rig.node.wait_error_state(ErrorState::Active).await;
            rig.settle().await;
            assert!(rig.say(Priority::NORMAL, 3));
            rig.settle().await;
            let all: &[u8] = if drops { &[3] } else { &[0, 1, 2, 3] };
            assert_eq!(rig.heard(), all);
        }
    })
    .await;
}

/// Another node waits with a frame of the lowest level while [HELD]'s first one is on the wire. The FIFO has no room for a
/// stop before that ends, so the interrupt there queues it: in the pause between two frames, 3 us, or too late for it.
const INTERRUPTS: [(Duration, bool); 2] =
    [(Duration::ZERO, true), (Duration::from_micros(10), false)];

/// Three frames fill the queue, and the first one is on the wire: a stop goes next, or after one frame of another node,
/// and doesn't wait for the release.
#[tokio::test(start_paused = true)]
async fn a_stop_is_not_held() {
    run(async {
        for (delay, is_next) in INTERRUPTS {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.node.set_interrupt_delay(delay);
            rig.start(0..3).await;
            let _rival = rig.rival_says(5);
            rig.hold.hold();
            assert!(rig.say(Priority::HIGHEST, 7));
            assert!(!rig.say(Priority::NORMAL, 3));
            rig.bus.sleep(ms(1)).await;
            let frames = if is_next { [0, 7, 5] } else { [0, 5, 7] };
            assert_eq!(rig.frames(), frames);
            rig.hold.release();
            rig.settle().await;
            assert_eq!(rig.frames(), [1, 2]);
        }
    })
    .await;
}

/// A driver without a call for a stop can hold and release at once.
#[tokio::test(start_paused = true)]
async fn a_hold_around_a_stop_lets_it_pass_the_waiting_frames() {
    run(async {
        for (delay, is_next) in INTERRUPTS {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.node.set_interrupt_delay(delay);
            rig.start(0..3).await;
            let _rival = rig.rival_says(5);
            rig.hold.hold();
            assert!(rig.say(Priority::HIGHEST, 7));
            rig.hold.release();
            rig.settle().await;
            let frames = if is_next {
                [0, 7, 1, 2, 5]
            } else {
                [0, 5, 7, 1, 2]
            };
            assert_eq!(rig.frames(), frames);
        }
    })
    .await;
}

/// Without a hold or a schedule: three frames fill the queue, the first one is on the wire, and the stop is the next one
/// of its node. The others follow it in their order.
#[tokio::test(start_paused = true)]
async fn a_stop_passes_the_waiting_frames_of_its_node() {
    run(async {
        for (delay, is_next) in INTERRUPTS {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.node.set_interrupt_delay(delay);
            rig.start(0..3).await;
            let _rival = rig.rival_says(5);
            assert_eq!(rig.hold.stop(), StopState::Idle);
            assert!(rig.stop(7));
            assert_eq!(rig.hold.stop(), StopState::Waiting);
            // the same one again isn't sent twice
            assert!(rig.stop(7));
            rig.settle().await;
            assert_eq!(rig.hold.stop(), StopState::Idle);
            let frames = if is_next {
                [0, 7, 1, 2, 5]
            } else {
                [0, 5, 7, 1, 2]
            };
            assert_eq!(rig.frames(), frames);
            assert_eq!(rig.hold.slots().stops.get(), 0, "no block");
        }
    })
    .await;
}

/// A frame of another node is on the wire, so the stop has room at once and goes next, however late the interrupt is.
#[tokio::test(start_paused = true)]
async fn a_stop_goes_right_after_the_frame_of_another_node() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.node.set_interrupt_delay(us(100));
        let _rival = rig.rival_says(5);
        rig.start(0..0).await;
        rig.start(0..3).await;
        assert!(rig.stop(7));
        rig.settle().await;
        assert_eq!(rig.frames(), [5, 7, 0, 1, 2]);
    })
    .await;
}

/// With a TX buffer of its own the stop doesn't wait for the interrupt behind the node's frame.
#[tokio::test(start_paused = true)]
async fn a_stop_in_its_own_buffer_is_always_the_next_frame() {
    run(async {
        for (delay, _) in INTERRUPTS {
            let bus = Bus::new(BusConfig::classic(BitRate::M1));
            let node = bus.attach(NodeConfig {
                stop_buffer: true,
                ..NodeConfig::default()
            });
            let hold = HoldDriver::with_stop_buffer(Driver::new(node.clone()));
            let mut rig = Rig::with(bus, node, hold);
            rig.node.set_interrupt_delay(delay);
            rig.start(0..3).await;
            let _rival = rig.rival_says(5);
            assert!(rig.stop(7));
            rig.settle().await;
            let frames = rig.frames();
            assert_eq!(frames[..2], [0, 7]);
            let own: Vec<_> = frames.into_iter().filter(|n| *n != 5).collect();
            assert_eq!(own, [0, 7, 1, 2]);
        }
    })
    .await;
}

/// A slot that waits behind another node's frame goes after the stop. It is late, and not dropped.
#[tokio::test(start_paused = true)]
async fn a_stop_delays_a_slot_and_is_counted() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        let _rival = rig.rival_says(5);
        rig.start(0..0).await;
        rig.hold.hold();
        rig.slot(9);
        assert!(rig.stop(7));
        rig.bus.sleep(ms(1)).await;
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [5, 7, 9]);
        let slots = rig.hold.slots();
        assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
        assert_eq!(slots.stops.get(), 1);
    })
    .await;
}

/// The controller forgets its frames at every part of the frames before the stop, of the stop, and of those after it.
#[tokio::test(start_paused = true)]
async fn a_stop_outlasts_a_reset_of_the_controller() {
    run(async {
        for after in (0..600).step_by(5).map(us) {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.node.set_interrupt_delay(us(50));
            rig.start(0..3).await;
            assert!(rig.stop(7));
            rig.bus.sleep(after).await;
            rig.hold.reset();
            rig.settle().await;
            assert_eq!(rig.hold.stop(), StopState::Idle);
            let stops = rig.heard().into_iter().filter(|n| *n == 7).count();
            assert_eq!(stops, 1, "{after:?}");
        }
    })
    .await;
}

/// The node leaves the bus before the stop is sent, or already has. Its driver drops the other frames or keeps them, and
/// takes them back when it gives up.
#[tokio::test(start_paused = true)]
async fn a_stop_outlasts_a_bus_off_and_a_cancel() {
    run(async {
        for (drops, is_off_before) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut rig = Rig::classic(NodeConfig {
                cancel_at_bus_off: drops,
                ..NodeConfig::default()
            });
            rig.start(0..3).await;
            if is_off_before {
                rig.node.force_bus_off();
            }
            assert!(rig.stop(7));
            if !is_off_before {
                rig.node.force_bus_off();
            }
            assert_eq!(rig.hold.stop(), StopState::Waiting);
            rig.node.wait_error_state(ErrorState::Active).await;
            rig.settle().await;
            let frames: &[u8] = if drops { &[7] } else { &[7, 0, 1, 2] };
            assert_eq!(rig.heard(), frames, "drops {drops}, {is_off_before}");
        }

        let mut rig = Rig::classic(NodeConfig::default());
        rig.start(0..3).await;
        assert!(rig.stop(7));
        rig.hold.cancel_waiting();
        rig.settle().await;
        assert_eq!(rig.heard(), [0, 7]);
    })
    .await;
}

/// The frames that the node holds and those in its controller, without the one that went out before.
#[tokio::test(start_paused = true)]
async fn a_bus_off_tells_how_many_frames_were_unsent() {
    run(async {
        for is_held in [false, true] {
            for (after, unsent) in [(us(0), 3), (us(150), 2)] {
                let mut rig = Rig::classic(NodeConfig {
                    cancel_at_bus_off: true,
                    ..NodeConfig::default()
                });
                rig.start(0..3).await;
                rig.bus.sleep(after).await;
                if is_held {
                    rig.hold.hold();
                }
                // only the first frame had the time to go out
                rig.node.force_bus_off();
                let state = rig.hold.state();
                assert_eq!(state.waiting, 0, "dropped");
                assert_eq!(state.unsent_at_off, Some(unsent), "{after:?} {is_held}");
                rig.hold.release();
                rig.node.wait_error_state(ErrorState::Active).await;
                assert!(rig.say(Priority::NORMAL, 3));
                assert_eq!(rig.hold.state().unsent_at_off, None);
            }
        }
    })
    .await;
}

/// The first frame is on the wire when the oldest ones are cancelled, also during a hold.
#[tokio::test(start_paused = true)]
async fn the_newest_frames_stay_when_the_others_are_cancelled() {
    run(async {
        for is_held in [false, true] {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.start(0..3).await;
            if is_held {
                rig.hold.hold();
            }
            assert!(rig.hold.cancel_all_but(1));
            assert_eq!(rig.hold.state().waiting, 2, "with the one on the wire");
            rig.bus.sleep(ms(1)).await;
            rig.hold.release();
            rig.settle().await;
            assert_eq!(rig.frames(), [0, 2], "{is_held}");
            assert_eq!(rig.hold.state().waiting, 0);
        }
    })
    .await;
}

/// Different stops go out in their order. One that is given up doesn't, and the other frames still do.
#[tokio::test(start_paused = true)]
async fn stops_go_in_order_until_they_are_dropped() {
    run(async {
        for is_dropped in [false, true] {
            let mut rig = Rig::classic(NodeConfig::default());
            let _rival = rig.rival_says(5);
            rig.start(0..0).await;
            rig.start(0..2).await;
            assert!(rig.stop(7));
            assert!(rig.stop(8));
            if is_dropped {
                rig.hold.drop_stop();
                assert_eq!(rig.hold.stop(), StopState::Idle);
            }
            rig.settle().await;
            let frames: &[u8] = match is_dropped {
                true => &[5, 0, 1],
                false => &[5, 7, 8, 0, 1],
            };
            assert_eq!(rig.frames(), frames);
        }
    })
    .await;
}

/// The node gets another node id while its stop waits: the stop goes out from the new one.
#[tokio::test(start_paused = true)]
async fn a_stop_goes_out_from_a_new_node_id() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.node.force_bus_off();
        assert!(rig.stop(7));
        rig.hold.reset_as(|id| {
            let id = CanId::from_raw(id).unwrap();
            CanId { source: 9, ..id }.to_raw()
        });
        rig.node.wait_error_state(ErrorState::Active).await;
        rig.settle().await;
        let received = rig.host.try_recv().unwrap();
        let id = CanId::from_raw(received.frame.id().raw()).unwrap();
        assert_eq!((id.source, id.priority), (9, Priority::HIGHEST));
        assert_eq!(received.frame.data()[0], 7);
    })
    .await;
}

/// What passes the frames that are held.
#[derive(Copy, Clone, Debug)]
enum Passing {
    Sync,
    Slot,
    Stop,
}

/// Three frames fill the memory of the FIFO, and what passes them waits: in the FIFO behind another node's frame, or
/// in the memory behind the node's own one.
#[tokio::test(start_paused = true)]
async fn a_stop_a_slot_and_a_sync_find_room_beside_a_full_queue() {
    use Passing::{Slot, Stop, Sync};
    let sequences: [&[Passing]; 8] = [
        &[Sync, Slot, Stop],
        &[Sync, Stop, Slot],
        &[Slot, Sync, Stop],
        &[Slot, Slot, Stop],
        &[Stop, Slot],
        &[Stop, Stop],
        &[Stop, Stop, Slot],
        &[Stop, Sync, Slot],
    ];
    run(async {
        for (passing, is_own) in sequences.iter().flat_map(|s| [(s, false), (s, true)]) {
            let mut rig = Rig::classic(NodeConfig::default());
            let rival = (!is_own).then(|| rig.rival_says(5));
            rig.bus.sleep(us(20)).await;
            rig.start(0..3).await;
            rig.hold.hold();
            for (n, passing) in (10..).zip(passing.iter()) {
                match passing {
                    Sync => assert!(rig.say(SLOT_PRIORITY, n)),
                    Slot => rig.slot(n),
                    Stop => assert!(rig.say(Priority::HIGHEST, n)),
                }
            }
            rig.bus.sleep(ms(1)).await;
            rig.hold.release();
            rig.settle().await;
            drop(rival);

            // the stops go first, then the others, each in their order
            let (stops, others): (Vec<_>, Vec<_>) = (10..)
                .zip(passing.iter())
                .partition(|(_, passing)| matches!(passing, Stop));
            let passed = stops.into_iter().chain(others).map(|(n, _)| n);
            let frames: Vec<u8> = match is_own {
                false => [5].into_iter().chain(passed).chain(0..3).collect(),
                true => [0].into_iter().chain(passed).chain(1..3).collect(),
            };
            assert_eq!(rig.frames(), frames, "{passing:?}, own {is_own}");
            assert_eq!(rig.hold.slots().dropped.get(), 0, "{passing:?}");
        }
    })
    .await;
}

/// A second sync has to wait: the last places are for a slot and a stop.
#[tokio::test(start_paused = true)]
async fn a_sync_leaves_room_for_a_slot_and_a_stop() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.start(0..3).await;
        rig.hold.hold();
        assert!(rig.say(SLOT_PRIORITY, 10));
        assert!(!rig.say(SLOT_PRIORITY, 11));
        rig.slot(12);
        assert!(rig.say(Priority::HIGHEST, 13));
        assert!(!rig.say(Priority::HIGHEST, 14), "the memory is full");
        rig.bus.sleep(ms(1)).await;
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [0, 13, 10, 12, 1, 2]);
    })
    .await;
}

/// The controller forgets its frames at every part of a frame on the wire, and before or after the interrupt has read
/// what became of it. The host may have got that frame: it goes out again, and is found by its count.
#[tokio::test(start_paused = true)]
async fn a_reset_of_the_controller_during_a_hold_loses_nothing() {
    run(async {
        for after in (0..250).step_by(5).map(us) {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.node.set_interrupt_delay(us(50));
            rig.start(0..3).await;
            rig.hold.hold();
            rig.bus.sleep(after).await;
            rig.hold.reset();
            let waiting = rig.hold.state().waiting;
            assert!((2..=3).contains(&waiting), "{after:?}: {waiting}");
            // the hold goes on
            assert!(!rig.say(Priority::NORMAL, 3));
            rig.slot(9);
            rig.bus.sleep(ms(1)).await;
            assert_eq!(rig.hold.slots().sent.get(), 1, "{after:?}");
            rig.hold.release();
            rig.settle().await;
            assert!(rig.say(Priority::NORMAL, 3));
            rig.settle().await;
            let (slots, others): (Vec<_>, Vec<_>) = rig.heard().into_iter().partition(|n| *n == 9);
            assert_eq!(slots, [9], "{after:?}");
            assert_eq!(others, [0, 1, 2, 3], "{after:?}");
        }
    })
    .await;
}

/// More resets than a [Hold](ww_device::can::hold::Hold) has places, each with a slot in the controller.
#[tokio::test(start_paused = true)]
async fn a_slot_the_controller_forgot_counts_as_dropped() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        for n in 1..=10 {
            rig.hold.hold();
            rig.slot(9);
            rig.bus.sleep(us(20)).await;
            rig.hold.reset();
            assert_eq!(rig.hold.state().waiting, 0);
            rig.hold.release();
            rig.bus.sleep(ms(1)).await;
            let slots = rig.hold.slots();
            assert_eq!((slots.sent.get(), slots.dropped.get()), (0, n));
        }
        assert!(rig.say(Priority::NORMAL, 3));
        rig.settle().await;
        assert_eq!(rig.frames(), [3]);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_slot_goes_after_the_frame_on_the_wire() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.start(0..3).await;
        rig.hold.hold();
        rig.slot(9);
        rig.bus.sleep(ms(1)).await;
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [0, 9, 1, 2]);
        let slots = rig.hold.slots();
        assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
    })
    .await;
}

fn slot_frame(data: &[u8; 8]) -> TxFrame<'_> {
    TxFrame {
        id: raw::<CanFraming>(SLOT_PRIORITY, 0),
        data,
        mark: None,
    }
}

/// The frame gets a place in the full controller as soon as there is one, and no attempt starts before the slot does.
#[tokio::test(start_paused = true)]
async fn a_slot_prepared_on_a_full_bus_starts_when_told() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        let attempts = watch(&rig.bus, 0, 0);
        rig.start(0..3).await;
        rig.hold.hold();
        rig.hold.prepare_slot(slot_frame(&[9; 8]));
        // its count would be the later one
        assert!(!rig.say(SLOT_PRIORITY, 8));
        rig.bus.sleep(ms(1)).await;
        assert_eq!(attempts.lock().unwrap().len(), 1, "the frame on the wire");
        assert_eq!(rig.node.waiting(), 0);
        let at = rig.bus.now();
        rig.hold.start_slot(slot_frame(&[9; 8]));
        assert!(rig.say(SLOT_PRIORITY, 8));
        rig.bus.sleep(ms(1)).await;
        assert_eq!(attempts.lock().unwrap()[1].0, at);
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [0, 9, 8, 1, 2]);
        let slots = rig.hold.slots();
        assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
    })
    .await;
}

/// The stop takes the place of the prepared frame in the controller. `moved` frames are moved between the stop and the
/// start: the slot's frame is back in the controller by then, or not.
#[tokio::test(start_paused = true)]
async fn a_stop_between_the_preparation_and_the_start_loses_neither() {
    run(async {
        for moved in 0..4 {
            for is_busy in [false, true] {
                let mut rig = Rig::classic(NodeConfig::default());
                rig.hold = rig.hold.clone().in_pieces();
                let rival = is_busy.then(|| rig.rival_says(5));
                rig.start(0..0).await;
                rig.hold.hold();
                rig.hold.prepare_slot(slot_frame(&[9; 8]));
                assert!(rig.hold.go_on());
                assert!(!rig.hold.go_on());
                assert!(rig.stop(7));
                for _ in 0..moved {
                    rig.hold.go_on();
                }
                rig.hold.start_slot(slot_frame(&[9; 8]));
                while rig.hold.go_on() {}
                rig.bus.sleep(ms(1)).await;
                rig.hold.release();
                rig.settle().await;
                let mut frames = rig.frames();
                assert_eq!(frames.first() == Some(&5), is_busy);
                frames.retain(|frame| *frame != 5);
                assert_eq!(frames, [7, 9], "{moved}, busy: {is_busy}");
                let slots = rig.hold.slots();
                let counts = [slots.sent, slots.dropped, slots.stops];
                assert_eq!(counts.map(|count| count.get()), [1, 0, 1]);
                drop(rival);
            }
        }
    })
    .await;
}

/// The second stop and the slot that was taken back wait for the outcome of the first stop, which is on the wire. The
/// mailbox for the prepared frame is free all the time.
#[tokio::test(start_paused = true)]
async fn a_prepared_slot_passes_no_frame_that_waits_for_a_stop_on_the_wire() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.hold.hold();
        assert!(rig.stop(7));
        rig.bus.sleep(us(20)).await;
        rig.slot(8);
        rig.hold.prepare_slot(slot_frame(&[9; 8]));
        assert!(rig.stop(6));
        rig.hold.start_slot(slot_frame(&[9; 8]));
        rig.bus.sleep(ms(1)).await;
        rig.hold.release();
        rig.settle().await;
        assert_eq!(rig.frames(), [7, 6, 8, 9]);
        let slots = rig.hold.slots();
        let counts = [slots.sent, slots.dropped, slots.stops];
        assert_eq!(counts.map(|count| count.get()), [2, 0, 2]);
    })
    .await;
}

/// A frame that was prepared and never started isn't sent, and isn't counted.
#[tokio::test(start_paused = true)]
async fn the_close_drops_a_prepared_slot() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.hold.hold();
        rig.hold.prepare_slot(slot_frame(&[9; 8]));
        rig.hold.close();
        rig.hold.release();
        assert!(rig.say(SLOT_PRIORITY, 8));
        rig.settle().await;
        assert_eq!(rig.frames(), [8]);
        let slots = rig.hold.slots();
        assert_eq!((slots.sent.get(), slots.dropped.get()), (0, 0));
    })
    .await;
}

/// A stop comes after each frame that is moved, at the hold and at the release. It goes before all that are still kept.
#[tokio::test(start_paused = true)]
async fn a_stop_between_two_frames_that_are_moved_goes_first() {
    run(async {
        for moved in 0..4 {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.hold = rig.hold.clone().in_pieces();
            rig.start(0..3).await;
            rig.hold.hold();
            for _ in 0..moved {
                rig.hold.go_on();
            }
            assert!(rig.stop(7));
            while rig.hold.go_on() {}
            rig.bus.sleep(ms(1)).await;
            assert_eq!(rig.frames(), [0, 7], "{moved}");
            rig.hold.release();
            for _ in 0..moved {
                rig.hold.go_on();
            }
            assert!(rig.stop(8));
            while rig.hold.go_on() {}
            rig.settle().await;
            assert_eq!(rig.frames(), [8, 1, 2], "{moved}");
        }
    })
    .await;
}

/// The bus is busy with another node's frame until the block is over. A slot that is on the wire then still counts.
#[tokio::test(start_paused = true)]
async fn the_close_drops_a_slot_that_still_waits() {
    run(async {
        for (closed_after, frames, counts) in
            [(us(20), vec![5], (0, 1)), (us(180), vec![5, 9], (1, 0))]
        {
            let mut rig = Rig::classic(NodeConfig::default());
            let rival = rig.bus.attach(NodeConfig::default());
            rig.hold.hold();
            let mut rival = Driver::new(rival);
            let id = raw::<CanFraming>(Priority::NORMAL, 0);
            assert!(rival.try_send(id, &[5; 8], None).unwrap());
            rig.bus.sleep(us(20)).await;
            rig.slot(9);
            rig.bus.sleep(closed_after).await;
            rig.hold.close();
            rig.bus.sleep(ms(1)).await;
            rig.hold.release();
            // not in a block
            rig.slot(10);
            rig.settle().await;
            assert_eq!(rig.frames(), frames);
            let slots = rig.hold.slots();
            assert_eq!(
                (slots.sent.get(), slots.dropped.get()),
                (counts.0, counts.1 + 1)
            );
        }
    })
    .await;
}

/// A node that changes to slots drops the values that wait since before. One on the wire may get through, but isn't
/// repeated.
#[tokio::test(start_paused = true)]
async fn frames_picked_in_a_hold_do_not_go_back() {
    run(async {
        for is_damaged in [false, true] {
            let mut rig = Rig::classic(NodeConfig::default());
            if is_damaged {
                rig.bus.inject(Fault::Error(Field::Crc));
            }
            // nothing is held yet
            while rig.hold.drop_held(|_| true) {}
            rig.start(0..3).await;
            while rig.hold.drop_held(|_| true) {}
            rig.hold.hold();
            while rig.hold.drop_held(|frame| frame.data[0] < 2) {}
            rig.slot(9);
            rig.bus.sleep(ms(1)).await;
            // one is held, and those that were dropped and not sent count until it went out
            let dropped = if is_damaged { 2 } else { 1 };
            assert_eq!(rig.hold.state().waiting, 1 + dropped);
            assert!(!rig.hold.has_only_dropped());
            rig.hold.release();
            rig.settle().await;
            assert_eq!(rig.hold.state().waiting, 0);
            let sent: &[u8] = if is_damaged { &[9, 2] } else { &[0, 9, 2] };
            assert_eq!(rig.frames(), sent, "damaged: {is_damaged}");
        }
    })
    .await;
}

/// Frames that a node dropped at the change to slots weren't sent. Nothing says so while the bus is dead, also after the
/// controller forgot its frames.
#[tokio::test(start_paused = true)]
async fn frames_picked_on_a_dead_bus_do_not_look_sent() {
    run(async {
        for is_reset in [false, true] {
            let mut rig = Rig::classic(NodeConfig::default());
            rig.node.set_connected(false);
            rig.start(0..3).await;
            rig.hold.hold();
            while rig.hold.drop_held(|_| true) {}
            if is_reset {
                rig.hold.reset();
            }
            rig.hold.release();
            rig.bus.sleep(ms(5)).await;
            assert_eq!(rig.node.waiting(), 0);
            assert_eq!(rig.hold.state().waiting, 3, "reset: {is_reset}");
            assert!(rig.hold.has_only_dropped());
            // until a later one went out
            rig.node.set_connected(true);
            assert!(rig.say(Priority::NORMAL, 3));
            assert!(!rig.hold.has_only_dropped());
            rig.settle().await;
            assert_eq!(rig.hold.state().waiting, 0);
            assert_eq!(rig.frames(), [3]);
        }
    })
    .await;
}

/// It stays with that when the controller forgets its frames before their outcome is known. Slots, the sync and a stop
/// aren't asked about.
#[tokio::test(start_paused = true)]
async fn only_ordinary_frames_are_picked_and_a_reset_brings_none_back() {
    run(async {
        let mut rig = Rig::classic(NodeConfig::default());
        rig.node.set_connected(false);
        rig.start(0..3).await;
        rig.hold.hold();
        assert!(rig.say(SLOT_PRIORITY, 7));
        rig.slot(8);
        assert!(rig.stop(9));
        let mut asked = vec![];
        while rig.hold.drop_held(|frame| {
            asked.push(frame.data[0]);
            frame.data[0] != 1
        }) {}
        assert_eq!(asked, [0, 1, 2]);
        rig.hold.reset();
        rig.node.set_connected(true);
        rig.hold.release();
        rig.settle().await;
        let ordinary: Vec<_> = rig.frames().into_iter().filter(|n| *n < 3).collect();
        assert_eq!(ordinary, [1]);
    })
    .await;
}

/// The buses of a node are held together, a slot has one identifier on all of them, and a frame is dropped on all.
#[tokio::test(start_paused = true)]
async fn all_buses_are_held_together() {
    async fn on<const BUSES: usize>() {
        let world = World::classic(BUSES);
        let mut rigs: Vec<_> = (world.buses.iter())
            .map(|bus| {
                let node = bus.attach(NodeConfig::default());
                let hold = HoldDriver::one_of(Driver::new(node.clone()));
                Rig::with(bus.clone(), node, hold)
            })
            .collect();
        let mut all: [HoldDriver; BUSES] = std::array::from_fn(|bus| rigs[bus].hold.clone());
        for rig in &mut rigs {
            for n in 0..3 {
                assert!(rig.say(Priority::NORMAL, n));
            }
        }
        world.sleep(us(20)).await;
        all.hold();
        assert!(all.is_held());
        while all.drop_held(|frame| frame.data[0] == 1) {}
        all.send_slot(TxFrame {
            id: raw::<CanFraming>(SLOT_PRIORITY, 33),
            data: &[9; 8],
            mark: None,
        });
        world.sleep(ms(1)).await;
        all.close();
        all.release();
        world.settle().await;
        assert!(!all.is_held());
        for rig in &rigs {
            let frames = std::iter::from_fn(|| rig.host.try_recv());
            let frames: Vec<_> = frames
                .map(|received| (received.frame.id().raw(), received.frame.data()[0]))
                .collect();
            let ordinary = |n| (raw::<CanFraming>(Priority::NORMAL, n), n);
            let slot = (raw::<CanFraming>(SLOT_PRIORITY, 33), 9);
            assert_eq!(frames, [ordinary(0), slot, ordinary(2)]);
        }
    }
    run(async {
        assert_eq!(COUNTS, [2, 3]);
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

type SlotCan<const BUSES: usize> =
    RedundantCan<NoopRawMutex, HoldDriver, Crystal, BUSES, (), Slots>;

/// A node with a stop to send on several buses, a host on each.
struct StopRig<const BUSES: usize> {
    world: World,
    rigs: Vec<Rig>,
    can: RedundantCan<NoopRawMutex, HoldDriver, Crystal, BUSES>,
    /// Stops sent so far
    count: Cell<u8>,
}

impl<const BUSES: usize> StopRig<BUSES> {
    fn new(on_every_bus: bool) -> Self {
        let world = World::classic(BUSES);
        let rigs: Vec<_> = (world.buses.iter())
            .map(|bus| {
                let node = bus.attach(NodeConfig::default());
                let hold = HoldDriver::one_of(Driver::new(node.clone()));
                let hold = match on_every_bus {
                    true => hold.with_stops_on_every_bus(),
                    false => hold,
                };
                Rig::with(bus.clone(), node, hold)
            })
            .collect();
        let drivers = std::array::from_fn(|bus| rigs[bus].hold.clone());
        let crystal = Crystal::new(&world.buses[0], ms(7), 0);
        StopRig {
            can: RedundantCan::new(drivers, crystal, WINDOW),
            world,
            rigs,
            count: Cell::new(0),
        }
    }

    /// Runs `test` beside the task that looks at the buses.
    async fn run(&self, test: impl Future<Output = ()>) {
        match select(self.can.run(), test).await {
            Either::First(never) => match never {},
            Either::Second(()) => {}
        }
    }

    /// Sends a stop with the next count on every bus.
    fn stop(&self, number: u8) {
        let count = self.count.replace(self.count.get() + 1);
        let is_sent = (&self.can).send_stop(TxFrame {
            id: raw::<CanFraming>(Priority::HIGHEST, count),
            data: &[number; 8],
            mark: None,
        });
        assert!(is_sent);
    }

    fn state(&self) -> StopState {
        (&self.can).stop()
    }

    fn connect(&self, bus: usize, is_connected: bool) {
        self.rigs[bus].node.set_connected(is_connected);
    }
}

/// A node with slots on several buses, a host on each.
fn with_slots<const BUSES: usize>() -> (World, Vec<Rig>, SlotCan<BUSES>) {
    let world = World::classic(BUSES);
    let rigs: Vec<_> = (world.buses.iter())
        .map(|bus| {
            let node = bus.attach(NodeConfig::default());
            let hold = HoldDriver::one_of(Driver::new(node.clone()));
            Rig::with(bus.clone(), node, hold)
        })
        .collect();
    let holds = std::array::from_fn(|bus| rigs[bus].hold.clone());
    let crystal = Crystal::new(&world.buses[0], ms(7), 0);
    let can = RedundantCan::new(holds, crystal, WINDOW).with_slots();
    (world, rigs, can)
}

/// With full controllers, a slot takes back one frame on each bus. The others come back later, and none is lost.
#[tokio::test(start_paused = true)]
async fn a_slot_needs_one_place_on_each_bus() {
    run(async {
        let (world, mut rigs, can) = with_slots::<2>();
        for rig in &mut rigs {
            rig.hold = rig.hold.clone().in_pieces();
            for number in 1..=3 {
                assert!(rig.say(Priority::NORMAL, number), "room");
            }
        }
        let mut hold = &can;
        hold.hold();
        hold.prepare_slot(slot_frame(&[9; 8]));
        assert!(hold.slot_waits(), "the frames are in its way");
        hold.go_on_to_slot();
        assert!(!hold.slot_waits(), "both controllers have it");
        let left = std::iter::from_fn(|| hold.go_on().then_some(())).count();
        assert_eq!(left, 2 * 2, "one was read on each bus");
        hold.start_slot(slot_frame(&[9; 8]));
        while hold.go_on() {}
        world.sleep(ms(1)).await;
        for rig in &rigs {
            assert_eq!(rig.frames(), [9], "nothing else during the hold");
        }
        hold.release();
        while hold.go_on() {}
        world.settle().await;
        for rig in &rigs {
            assert_eq!(rig.frames(), [1, 2, 3], "all in order");
        }
    })
    .await;
}

/// Before a slot is prepared, each bus gives back the frame in its place, and a stop that waits goes before that.
#[tokio::test(start_paused = true)]
async fn a_slot_finds_its_place_free_on_each_bus() {
    run(async {
        for has_stop in [false, true] {
            let (world, mut rigs, can) = with_slots::<2>();
            for rig in &mut rigs {
                rig.hold = rig.hold.clone().in_pieces();
                for number in 1..=3 {
                    assert!(rig.say(Priority::NORMAL, number), "room");
                }
            }
            let mut hold = &can;
            hold.hold();
            if has_stop {
                assert!(rigs[1].stop(7));
                assert!(!hold.clear_way(), "the stop is first");
                while rigs[1].hold.slot_waits() {
                    assert!(rigs[1].hold.go_on(), "it gets its place");
                }
            }
            let cleared = std::iter::from_fn(|| hold.clear_way().then_some(())).count();
            assert_eq!(cleared, 2, "one on each bus");
            hold.prepare_slot(slot_frame(&[9; 8]));
            let count = |hold: &mut HoldDriver| {
                std::iter::from_fn(|| (hold.slot_waits() && hold.go_on()).then_some(())).count()
            };
            for rig in &mut rigs {
                assert_eq!(count(&mut rig.hold), 1, "the slot alone");
            }
            hold.start_slot(slot_frame(&[9; 8]));
            while hold.go_on() {}
            world.sleep(ms(1)).await;
            hold.release();
            while hold.go_on() {}
            world.settle().await;
            assert_eq!(rigs[0].frames(), [9, 1, 2, 3]);
            let expected = if has_stop {
                &[7, 9, 1, 2, 3][..]
            } else {
                &[9, 1, 2, 3]
            };
            assert_eq!(rigs[1].frames(), expected);
        }
    })
    .await;
}

/// On one of the buses a stop takes the place of the prepared frame. The frame goes out there too, with the same
/// identifier.
#[tokio::test(start_paused = true)]
async fn a_slot_that_lost_its_place_on_one_bus_keeps_its_identifier() {
    run(async {
        let (world, mut rigs, can) = with_slots::<2>();
        rigs[0].hold = rigs[0].hold.clone().in_pieces();
        let mut hold = &can;
        hold.hold();
        // the first count is used up
        slot(&mut hold, 6);
        while hold.go_on() {}
        world.sleep(ms(1)).await;
        hold.prepare_slot(slot_frame(&[9; 8]));
        while hold.go_on() {}
        assert!(rigs[0].stop(7));
        assert!(rigs[0].hold.go_on(), "the stop");
        hold.start_slot(slot_frame(&[9; 8]));
        while hold.go_on() {}
        world.sleep(ms(1)).await;
        hold.release();
        while hold.go_on() {}
        world.settle().await;
        for (rig, expected) in rigs.iter().zip([&[6, 7, 9][..], &[6, 9]]) {
            let frames = std::iter::from_fn(|| rig.host.try_recv());
            let frames: Vec<_> = frames
                .map(|received| (received.frame.id().raw(), received.frame.data()[0]))
                .collect();
            let values: Vec<_> = frames.iter().map(|(_, value)| *value).collect();
            assert_eq!(values, expected);
            let slot = (raw::<CanFraming>(SLOT_PRIORITY, 1), 9);
            assert_eq!(frames.last(), Some(&slot));
        }
    })
    .await;
}

/// Every bus that has the frame is told to send it before anything else is done. One where a stop took its place comes
/// after them.
#[tokio::test(start_paused = true)]
async fn a_slot_starts_first_on_the_buses_that_have_it() {
    run(async {
        for has_stop in [false, true] {
            let (world, mut rigs, can) = with_slots::<2>();
            rigs[0].hold = rigs[0].hold.clone().in_pieces();
            let mut hold = &can;
            hold.hold();
            hold.prepare_slot(slot_frame(&[9; 8]));
            while hold.go_on() {}
            if has_stop {
                assert!(rigs[0].stop(7));
            }
            let mut started = Vec::new();
            hold.start_slot_on_each(slot_frame(&[9; 8]), |bus| started.push(bus));
            assert_eq!(started, if has_stop { [1, 0] } else { [0, 1] });
            while hold.go_on() {}
            world.sleep(ms(1)).await;
            hold.release();
            while hold.go_on() {}
            world.settle().await;
            let expected = if has_stop { &[7, 9][..] } else { &[9] };
            assert_eq!(rigs[0].frames(), expected);
            assert_eq!(rigs[1].frames(), [9]);
            for bus in 0..2 {
                let slots = hold.slots(bus);
                assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
            }
        }
    })
    .await;
}

/// The interrupt of a stop comes when one bus has the request and the other one doesn't.
#[tokio::test(start_paused = true)]
async fn a_stop_between_the_starts_of_two_buses_loses_and_repeats_nothing() {
    run(async {
        let (world, rigs, can) = with_slots::<2>();
        let mut hold = &can;
        hold.hold();
        hold.prepare_slot(slot_frame(&[9; 8]));
        while hold.go_on() {}
        let mut is_sent = false;
        hold.start_slot_on_each(slot_frame(&[9; 8]), |bus| {
            if bus == 0 {
                is_sent = stop(&mut &can, 7);
            }
        });
        assert!(is_sent, "the stop");
        while hold.go_on() {}
        world.sleep(ms(1)).await;
        hold.release();
        while hold.go_on() {}
        world.settle().await;
        for (bus, rig) in rigs.iter().enumerate() {
            let mut frames = rig.frames();
            if bus == 0 {
                // the slot's frame may be on the wire already
                frames.sort_unstable();
            }
            assert_eq!(frames, [7, 9], "bus {bus}");
            let slots = hold.slots(bus);
            assert_eq!((slots.sent.get(), slots.dropped.get()), (1, 0));
        }
    })
    .await;
}

/// A sync finds no room on one bus until a slot went by, so it isn't sent there. It counts as skipped there, not as sent.
#[tokio::test(start_paused = true)]
async fn a_sync_that_a_slot_passed_is_skipped() {
    run(async {
        let (world, rigs, can) = with_slots::<2>();
        let drivers = std::array::from_fn(|bus| Driver::new(rigs[bus].node.clone()));
        let (mut tx, _rx) = can.split::<Driver, 32, 8>(drivers);
        rigs[1].node.set_connected(false);
        for n in 0..3 {
            let id = raw::<CanFraming>(Priority::NORMAL, n);
            tx.send(id, &[n; 8], None).await.unwrap();
        }
        world.sleep(us(500)).await;
        assert_eq!([0, 1].map(|bus| rigs[bus].node.waiting()), [0, 3]);
        let id = raw::<CanFraming>(SLOT_PRIORITY, 0);
        let mut sync = pin!(tx.send(id, &[8; 8], None));
        match select(sync.as_mut(), world.sleep(us(100))).await {
            Either::First(_) => panic!("there is no room on the bus that is cut"),
            Either::Second(()) => {}
        }
        let mut hold = &can;
        hold.hold();
        slot(&mut hold, 9);
        sync.await.unwrap();
        assert_eq!(can.health().map(|bus| bus.tx.skipped), [0, 1]);
        // the slot's frame goes out behind the sync, and the release drops one that still waits
        world.sleep(ms(1)).await;
        hold.release();
        rigs[1].node.set_connected(true);
        world.sleep(ms(5)).await;
        assert_eq!(rigs[0].frames(), [0, 1, 2, 8, 9]);
        assert!(!rigs[1].frames().contains(&8));
    })
    .await;
}

/// Frames for trial on a dead bus are dropped at a change to slots. The bus doesn't count as working by that.
#[tokio::test(start_paused = true)]
async fn a_dropped_trial_does_not_make_a_dead_bus_work() {
    async fn on<const BUSES: usize>() {
        let (world, rigs, can) = with_slots::<BUSES>();
        let drivers = std::array::from_fn(|bus| Driver::new(rigs[bus].node.clone()));
        let (mut tx, _rx) = can.split::<Driver, 32, 8>(drivers);
        let works = || can.health().map(|bus| bus.tx.works);
        let test = async {
            let mut frames = (0..64).map(|n| (raw::<CanFraming>(Priority::NORMAL, n), [n; 8]));
            let mut next = || frames.next().expect("fewer than 64 frames");
            rigs[0].node.set_connected(false);
            // that it is dead shows after a window
            let (id, data) = next();
            tx.send(id, &data, None).await.unwrap();
            world.sleep(ms(5)).await;
            let one_is_dead = std::array::from_fn(|bus| bus != 0);
            assert_eq!(works(), one_is_dead);
            for _ in 0..10 {
                let (id, data) = next();
                tx.send(id, &data, None).await.unwrap();
                world.sleep(ms(1)).await;
                assert!(rigs[0].node.waiting() > 0, "a frame for trial");
                let mut hold = &can;
                hold.hold();
                while hold.drop_held(|_| true) {}
                world.sleep(us(500)).await;
                hold.release();
                world.sleep(us(500)).await;
                assert_eq!(rigs[0].node.waiting(), 0);
                assert_eq!(works(), one_is_dead);
            }
            rigs[0].node.set_connected(true);
            for _ in 0..2 {
                let (id, data) = next();
                tx.send(id, &data, None).await.unwrap();
                world.sleep(ms(5)).await;
            }
            assert_eq!(works(), [true; BUSES]);
        };
        match select(can.run(), test).await {
            Either::First(never) => match never {},
            Either::Second(()) => {}
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

/// How a node stops sending on a bus that is cut.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum GivesUp {
    /// By itself, a window after another bus delivered the stop
    Alone,
    /// The firmware says so
    Told,
    Never,
}

/// One bus is cut while the others deliver the stop. It doesn't send it when it is whole again, unless every bus has to.
#[tokio::test(start_paused = true)]
async fn a_bus_that_was_down_sends_no_late_stop() {
    async fn on<const BUSES: usize>(gives_up: GivesUp) {
        let rig = StopRig::<BUSES>::new(gives_up == GivesUp::Never);
        let test = async {
            rig.connect(0, false);
            rig.stop(7);
            assert_eq!(rig.state(), StopState::Waiting);
            rig.world.sleep(ms(1)).await;
            assert_eq!(rig.state(), StopState::SomeBuses);
            if gives_up == GivesUp::Told {
                (&rig.can).drop_stop();
                assert_eq!(rig.state(), StopState::Idle);
            }
            rig.world.sleep(ms(9)).await;
            let state = match gives_up {
                GivesUp::Never => StopState::SomeBuses,
                GivesUp::Alone | GivesUp::Told => StopState::Idle,
            };
            assert_eq!(rig.state(), state, "{gives_up:?}");
            rig.connect(0, true);
            rig.world.sleep(ms(5)).await;
            assert_eq!(rig.state(), StopState::Idle);
        };
        rig.run(test).await;
        let late: &[u8] = match gives_up {
            GivesUp::Never => &[7],
            GivesUp::Alone | GivesUp::Told => &[],
        };
        assert_eq!(rig.rigs[0].frames(), late, "{gives_up:?}");
        for whole in &rig.rigs[1..] {
            assert_eq!(whole.frames(), [7]);
        }
    }
    run(async {
        for gives_up in [GivesUp::Alone, GivesUp::Told, GivesUp::Never] {
            on::<2>(gives_up).await;
            on::<3>(gives_up).await;
        }
    })
    .await;
}

/// A bus that is only slower than the others, by less than a window, still delivers the stop.
#[tokio::test(start_paused = true)]
async fn a_slower_bus_still_delivers_the_stop() {
    run(async {
        let rig = StopRig::<2>::new(false);
        let test = async {
            rig.connect(0, false);
            rig.stop(7);
            rig.world.sleep(us(1500)).await;
            rig.connect(0, true);
            rig.world.sleep(ms(5)).await;
        };
        rig.run(test).await;
        assert_eq!(rig.rigs[0].frames(), [7]);
        assert_eq!(rig.rigs[1].frames(), [7]);
    })
    .await;
}

/// No bus delivers the stop for a long time. It is kept, and goes out on the first one that works again, not on the next.
#[tokio::test(start_paused = true)]
async fn a_stop_that_no_bus_delivered_is_kept() {
    async fn on<const BUSES: usize>() {
        let rig = StopRig::<BUSES>::new(false);
        let test = async {
            for bus in 0..BUSES {
                rig.connect(bus, false);
            }
            rig.stop(7);
            rig.world.sleep(ms(500)).await;
            assert_eq!(rig.state(), StopState::Waiting);
            for bus in 0..BUSES {
                rig.connect(bus, true);
                rig.world.sleep(ms(10)).await;
                assert_eq!(rig.state(), StopState::Idle);
            }
        };
        rig.run(test).await;
        for (bus, rig) in rig.rigs.iter().enumerate() {
            let heard: &[u8] = if bus == 0 { &[7] } else { &[] };
            assert_eq!(rig.frames(), heard, "bus {bus}");
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

/// The first stop was delivered on one bus, the second one on none. Only the first is given up on the other bus.
#[tokio::test(start_paused = true)]
async fn a_later_stop_is_not_given_up_with_an_earlier_one() {
    run(async {
        let rig = StopRig::<2>::new(false);
        let test = async {
            rig.connect(0, false);
            rig.stop(7);
            rig.world.sleep(ms(1)).await;
            rig.connect(1, false);
            rig.stop(8);
            rig.world.sleep(ms(20)).await;
            assert_eq!(rig.state(), StopState::Waiting);
            rig.connect(0, true);
            rig.connect(1, true);
            rig.world.sleep(ms(5)).await;
            assert_eq!(rig.state(), StopState::Idle);
        };
        rig.run(test).await;
        assert_eq!(rig.rigs[0].frames(), [8]);
        assert_eq!(rig.rigs[1].frames(), [7, 8]);
    })
    .await;
}

/// Two stops soon after each other are delivered while one bus is cut. That one gives up each a window after its own
/// delivery. It would otherwise send the second one so late that a receiver takes it for a new stop.
#[tokio::test(start_paused = true)]
async fn each_stop_is_given_up_after_a_window_of_its_own() {
    async fn on<const BUSES: usize>(second_after: Duration) {
        let rig = StopRig::<BUSES>::new(false);
        let test = async {
            rig.connect(0, false);
            rig.stop(7);
            rig.world.sleep(second_after).await;
            rig.stop(8);
            // its frame, the look that finds it delivered, a window, and the look after that: one each quarter of a window
            rig.world.sleep(us(3300)).await;
            rig.connect(0, true);
            rig.world.sleep(ms(5)).await;
            assert_eq!(rig.state(), StopState::Idle);
        };
        rig.run(test).await;
        assert_eq!(rig.rigs[0].frames(), [0; 0], "{second_after:?}");
        for whole in &rig.rigs[1..] {
            assert_eq!(whole.frames(), [7, 8]);
        }
    }
    run(async {
        for second_after in [us(600), us(900), us(1200)] {
            on::<2>(second_after).await;
            on::<3>(second_after).await;
        }
    })
    .await;
}

/// One bus delivers a stop, and is cut before the firmware sends the same one again. No bus delivered that one, so the
/// other bus keeps it past the window of the first, and sends it with its own count: a receiver takes it for a new one.
#[tokio::test(start_paused = true)]
async fn the_same_stop_again_is_not_given_up_with_the_first() {
    async fn on<const BUSES: usize>(earlier: u8, again_after: Duration) {
        let rig = StopRig::<BUSES>::new(false);
        let test = async {
            for bus in 1..BUSES {
                rig.connect(bus, bus == 1);
            }
            rig.connect(0, false);
            for number in 0..earlier {
                rig.stop(20 + number);
                rig.world.sleep(us(300)).await;
            }
            rig.stop(7);
            rig.world.sleep(again_after).await;
            rig.connect(1, false);
            assert_eq!(rig.state(), StopState::SomeBuses);
            rig.stop(7);
            assert_eq!(rig.state(), StopState::Waiting);
            // no bus delivered it: as often as the firmware likes, it is still the same one
            rig.world.sleep(us(100)).await;
            rig.stop(7);
            rig.world.sleep(ms(100)).await;
            assert_eq!(rig.state(), StopState::Waiting);
            rig.connect(0, true);
            rig.world.sleep(ms(5)).await;
            assert_eq!(rig.state(), StopState::Idle);
        };
        rig.run(test).await;
        let received = rig.rigs[0].host.try_recv().unwrap();
        let id = CanId::from_raw(received.frame.id().raw()).unwrap();
        assert_eq!((id.count, received.frame.data()[0]), (earlier + 1, 7));
        assert!(rig.rigs[0].host.try_recv().is_none());
        let first: Vec<u8> = (20..20 + earlier).chain([7]).collect();
        assert_eq!(rig.rigs[1].frames(), first);
    }
    run(async {
        for earlier in [0, 1] {
            // before the first look at the queues, and after it
            for again_after in [us(200), us(600), us(1800)] {
                on::<2>(earlier, again_after).await;
                on::<3>(earlier, again_after).await;
            }
        }
    })
    .await;
}
