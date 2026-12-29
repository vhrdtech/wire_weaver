//! The maximum age of a published value (TR-54), against the simulated controller. A value that waits through a fault is
//! dropped, and every other frame still goes out.

use std::future::Future;
use std::time::Duration;

use embassy_futures::select::{Either, select};
use tokio::task::{JoinHandle, spawn_local};
use wire_weaver::Priority;
use ww_can_sim::{
    BitRate, Bus, BusConfig, Crystal, Driver, Fault, Field, HoldDriver, Node, NodeConfig,
};
use ww_device::can::age::MaxAge;
use ww_device::can::hold::{CanHold, CanStop, SLOT_PRIORITY, TxFrame};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::RedundantCan;
use ww_device::can::{CanQueue, CanTx};
use ww_framer::can::CanHeadBits;
use ww_link::can::{ALL, CanNodeId, CanReceiver, Heard};
use ww_link::{CanFraming, CanId};

use crate::station::{WINDOW, World, ms, run, us};

const NODE: u8 = 1;
const RIVAL: u8 = 2;
const HOST: u8 = 63;
/// The publish period of the values.
const PERIOD: Duration = Duration::from_millis(10);

type Aged = HoldDriver<false, MaxAge<Crystal>>;

/// What a frame is to the driver.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Is {
    Value,
    /// A request, an answer or a part of a split message
    Other,
}
use Is::{Other, Value};

fn raw(source: u8, priority: Priority, count: u8) -> u32 {
    let id = CanId {
        priority,
        head: CanHeadBits::default(),
        packed: false,
        destination: ALL,
        source,
        count: count % 64,
    };
    id.to_raw()
}

/// A node that drops old values, and a host that keeps all frames of its bus.
struct Rig {
    bus: Bus,
    node: Node,
    hold: Aged,
    host: Node,
    interrupt: JoinHandle<()>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.interrupt.abort();
    }
}

impl Rig {
    fn new(limit: Duration) -> Self {
        let bus = Bus::new(BusConfig::classic(BitRate::M1));
        Self::on(&bus, limit, HoldDriver::new)
    }

    fn on(bus: &Bus, limit: Duration, hold: impl Fn(Driver) -> HoldDriver) -> Self {
        let node = bus.attach(NodeConfig::default());
        let crystal = Crystal::new(bus, ms(7), 0);
        let hold = hold(Driver::new(node.clone()).with_crystal(crystal)).with_max_age(limit);
        let host = bus.attach(NodeConfig {
            rx_fifo_len: 100_000,
            ..NodeConfig::default()
        });
        let interrupt = spawn_local(hold.clone().run());
        Rig {
            bus: bus.clone(),
            node,
            hold,
            host,
            interrupt,
        }
    }

    /// Queues frames without waiting, numbered from 0 on.
    fn queue(&mut self, frames: &[Is]) {
        for (n, is) in (0..).zip(frames) {
            self.hold.next_is_value(*is == Value);
            let id = raw(NODE, Priority::NORMAL, n);
            assert!(self.hold.try_send(id, &[n; 8], None).unwrap());
        }
    }

    /// Cuts the node off for `time`.
    async fn cut(&self, time: Duration) {
        self.node.set_connected(false);
        self.bus.sleep(time).await;
        self.node.set_connected(true);
        self.bus.sleep(ms(10)).await;
    }

    /// The first bytes of the frames the host got from the node, without repeats.
    fn heard(&self) -> Vec<u8> {
        let host = CanNodeId::new(HOST).unwrap();
        let mut link = CanReceiver::<64, 3, CanFraming>::new(host);
        std::iter::from_fn(|| self.host.try_recv())
            .filter(|received| {
                let (id, len) = (received.frame.id().raw(), received.frame.data().len());
                let delivery = link.receive(id, true, len, Heard::Unknown);
                delivery.is_some_and(|delivery| delivery.sender.source.get() == NODE)
            })
            .map(|received| received.frame.data()[0])
            .collect()
    }
}

/// Keeps the bus busy for `time` with frames that go before those of the node.
async fn keep_busy(bus: &Bus, time: Duration) {
    let mut rival = Driver::new(bus.attach(NodeConfig::default()));
    let until = bus.now() + time;
    let mut count = 0;
    while bus.now() < until {
        let id = raw(RIVAL, Priority::URGENT, count);
        CanTx::send(&mut rival, id, &[0xEE; 8], None).await.unwrap();
        count = (count + 1) % 64;
    }
    // the last ones are still in its queue
    bus.sleep(ms(1)).await;
}

