//! A stop of a node on several buses gets to one bus after the other (TR-53). What an interrupt does in between finds it on
//! some of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use embassy_futures::select::{Either, select};
use tokio::task::{JoinHandle, spawn_local};
use wire_weaver::Priority;
use wire_weaver::lifecycle::Instant;
use ww_can_sim::{Crystal, Driver, HoldDriver, Node, NodeConfig};
use ww_device::Clock;
use ww_device::can::hold::{CanStop, StopState, TxFrame};
use ww_device::can::mutex::NoopRawMutex;
use ww_device::can::redundant::{RedundantCan, Slots};
use ww_framer::can::CanHeadBits;
use ww_link::CanId;
use ww_link::can::ALL;

use crate::station::{WINDOW, World, ms, run};

/// Comes when the clock was read as often as the number says. A stop reads it before each bus that is to get it.
type Interrupt = Rc<RefCell<Option<(usize, Box<dyn FnOnce()>)>>>;

/// The clock of a node with an interrupt.
struct Interrupted {
    crystal: Crystal,
    interrupt: Interrupt,
}

impl Clock for Interrupted {
    fn now(&self) -> Instant {
        let mut waits = self.interrupt.borrow_mut();
        let is_due = waits.as_ref().is_some_and(|(reads, _)| *reads == 0);
        let due = if is_due { waits.take() } else { None };
        if let Some((reads, _)) = &mut *waits {
            *reads -= 1;
        }
        drop(waits);
        if let Some((_, interrupt)) = due {
            interrupt();
        }
        self.crystal.now()
    }

    async fn wait_until(&self, at: Instant) {
        self.crystal.wait_until(at).await;
    }
}

type Can<const BUSES: usize> =
    RedundantCan<NoopRawMutex, HoldDriver, Interrupted, BUSES, (), Slots>;

/// Sends the stop `number`, whether every bus has it.
fn stop<const BUSES: usize>(mut can: &Can<BUSES>, number: u8) -> bool {
    let id = CanId {
        priority: Priority::HIGHEST,
        head: CanHeadBits::default(),
        packed: true,
        destination: ALL,
        source: 1,
        count: 0,
    };
    can.send_stop(TxFrame {
        id: id.to_raw(),
        data: &[number; 8],
        mark: None,
    })
}

/// A node on several buses, a host on each.
struct Rig<const BUSES: usize> {
    world: World,
    nodes: Vec<Node>,
    hosts: Vec<Node>,
    can: Rc<Can<BUSES>>,
    interrupt: Interrupt,
    tasks: Vec<JoinHandle<()>>,
}

impl<const BUSES: usize> Drop for Rig<BUSES> {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

impl<const BUSES: usize> Rig<BUSES> {
    fn new() -> Self {
        let world = World::classic(BUSES);
        let attach = |config: NodeConfig| -> Vec<_> {
            let buses = world.buses.iter();
            buses.map(|bus| bus.attach(config.clone())).collect()
        };
        let nodes = attach(NodeConfig::default());
        // a host reads after the last one
        let hosts = attach(NodeConfig {
            rx_fifo_len: 100,
            ..NodeConfig::default()
        });
        let drivers: [_; BUSES] =
            std::array::from_fn(|bus| HoldDriver::one_of(Driver::new(nodes[bus].clone())));
        let tasks = drivers
            .iter()
            .map(|driver| spawn_local(driver.clone().run()));
        let tasks = tasks.collect();
        let interrupt = Interrupt::default();
        let clock = Interrupted {
            crystal: Crystal::new(&world.buses[0], ms(7), 0),
            interrupt: interrupt.clone(),
        };
        let can = RedundantCan::new(drivers, clock, WINDOW).with_slots();
        Rig {
            can: Rc::new(can),
            world,
            nodes,
            hosts,
            interrupt,
            tasks,
        }
    }

    fn connect(&self, bus: usize, is_connected: bool) {
        self.nodes[bus].set_connected(is_connected);
    }

    fn connect_all(&self, is_connected: bool) {
        (0..BUSES).for_each(|bus| self.connect(bus, is_connected));
    }

    /// Sends the stop `number`, whether every bus has it. `interrupt` comes before the bus `at` gets it.
    fn stop_with(
        &self,
        number: u8,
        at: usize,
        interrupt: impl FnOnce(&Can<BUSES>) + 'static,
    ) -> bool {
        let can = self.can.clone();
        *self.interrupt.borrow_mut() = Some((at, Box::new(move || interrupt(&can))));
        let is_sent = stop(&self.can, number);
        assert!(self.interrupt.borrow().is_none(), "the interrupt came");
        is_sent
    }

    fn state(&self) -> StopState {
        (&*self.can).stop()
    }

    /// Runs `test` beside the task that looks at the buses.
    async fn run(&self, test: impl Future<Output = ()>) {
        match select(self.can.run(), test).await {
            Either::First(never) => match never {},
            Either::Second(()) => {}
        }
    }

