//! The blinky example device (`examples/blinky_device`) on B129A (STM32G0B1CE), over CAN: FDCAN1 on its TCAN1044V
//! transceiver (TX PD1, RX PB8, standby PC13), 1 Mbit/s classic frames, node id 16. The LED is PB14.
//!
//! The medium is `ww_device::can` on the canzone driver (`mcu/wire_weaver_can_mcan`): frames leave in the order they
//! were queued, a lost frame drops only the message it belonged to. Run with `just run-b129a-can_blinky` in
//! `examples_mcu/nucleo_g0b1re`; the host side is in `docs/transport/can.md`.
//!
//! With the feature `can_stop`, a frame of priority 7 switches the LED off in an interrupt, before the server gets it
//! (`docs/transport/can_stop.md`).
#![no_std]
#![no_main]
#![feature(impl_trait_in_assoc_type)]

use blinky_device::{Blinky, Led};
use canzone::{ConfigMode, FdCan, FdCanInstance, FdCanInstances, InterruptLine, NominalBitTiming};
use cnt as _; // the linker script cnt.x that .cargo/config.toml names comes with it
use cortex_m::peripheral::NVIC;
use cortex_m_rt::exception;
use defmt::{info, unwrap};
use defmt_rtt as _;
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::interrupt;
use embassy_stm32::rcc::mux::Fdcansel;
use embassy_stm32::rcc::{Hse, HseMode, Pll, PllMul, PllPreDiv, PllRDiv, PllSource, Sysclk};
use embassy_stm32::time::Hertz;
use static_cell::{ConstStaticCell, StaticCell};
use wire_weaver_can_mcan::{McanCan, McanRx, McanTx, RxQueue, TxFormat};
use ww_device::can::{CanFilter, CanSink, CanSource};
use ww_device::transport::RxFramer;
use ww_device::ww_link::CanFraming;
use ww_device::ww_link::can::{CLASSIC_FRAME_LEN, CanNodeId, CanSender};
use ww_device::{EmbassyClock, FramedRx, FramedTx, Server};
use ww_tap::NoTap;

// --8<-- [start:sizes]
/// This node's id on the bus.
const NODE: u8 = 16;
/// The longest message, a slot of the assembly buffer per priority class.
const MAX_MESSAGE_LEN: usize = 512;
/// Priority classes the node keeps apart (`CanSource`'s `LEVELS`).
const LEVELS: usize = 3;
/// Node ids with a count table entry: every id, so that any host may connect (a host is node 63 by default).
const SOURCES: usize = 64;
/// Received frames that wait while the server sends or runs a handler, 32 bytes of RAM each.
const RX_FRAMES: usize = 32;
// --8<-- [end:sizes]

/// The server's buffers, in place in a static (one class slot each, the assembly a slot per class plus a frame).
struct Buffers {
    tx_frame: [u8; CLASSIC_FRAME_LEN],
    assembly: [u8; LEVELS * MAX_MESSAGE_LEN + CLASSIC_FRAME_LEN],
    scratch: [u8; MAX_MESSAGE_LEN],
    event_scratch: [u8; MAX_MESSAGE_LEN],
}

impl Buffers {
    const fn new() -> Self {
        Self {
            tx_frame: [0; CLASSIC_FRAME_LEN],
            assembly: [0; LEVELS * MAX_MESSAGE_LEN + CLASSIC_FRAME_LEN],
            scratch: [0; MAX_MESSAGE_LEN],
            event_scratch: [0; MAX_MESSAGE_LEN],
        }
    }
}

static BUFFERS: ConstStaticCell<Buffers> = ConstStaticCell::new(Buffers::new());
static CAN: StaticCell<McanCan> = StaticCell::new();
/// Room of the queue that only stops take.
const STOPS: usize = if cfg!(feature = "can_stop") { 2 } else { 0 };
type Queue = RxQueue<{ RX_FRAMES + STOPS }, CLASSIC_FRAME_LEN, STOPS>;
static RX_QUEUE: ConstStaticCell<Queue> = ConstStaticCell::new(RxQueue::new());
/// Hosts served at once, a session each.
const HOSTS: usize = 2;
type CanServer = Server<
    'static,
    FramedTx<'static, CanSink<McanTx<'static>>>,
    FramedRx<
        'static,
        CanSource<McanRx<'static>, SOURCES, LEVELS>,
        NoTap,
        RxFramer<'static, CanFraming, CanSender, LEVELS>,
    >,
    EmbassyClock,
    (),
    HOSTS,