/// The node is off the bus or cut for longer than a period. Only the values are missing afterwards.
#[tokio::test(start_paused = true)]
async fn a_value_that_waits_through_a_fault_is_not_sent_late() {
    run(async {
        for is_bus_off in [true, false] {
            let mut rig = Rig::new(PERIOD);
            rig.queue(&[Other, Value, Other]);
            if is_bus_off {
                rig.node.force_bus_off();
            }
            rig.cut(ms(50)).await;
            assert_eq!(rig.heard(), [0, 2], "bus-off: {is_bus_off}");
            assert_eq!(rig.hold.values_dropped(), 1);
            assert_eq!(rig.hold.state().waiting, 0);
        }
    })
    .await;
}

/// A fault that ends before the period is over costs no value.
#[tokio::test(start_paused = true)]
async fn a_value_is_sent_after_a_short_fault() {
    run(async {
        let mut rig = Rig::new(PERIOD);
        rig.queue(&[Other, Value, Value]);
        rig.cut(ms(9)).await;
        assert_eq!(rig.heard(), [0, 1, 2]);
        assert_eq!(rig.hold.values_dropped(), 0);
    })
    .await;
}

/// Other nodes keep the bus busy: the same as with a fault.
#[tokio::test(start_paused = true)]
async fn a_value_that_waits_for_a_busy_bus_is_not_sent_late() {
    run(async {
        for (busy, heard, dropped) in [(ms(30), &[1, 2][..], 1), (ms(5), &[0, 1, 2][..], 0)] {
            let mut rig = Rig::new(PERIOD);
            let bus = rig.bus.clone();
            let busy = spawn_local(async move { keep_busy(&bus, busy).await });
            rig.bus.sleep(us(50)).await;
            rig.queue(&[Value, Other, Other]);
            busy.await.unwrap();
            rig.bus.sleep(ms(5)).await;
            assert_eq!(rig.heard(), heard);
            assert_eq!(rig.hold.values_dropped(), dropped);
        }
    })
    .await;
}

/// The firmware sets another limit than the period, for all values.
#[tokio::test(start_paused = true)]
async fn the_limit_is_a_setting() {
    run(async {
        for (limit, heard) in [(ms(40), &[0, 1][..]), (ms(20), &[1][..])] {
            let mut rig = Rig::new(limit);
            rig.queue(&[Value, Other]);
            rig.cut(ms(30)).await;
            assert_eq!(rig.heard(), heard, "{limit:?}");
        }
    })
    .await;
}

/// The time a hold keeps a value doesn't count. The time after the release does.
#[tokio::test(start_paused = true)]
async fn the_time_of_a_hold_does_not_count() {
    run(async {
        for (cut, dropped) in [(ms(0), 0), (ms(5), 0), (ms(9), 2)] {
            let mut rig = Rig::new(PERIOD);
            rig.node.set_connected(false);
            rig.queue(&[Value, Other, Value]);
            rig.bus.sleep(ms(3)).await;
            rig.hold.hold();
            rig.bus.sleep(ms(50)).await;
            rig.hold.release();
            // 3 ms and these count
            rig.cut(cut).await;
            let heard: &[u8] = if dropped == 0 { &[0, 1, 2] } else { &[1] };
            assert_eq!(rig.heard(), heard, "{cut:?}");
            assert_eq!(rig.hold.values_dropped(), dropped);
        }
    })
    .await;
}

/// A value gets too old while its frame is on the wire. It counts as sent when the attempt gets through, and as dropped
/// when it fails: it isn't repeated then.
#[tokio::test(start_paused = true)]
async fn the_end_of_an_attempt_decides_about_a_value() {
    run(async {
        for is_damaged in [false, true] {
            let mut rig = Rig::new(us(50));
            let mut is_first = true;
            rig.bus.set_faults(move |_| {
                let is_hit = std::mem::take(&mut is_first) && is_damaged;
                is_hit.then_some(Fault::Error(Field::Eof))
            });
            rig.queue(&[Value, Other]);
            rig.bus.sleep(us(70)).await;
            assert_eq!(rig.hold.values_dropped(), 0, "nobody knows yet");
            rig.bus.sleep(ms(5)).await;
            let heard: &[u8] = if is_damaged { &[1] } else { &[0, 1] };
            assert_eq!(rig.heard(), heard);
            assert_eq!(rig.hold.values_dropped(), u32::from(is_damaged));
        }
    })
    .await;
}

