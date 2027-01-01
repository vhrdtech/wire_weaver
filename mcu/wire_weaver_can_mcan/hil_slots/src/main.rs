//! Measures when the slots of a schedule go out on the one or two CAN buses of two boards, how long a stop takes to its
//! function, and what becomes of the ordinary frames meanwhile. See the README beside it.
#![no_std]
#![no_main]

mod board;
mod costs;
mod crash;
mod cycles;
mod driver;
mod latency;
mod load;
mod masked;
mod node;
#[cfg(feature = "b135b")]
mod relay;
mod report;
mod slot_dma;
mod slots;
mod stats;
mod stops;
mod trace;
mod watch;

use embassy_executor::{InterruptExecutor, Spawner};
use embassy_futures::yield_now;
use embassy_stm32::interrupt;
use embassy_stm32::interrupt::{InterruptExt, Priority};
use embassy_stm32::pac::Interrupt;
use embassy_time::Timer;
use rtt_target::rtt_init;
use ww_link::can::CanNodeId;

use board::{Hardware, LINES_0, LINES_1, SLOT_TIMER, TIME_DRIVER, VALUES};
use driver::{Line0Own, TimerOwn};

/// Runs the task that measures the values, above the server and below the CAN bus, as the control loop of a drive.
static ABOVE_THE_SERVER: InterruptExecutor = InterruptExecutor::new();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    // the relay is opened first of all in it
    let hardware = board::init();
    let channels = rtt_init! {
        up: {
            0: {
                size: 4096,
                name: "Terminal"
            }
        }
        down: {
            0: {
                size: 16,
                name: "Terminal"
            }
        }
    };
    let (mut up, down) = (channels.up.0, channels.down.0);
    let before = crash::take();
    if before.gives_up {
        loop {
            up.write(b"stopped after 3 crashes in a row, the last one: ");
            up.write(before.text.as_bytes());
            up.write(b". Flash it again after a power cycle.\n");
            Timer::after_secs(1).await;
        }
    }
    let mut core = cortex_m::Peripherals::take().expect("nobody took them before");
    cycles::start(&mut core);

    let Hardware {
        cans,
        slot_timer,
        mut watchdog,
        #[cfg(feature = "b135b")]
        relay,
    } = hardware;
    let own = CanNodeId::new(board::NODE).expect("a node id");
    node::set_bus();
    let (parts, timer) = driver::start(cans, slot_timer, own);
    driver::start_slots(parts.stopper, timer);
    unmask();

    let run = before.starts;
    let sources = report::Sources {
        up,
        down,
        cans: parts.cans,
        buses: parts.buses,
        #[cfg(feature = "redundant")]
        all: parts.stopper,
    };
    watchdog.unleash();
    spawner.spawn(watch::run(parts.cans, watchdog).expect("spawned once"));
    spawner.spawn(watch::each_second().expect("spawned once"));
    // the executor allows its interrupt itself, and wants the priority before
    set_priority(VALUES, board::VALUES_PRIORITY);
    let above = ABOVE_THE_SERVER.start(VALUES);
    above.spawn(node::measure().expect("spawned once"));
    spawner.spawn(stops::send(parts.stopper).expect("spawned once"));
    spawner.spawn(report::run(sources, before).expect("spawned once"));
    spawner.spawn(stay_awake().expect("spawned once"));
    #[cfg(feature = "two_buses")]
    spawner.spawn(driver::take_back(parts.stopper).expect("spawned once"));
    #[cfg(feature = "b135b")]
    relay::start(relay);
    node::serve(parts, own, run).await
}

/// A Cortex-M0+ keeps the upper two bits of a priority only, so P1 to P3 would all be P0 there.
fn set_priority(interrupt: Interrupt, priority: Priority) {
    interrupt.set_priority(priority);
    assert_eq!(
        interrupt.get_priority(),
        priority,
        "this chip has the priority"
    );
}

/// A stop goes before everything, then the slots, the frames, and the time of the tasks. The values have a priority of the
/// board's own.
fn unmask() {
    for (interrupts, priority) in [
        (LINES_1, Priority::P0),
        (&[SLOT_TIMER][..], Priority::P4),
        (LINES_0, Priority::P8),
        (&[TIME_DRIVER][..], Priority::P12),
    ] {
        for interrupt in interrupts {
            set_priority(*interrupt, priority);
            // SAFETY: the handlers below are ready, and no critical section relies on the interrupt being masked
            unsafe { interrupt.enable() };
        }
    }
}

/// Keeps the CPU out of sleep: the counter of the cycles stops there.
#[embassy_executor::task]
async fn stay_awake() {
    loop {
        yield_now().await;
    }
}

/// The handler of the slots, on the vector of the board.
macro_rules! slot_handler {
    ($timer:ident) => {
        #[interrupt]
        fn $timer() {
            static mut OWN: TimerOwn = TimerOwn::NEW;
            driver::on_slot_timer(OWN);
        }
    };
}

/// The handlers of the controllers that share two vectors, by their buses.
macro_rules! can_handlers {
    ($line_0:ident, $line_1:ident, $buses:expr) => {
        #[interrupt]
        fn $line_0() {
            static mut OWN: Line0Own = Line0Own::NEW;
            trace::FRAMES.run(|| driver::on_line_0(OWN, $buses));
        }

        #[interrupt]
        fn $line_1() {
            driver::on_line_1($buses);
        }
    };
}

/// The vector of [VALUES], whose SPI isn't used.
#[interrupt]
fn SPI1() {
    // SAFETY: only this handler calls it, and `start` is what allows the interrupt
    trace::VALUES.run(|| unsafe { ABOVE_THE_SERVER.on_interrupt() });
}

#[cfg(feature = "b129a")]
slot_handler!(TIM3_TIM4);
#[cfg(feature = "b129a")]
can_handlers!(TIM16_FDCAN_IT0, TIM17_FDCAN_IT1, 0..board::BUSES);
#[cfg(feature = "b135b")]
slot_handler!(TIM3);
#[cfg(all(feature = "b135b", not(feature = "one_wire")))]
can_handlers!(FDCAN1_IT0, FDCAN1_IT1, 0..1);
#[cfg(all(feature = "b135b", feature = "one_wire"))]
can_handlers!(FDCAN3_IT0, FDCAN3_IT1, 0..1);
#[cfg(all(feature = "b135b", feature = "two_buses"))]
can_handlers!(FDCAN3_IT0, FDCAN3_IT1, 1..2);