>;
/// The server with its session table, built in place.
static SERVER: StaticCell<CanServer> = StaticCell::new();
static LED: StaticCell<BoardLed> = StaticCell::new();

#[cfg(feature = "can_stop")]
use with_stop::{BoardLed, start};
#[cfg(not(feature = "can_stop"))]
use without_stop::{BoardLed, start};

#[cfg(not(feature = "can_stop"))]
mod without_stop {
    use super::*;
    use wire_weaver_can_mcan::set_filters;

    /// The board's LED as the blinky device sees it.
    pub struct BoardLed(Output<'static>);

    impl BoardLed {
        pub fn new(led: Output<'static>) -> Self {
            BoardLed(led)
        }
    }

    impl Led for BoardLed {
        fn set(&mut self, on: bool) {
            self.0.set_level(on.into());
        }
    }

    // --8<-- [start:driver]
    /// Puts the driver on the controller. Only the frames that `filters` accept reach the RX FIFO.
    pub fn start(mut can: FdCan<ConfigMode>, filters: &[CanFilter]) -> McanCan {
        unwrap!(set_filters(&mut can, filters));
        let can = unwrap!(can.into_normal().map_err(|(e, _)| e));
        McanCan::new(can, TxFormat::Classic, RX_QUEUE.take())
    }
    // --8<-- [end:driver]
}

/// A stop switches the LED off without waiting for the server.
#[cfg(feature = "can_stop")]
mod with_stop {
    use super::*;
    use core::cell::RefCell;
    use embassy_stm32::interrupt::{InterruptExt, Priority};
    use embassy_stm32::pac::Interrupt;
    use embassy_sync::blocking_mutex::Mutex;
    use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
    use wire_weaver_can_mcan::{Stop, StopReceiver, set_filters_with_stop};

    // --8<-- [start:on_stop]
    /// The LED, which the server and the interrupt of the stops switch.
    static OUTPUT: Mutex<CriticalSectionRawMutex, RefCell<Option<Output<'static>>>> =
        Mutex::new(RefCell::new(None));
    pub static STOP: StopReceiver = StopReceiver::new(on_stop);

    /// Runs in the interrupt. The filters let only stops to this node or to all nodes through.
    fn on_stop(_: Stop<'_>) {
        set_output(false);
    }

    fn set_output(on: bool) {
        OUTPUT.lock(|output| {
            if let Some(output) = output.borrow_mut().as_mut() {
                output.set_level(on.into());
            }
        });
    }
    // --8<-- [end:on_stop]

    /// The board's LED as the blinky device sees it.
    pub struct BoardLed;

    impl BoardLed {
        pub fn new(led: Output<'static>) -> Self {
            OUTPUT.lock(|output| output.replace(Some(led)));
            BoardLed
        }
    }

    impl Led for BoardLed {
        fn set(&mut self, on: bool) {
            set_output(on);
        }
    }

    // --8<-- [start:start_with_stop]
    /// Puts the driver on the controller. Stops have an RX FIFO and an interrupt of their own.
    pub fn start(mut can: FdCan<ConfigMode>, filters: &[CanFilter]) -> McanCan {
        // Every other interrupt in use gives way to TIM17_FDCAN_IT1, which stays at P0. The STM32G0 has 4 levels, which
        // embassy calls P0, P4, P8 and P12: P1 to P3 are P0 here.
        Interrupt::TIM16_FDCAN_IT0.set_priority(Priority::P4);
        Interrupt::TIM2.set_priority(Priority::P4); // embassy's clock
        unwrap!(set_filters_with_stop(&mut can, filters));
        let can = unwrap!(can.into_normal().map_err(|(e, _)| e));
        McanCan::new_with_stop(can, TxFormat::Classic, RX_QUEUE.take(), &STOP)
    }
    // --8<-- [end:start_with_stop]
}

/// CPU at 64 MHz from the 12 MHz crystal: the interrupt has to empty the RX FIFO of 3 frames before a back to back burst
/// fills it. The FDCAN kernel clock is the crystal itself.
fn clocks() -> embassy_stm32::Config {
    let mut config = embassy_stm32::Config::default();
    config.rcc.hse = Some(Hse {
        freq: Hertz::mhz(12),
        mode: HseMode::Oscillator,
    });
    config.rcc.pll = Some(Pll {
        source: PllSource::HSE,
        prediv: PllPreDiv::DIV1,
        mul: PllMul::MUL16,
        divp: None,
        divq: None,
        divr: Some(PllRDiv::DIV3),
    });
    config.rcc.sys = Sysclk::PLL1_R;
    config.rcc.mux.fdcansel = Fdcansel::HSE;
    config
}

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    info!("WireWeaver over CAN on B129A starting...");
    nucleo_board::boot(); // logs the reset cause and a crash saved before it