/// The queue is full, so the value waits outside of it. Its sender goes on when it is too old.
#[tokio::test(start_paused = true)]
async fn a_value_that_finds_no_room_is_dropped() {
    run(async {
        let mut rig = Rig::new(PERIOD);
        rig.node.set_connected(false);
        rig.queue(&[Other, Other, Other]);
        let started = rig.bus.now();
        let mut sink = rig.hold.clone();
        let id = raw(NODE, Priority::NORMAL, 3);
        sink.send_frame(id, &[3; 8], None, true).await.unwrap();
        let took = rig.bus.now() - started;
        assert!(took >= PERIOD && took < PERIOD + ms(1), "{took:?}");
        assert_eq!(rig.hold.values_dropped(), 1);
        rig.cut(ms(1)).await;
        assert_eq!(rig.heard(), [0, 1, 2]);
    })
    .await;
}

/// The server knows when a value was measured: the time before the driver got it counts, for that value alone.
#[tokio::test(start_paused = true)]
async fn the_age_a_value_has_already_counts() {
    run(async {
        let mut rig = Rig::new(PERIOD);
        rig.hold.set_age(ms(6));
        rig.queue(&[Other, Value, Value]);
        rig.cut(ms(5)).await;
        assert_eq!(rig.heard(), [0, 2]);
        assert_eq!(rig.hold.values_dropped(), 1);
    })
    .await;
}

/// A value that is too old when the driver gets it isn't sent at all, also on a free bus.
#[tokio::test(start_paused = true)]
async fn a_value_that_comes_too_old_is_not_queued() {
    run(async {
        for (age, heard) in [
            (ms(9), &[0, 1][..]),
            (PERIOD, &[1][..]),
            (ms(500), &[1][..]),
        ] {
            let rig = Rig::new(PERIOD);
            let mut sink = rig.hold.clone();
            sink.set_age(age);
            for n in 0..2 {
                let id = raw(NODE, Priority::NORMAL, n);
                sink.send_frame(id, &[n; 8], None, true).await.unwrap();
            }
            rig.bus.sleep(ms(1)).await;
            assert_eq!(rig.heard(), heard, "{age:?}");
            assert_eq!(rig.hold.values_dropped(), 2 - heard.len() as u32);
        }
    })
    .await;
}

/// The node is cut off already when a value is queued, so nothing happens on its bus that could end the wait.
#[tokio::test(start_paused = true)]
async fn a_value_queued_on_a_dead_bus_is_dropped_on_time() {
    run(async {
        for cut_before in [ms(1), ms(5), ms(50)] {
            let mut rig = Rig::new(PERIOD);
            rig.node.set_connected(false);
            rig.queue(&[Other]);
            rig.bus.sleep(cut_before).await;
            rig.queue(&[Value]);
            rig.bus.sleep(PERIOD - us(1)).await;
            assert_eq!(rig.hold.values_dropped(), 0, "{cut_before:?}");
            rig.bus.sleep(ms(1)).await;
            assert_eq!(rig.hold.values_dropped(), 1, "{cut_before:?}");
        }
    })
    .await;
}

/// A value that got too old before it was queued counts as those that were dropped from the queue do: between a frame that
/// waits and a later one.
#[tokio::test(start_paused = true)]
async fn a_value_dropped_before_the_queue_counts_in_its_place() {
    run(async {
        let mut rig = Rig::new(PERIOD);
        rig.node.set_connected(false);
        rig.queue(&[Other]);
        assert!(!rig.hold.has_only_dropped());
        rig.hold.set_age(PERIOD);
        rig.hold.next_is_value(true);
        let id = raw(NODE, Priority::NORMAL, 1);
        assert!(!rig.hold.try_send(id, &[1; 8], None).unwrap());
        assert!(rig.hold.drop_if_old());
        rig.queue(&[Other]);
        assert_eq!((rig.node.waiting(), rig.hold.state().waiting), (2, 3));
        rig.cut(ms(1)).await;
        assert_eq!(rig.hold.state().waiting, 0);
        assert!(!rig.hold.has_only_dropped());
    })
    .await;
}

/// A sync, a slot and a stop have no limit, even when the last frame before them was a value.
#[tokio::test(start_paused = true)]
async fn a_sync_and_a_stop_have_no_limit() {
    run(async {
        let mut rig = Rig::new(PERIOD);
        rig.node.set_connected(false);
        rig.queue(&[Value]);
        rig.hold.next_is_value(true);
        let sync = raw(NODE, SLOT_PRIORITY, 0);
        assert!(rig.hold.try_send(sync, &[8; 8], None).unwrap());
        let stop = raw(NODE, Priority::HIGHEST, 0);
        assert!(rig.hold.send_stop(TxFrame {
            id: stop,
            data: &[9; 8],
            mark: None,
        }));
        rig.cut(ms(100)).await;
        assert_eq!(rig.heard(), [9, 8]);
        assert_eq!(rig.hold.values_dropped(), 1);
    })
    .await;
}

