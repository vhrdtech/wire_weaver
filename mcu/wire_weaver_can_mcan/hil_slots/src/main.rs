//! Measures when the slots of a schedule go out on the CAN bus of two boards, how long a stop takes to its function, and
//! what becomes of the ordinary frames meanwhile. See the README beside it.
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
mod slots;
mod stats;
mod stops;
mod trace;
mod watch;

use embassy_executor::{InterruptExecutor, Spawner};
use embassy_futures::yield_now;
use embassy_stm32::interrupt;
use embassy_stm32::pac::Interrupt;
use embassy_stm32::interrupt::{InterruptExt, Priority};
use embassy_time::Timer;
use rtt_target::rtt_init;
use ww_link::can::CanNodeId;

use board::{Hardware, LINE_0, LINE_1, SLOT_TIMER, TIME_DRIVER, VALUES};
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
        can,
        timer,
        mut watchdog,
        #[cfg(feature = "b135b")]
        relay,
    } = hardware;
    let own = CanNodeId::new(board::NODE).expect("a node id");
    node::set_bus();
    let (parts, timer) = driver::start(can, timer, own);
    driver::start_slots(parts.stopper, timer);
    unmask();

    let run = before.starts;
    let sources = report::Sources {
        up,
        down,
        can: parts.can,
        bus: parts.bus,
    };
    watchdog.unleash();
    spawner.spawn(watch::run(parts.can, watchdog).expect("spawned once"));
    spawner.spawn(watch::each_second().expect("spawned once"));
    // the executor allows its interrupt itself, and wants the priority before
    set_priority(VALUES, Priority::P12);
    let above = ABOVE_THE_SERVER.start(VALUES);
    above.spawn(node::measure().expect("spawned once"));
    spawner.spawn(stops::send(parts.stopper).expect("spawned once"));
    spawner.spawn(report::run(sources, before).expect("spawned once"));
    spawner.spawn(stay_awake().expect("spawned once"));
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

/// A stop goes before everything, then the slots, the frames, and the time of the tasks. The values share the priority of
/// the time: a Cortex-M0+ has only four.
fn unmask() {
    for (interrupt, priority) in [
        (LINE_1, Priority::P0),
        (SLOT_TIMER, Priority::P4),
        (LINE_0, Priority::P8),
        (TIME_DRIVER, Priority::P12),
    ] {
        set_priority(interrupt, priority);
        // SAFETY: the handlers below are ready, and no critical section relies on the interrupt being masked
        unsafe { interrupt.enable() };
    }
}

/// Keeps the CPU out of sleep: the counter of the cycles stops there.
#[embassy_executor::task]
async fn stay_awake() {
    loop {
        yield_now().await;
    }
}

/// The handlers, on the vectors of the board.
macro_rules! handlers {
    ($timer:ident, $line_0:ident, $line_1:ident) => {
        #[interrupt]
        fn $timer() {
            static mut OWN: TimerOwn = TimerOwn::NEW;
            driver::on_slot_timer(OWN);
        }

        #[interrupt]
        fn $line_0() {
            static mut OWN: Line0Own = Line0Own::NEW;
            trace::FRAMES.run(|| driver::on_line_0(OWN));
        }

        #[interrupt]
        fn $line_1() {
            driver::on_line_1();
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
handlers!(TIM3_TIM4, TIM16_FDCAN_IT0, TIM17_FDCAN_IT1);
#[cfg(feature = "b135b")]
handlers!(TIM3, FDCAN1_IT0, FDCAN1_IT1);