    let p = embassy_stm32::init(clocks());
    // the transceiver out of standby, for as long as the firmware runs
    let _standby = Output::new(p.PC13, Level::Low, Speed::Low);
    let led = Output::new(p.PB14, Level::Low, Speed::Low);
    let mut blinky = Blinky::new(LED.init(BoardLed::new(led)));

    // --8<-- [start:controller]
    canzone::embassy::configure_pins!(tx: p.PD1, rx: p.PB8);
    let mut instances = unwrap!(FdCanInstances::new());
    let can = unwrap!(instances.take_enabled(FdCanInstance::FdCan1));
    let mut can = unwrap!(can.into_config_mode());
    // 1 Mbit/s from 12 MHz: 12 tq (sync 1 + seg1 9 + seg2 2), sample point at 83 %
    can.set_nominal_bit_timing(unwrap!(NominalBitTiming::new(1, 9, 2, 2)));
    // the frames for this node and for all nodes
    let own = unwrap!(CanNodeId::new(NODE));
    let can = CAN.init(start(can, &[CanFilter::to_node(own), CanFilter::ALL]));
    // SAFETY: both handlers below only call the driver's interrupt handlers
    unsafe {
        NVIC::unmask(embassy_stm32::pac::Interrupt::TIM16_FDCAN_IT0);
        NVIC::unmask(embassy_stm32::pac::Interrupt::TIM17_FDCAN_IT1);
    }
    // --8<-- [end:controller]

    // --8<-- [start:server]
    let (tx, rx) = can.split();
    let buffers = BUFFERS.take();
    let rx = FramedRx::<_, _, RxFramer<'_, CanFraming, CanSender, LEVELS>>::with_slots(
        CanSource::<_, SOURCES, LEVELS>::new(rx, own),
        &mut buffers.assembly,
        MAX_MESSAGE_LEN,
    );
    let tx = FramedTx::new(CanSink::new(tx, own), &mut buffers.tx_frame);
    let mut config = Blinky::link_config();
    // the queue's 32 frames, less a ping of each of the 2 hosts, for their requests in flight
    config.rx_frames = 15;
    let server = Server::init(
        SERVER.uninit(),
        config,
        tx,
        rx,
        EmbassyClock,
        &mut buffers.scratch,
        &mut buffers.event_scratch,
        (),
    );
    // --8<-- [end:server]
    info!("node {} up", NODE);
    blinky_device::serve(server, &mut blinky, core::future::pending()).await
}

#[interrupt]
fn TIM16_FDCAN_IT0() {
    wire_weaver_can_mcan::on_interrupt(FdCanInstance::FdCan1, InterruptLine::Line0);
}

#[cfg(feature = "can_stop")]
// --8<-- [start:stop_interrupt]
#[interrupt]
fn TIM17_FDCAN_IT1() {
    with_stop::STOP.on_interrupt(FdCanInstance::FdCan1);
}
// --8<-- [end:stop_interrupt]

#[cfg(not(feature = "can_stop"))]
#[interrupt]
fn TIM17_FDCAN_IT1() {
    wire_weaver_can_mcan::on_interrupt(FdCanInstance::FdCan1, InterruptLine::Line1);
}

#[exception]
unsafe fn DefaultHandler(irqn: i16) {
    nucleo_board::unhandled_irq(irqn);
}

/// A fault saves a crash record and resets instead of spinning, so the device comes back; the next boot logs it.
#[exception]
unsafe fn HardFault(ef: &cortex_m_rt::ExceptionFrame) -> ! {
    let exc_return = bedrock_crash::exc_return!(); // first: lr still holds EXC_RETURN here
    // SAFETY: the HardFault handler, with cortex-m-rt's frame
    unsafe { nucleo_board::hard_fault(ef, exc_return) }
}