/// A dropped value was not sent: it counts as waiting until a later frame went out.
#[tokio::test(start_paused = true)]
async fn a_dropped_value_does_not_look_sent() {
    run(async {
        let mut rig = Rig::new(PERIOD);
        rig.node.set_connected(false);
        rig.queue(&[Value, Value]);
        rig.bus.sleep(ms(20)).await;
        assert_eq!(rig.hold.values_dropped(), 2);
        assert_eq!((rig.node.waiting(), rig.hold.state().waiting), (0, 2));
        rig.queue(&[Other]);
        assert_eq!(rig.hold.state().waiting, 3);
        rig.cut(ms(1)).await;
        assert_eq!(rig.hold.state().waiting, 0);
        assert_eq!(rig.heard(), [0]);
    })
    .await;
}

/// A node on several buses, each of which drops old values by itself.
struct Buses<const BUSES: usize> {
    world: World,
    rigs: Vec<Rig>,
    can: RedundantCan<NoopRawMutex, Aged, Crystal, BUSES>,
}

impl<const BUSES: usize> Buses<BUSES> {
    fn new(limit: Duration) -> Self {
        let world = World::classic(BUSES);
        let on = |bus: &Bus| Rig::on(bus, limit, HoldDriver::one_of);
        let rigs: Vec<_> = world.buses.iter().map(on).collect();
        let drivers = std::array::from_fn(|bus| rigs[bus].hold.clone());
        let crystal = Crystal::new(&world.buses[0], ms(7), 0);
        Buses {
            can: RedundantCan::new(drivers, crystal, WINDOW),
            world,
            rigs,
        }
    }

    /// Runs `test` beside the task that looks at the buses.
    async fn run(&self, test: impl Future<Output = ()>) {
        match select(self.can.run(), test).await {
            Either::First(never) => match never {},
            Either::Second(()) => {}
        }
    }

    fn connect_all(&self, is_connected: bool) {
        for rig in &self.rigs {
            rig.node.set_connected(is_connected);
        }
    }
}