    /// The count and the number of each stop on `bus`.
    fn heard(&self, bus: usize) -> Vec<(u8, u8)> {
        let received = std::iter::from_fn(|| self.hosts[bus].try_recv());
        let stops = received.map(|received| {
            let id = CanId::from_raw(received.frame.id().raw()).unwrap();
            (id.count, received.frame.data()[0])
        });
        stops.collect()
    }
}

/// The stop of the interrupt has the later count, so it comes second on every bus.
#[tokio::test(start_paused = true)]
async fn a_stop_between_two_buses_follows_the_one_it_interrupts() {
    async fn on<const BUSES: usize>() {
        for at in 0..BUSES {
            let rig = Rig::<BUSES>::new();
            let test = async {
                let seen = Rc::new(Cell::new(None));
                let sees = seen.clone();
                let is_sent = rig.stop_with(7, at, move |mut can| {
                    let state = can.stop();
                    sees.set(Some((state, stop(can, 8))));
                });
                assert!(is_sent, "{at}");
                assert_eq!(seen.get(), Some((StopState::Waiting, true)), "{at}");
                rig.world.settle().await;
                assert_eq!(rig.state(), StopState::Idle);
            };
            rig.run(test).await;
            for bus in 0..BUSES {
                assert_eq!(rig.heard(bus), [(0, 7), (1, 8)], "{at}, bus {bus}");
            }
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_same_stop_between_two_buses_is_sent_once() {
    async fn on<const BUSES: usize>() {
        for at in 0..BUSES {
            let rig = Rig::<BUSES>::new();
            let test = async {
                assert!(rig.stop_with(7, at, |can| assert!(stop(can, 7))), "{at}");
                rig.world.settle().await;
            };
            rig.run(test).await;
            for bus in 0..BUSES {
                assert_eq!(rig.heard(bus), [(0, 7)], "{at}, bus {bus}");
            }
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

/// Bus 1 delivered the stop, the others still have it. The same one is a new one then, also for an interrupt that gets it
/// to the buses first: none keeps the old one, which would be given up.
#[tokio::test(start_paused = true)]
async fn the_same_stop_after_a_delivered_one_is_new_on_every_bus() {
    async fn on<const BUSES: usize>() {
        for at in 0..BUSES {
            let rig = Rig::<BUSES>::new();
            let test = async {
                rig.connect_all(false);
                rig.connect(1, true);
                assert!(stop(&rig.can, 7));
                rig.world.sleep(ms(1)).await;
                assert_eq!(rig.state(), StopState::SomeBuses);
                rig.connect(1, false);
                assert!(rig.stop_with(7, at, |can| assert!(stop(can, 7))), "{at}");
                rig.world.sleep(ms(100)).await;
                assert_eq!(rig.state(), StopState::Waiting, "{at}");
                rig.connect(0, true);
                rig.world.settle().await;
                assert_eq!(rig.state(), StopState::Idle);
            };
            rig.run(test).await;
            assert_eq!(rig.heard(1), [(0, 7)], "{at}");
            assert_eq!(rig.heard(0), [(1, 7)], "{at}");
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

/// It is given up on the buses that don't have it yet, too.
#[tokio::test(start_paused = true)]
async fn a_stop_dropped_between_two_buses_goes_out_on_none() {
    async fn on<const BUSES: usize>() {
        for at in 0..BUSES {
            let rig = Rig::<BUSES>::new();
            let test = async {
                rig.connect_all(false);
                rig.stop_with(7, at, |mut can| can.drop_stop());
                assert_eq!(rig.state(), StopState::Idle, "{at}");
                rig.connect_all(true);
                rig.world.settle().await;
                assert!((0..BUSES).all(|bus| rig.heard(bus).is_empty()), "{at}");
                assert!(stop(&rig.can, 7), "a new one");
                rig.world.settle().await;
            };
            rig.run(test).await;
            for bus in 0..BUSES {
                assert_eq!(rig.heard(bus), [(1, 7)], "{at}, bus {bus}");
            }
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}

/// The interrupt gets the refused stop to the buses itself, and then one that they have. Both calls get their own answer.
#[tokio::test(start_paused = true)]
async fn a_refused_stop_is_told_also_when_another_one_comes_in_between() {
    async fn on<const BUSES: usize>() {
        for at in 0..BUSES {
            let rig = Rig::<BUSES>::new();
            let test = async {
                rig.connect_all(false);
                let refused = (0..32).find(|number| !stop(&rig.can, *number));
                let refused = refused.expect("the memory is full");
                assert!(refused > 0, "the first one finds room");
                assert!(
                    !rig.stop_with(refused, at, |can| assert!(stop(can, 0))),
                    "{at}"
                );
                rig.connect_all(true);
                rig.world.settle().await;
                let kept: Vec<_> = (0..refused).map(|number| (number, number)).collect();
                for bus in 0..BUSES {
                    assert_eq!(rig.heard(bus), kept, "{at}, bus {bus}");
                }
            };
            rig.run(test).await;
        }
    }
    run(async {
        on::<2>().await;
        on::<3>().await;
    })
    .await;
}