/// All buses are cut for longer than a period. No bus sends the value afterwards, and each sends the rest.
#[tokio::test(start_paused = true)]
async fn no_bus_sends_an_old_value() {
    async fn on<const BUSES: usize>() {
        let buses = Buses::<BUSES>::new(PERIOD);
        let (mut tx, _rx) = buses.can.split::<Driver, 32, 8>(std::array::from_fn(|bus| {
            Driver::new(buses.rigs[bus].node.clone())
        }));
        let test = async {
            buses.connect_all(false);
            for (n, is) in (0..).zip([Other, Value, Other]) {
                let id = raw(NODE, Priority::NORMAL, n);
                let sent = tx.send_frame(id, &[n; 8], None, is == Value).await;
                sent.unwrap();
            }
            buses.world.sleep(ms(30)).await;
            buses.connect_all(true);
            buses.world.sleep(ms(10)).await;
        };
        buses.run(test).await;
        for rig in &buses.rigs {
            assert_eq!(rig.heard(), [0, 2]);
            assert_eq!(rig.hold.values_dropped(), 1);
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

/// One bus is cut and its values are dropped there within less than a window. That doesn't make it look like a bus that
/// works: the others lose nothing, and it gets the frames again once it is whole.
#[tokio::test(start_paused = true)]
async fn a_bus_that_drops_values_does_not_look_like_one_that_works() {
    async fn on<const BUSES: usize>() {
        let buses = Buses::<BUSES>::new(ms(1));
        let (mut tx, _rx) = buses.can.split::<Driver, 32, 8>(std::array::from_fn(|bus| {
            Driver::new(buses.rigs[bus].node.clone())
        }));
        let test = async {
            buses.rigs[0].node.set_connected(false);
            for n in 0..20 {
                if n == 10 {
                    assert!(!buses.can.health()[0].tx.works);
                    buses.rigs[0].node.set_connected(true);
                }
                let id = raw(NODE, Priority::NORMAL, n);
                let is_value = n % 2 == 0;
                tx.send_frame(id, &[n; 8], None, is_value).await.unwrap();
                buses.world.sleep(ms(5)).await;
            }
            assert!(buses.can.health().iter().all(|bus| bus.tx.works));
        };
        buses.run(test).await;
        let all: Vec<u8> = (0..20).collect();
        for rig in &buses.rigs[1..] {
            assert_eq!(rig.heard(), all);
        }
        let late = buses.rigs[0].heard();
        assert!(late.iter().all(|n| *n >= 10), "{late:?}");
        assert!(late.ends_with(&all[15..]), "{late:?}");
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

/// What a node sends while all its buses are cut, and what goes out afterwards.
struct Outage {
    /// Frames sent while no bus works, numbered from 0 on
    during: &'static [Is],
    /// Those of them that time out, as no queue has room
    fails: &'static [u8],
    /// Those of them that go out in the end
    kept: &'static [u8],
}

/// Values get too old on all buses at once: in the controllers, and one before it was queued anywhere. Neither keeps the
/// next frame waiting, and no other frame is lost with them.
#[tokio::test(start_paused = true)]
async fn values_too_old_on_all_buses_hold_nothing_up() {
    const OUTAGES: [Outage; 5] = [
        // three fill the controllers, the fourth one is never queued
        Outage {
            during: &[Value; 4],
            fails: &[],
            kept: &[],
        },
        Outage {
            during: &[Value; 9],
            fails: &[],
            kept: &[],
        },
        // the buses are still cut when the others are queued, for longer than the send timeout
        Outage {
            during: &[Value, Value, Value, Value, Other, Other, Other],
            fails: &[],
            kept: &[4, 5, 6],
        },
        // frames that wait before the values and after them
        Outage {
            during: &[Other, Value, Value, Value, Other, Other],
            fails: &[],
            kept: &[0, 4, 5],
        },
        // the send timeout gave up all frames before, so each bus gets one frame for trial: a value
        Outage {
            during: &[Other, Other, Other, Other, Value, Value],
            fails: &[3],
            kept: &[],
        },
    ];
    async fn on<const BUSES: usize>(outage: &Outage, next: Is) {
        let buses = Buses::<BUSES>::new(PERIOD);
        let (mut tx, _rx) = buses.can.split::<Driver, 32, 8>(std::array::from_fn(|bus| {
            Driver::new(buses.rigs[bus].node.clone())
        }));
        let Outage { during, .. } = *outage;
        let test = async {
            buses.connect_all(false);
            for (n, is) in (0..).zip(during) {
                let id = raw(NODE, Priority::NORMAL, n);
                let sent = tx.send_frame(id, &[n; 8], None, *is == Value).await;
                assert_eq!(sent.is_err(), outage.fails.contains(&n), "{during:?}, {n}");
            }
            buses.world.sleep(ms(150)).await;
            buses.connect_all(true);
            // the frames that waited
            buses.world.sleep(ms(1)).await;
            for (n, is) in [(20, next), (21, Value), (22, Other)] {
                let before = buses.world.buses[0].now();
                let id = raw(NODE, Priority::NORMAL, n);
                let sent = tx.send_frame(id, &[n; 8], None, is == Value).await;
                sent.unwrap();
                let waited = buses.world.buses[0].now() - before;
                assert!(waited < ms(1), "{during:?}, {n}: {waited:?}");
                buses.world.sleep(ms(1)).await;
            }
            assert!(buses.can.health().iter().all(|bus| bus.tx.works));
        };
        buses.run(test).await;
        let after: Vec<u8> = outage.kept.iter().copied().chain(20..23).collect();
        for rig in &buses.rigs {
            assert_eq!(rig.heard(), after, "{during:?}, then {next:?}");
        }
    }
    run(async {
        for outage in &OUTAGES {
            for next in [Value, Other] {
                on::<2>(outage, next).await;
                on::<3>(outage, next).await;
            }
        }
    })
    .await;
}

/// A bus whose frame for trial was a value that got too old is not taken for one that works.
#[tokio::test(start_paused = true)]
async fn a_dropped_trial_is_none() {
    run(async {
        let buses = Buses::<2>::new(ms(1));
        let (mut tx, _rx) = buses.can.split::<Driver, 32, 8>(std::array::from_fn(|bus| {
            Driver::new(buses.rigs[bus].node.clone())
        }));
        let test = async {
            buses.rigs[0].node.set_connected(false);
            for n in 0..40 {
                let id = raw(NODE, Priority::NORMAL, n);
                // the first one shows that the bus is cut, the values after it are for trial
                let is_value = n > 0;
                tx.send_frame(id, &[n; 8], None, is_value).await.unwrap();
                assert_eq!(buses.can.health()[0].tx.works, n == 0, "{n}");
                // longer than a window at first, and then shorter: only the drop tells of the trial
                let pause = if is_value { us(1500) } else { us(2600) };
                buses.world.sleep(pause).await;
                let [cut, whole] = buses.can.health();
                assert!(whole.tx.works && !cut.tx.works, "{n}");
            }
        };
        buses.run(test).await;
        let all: Vec<u8> = (0..40).collect();
        assert_eq!(buses.rigs[1].heard(), all);
    })
    .await;
}
