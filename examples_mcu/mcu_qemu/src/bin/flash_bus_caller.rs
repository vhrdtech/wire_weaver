//! Flash and static memory of a small node of a Chorus bus: a joint board on CAN that takes part in discovery and has no
//! link session. With `chorus-caller` a task of it asks the other nodes too (CLT-130). Built only, never run: the bus
//! and the clock are opaque, so nothing of the server is dropped. See `src/chorus_server.rs`.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

#[path = "../chorus_server.rs"]
mod chorus_server;

use chorus_server::{JointBoard, ManualClock, board, board_server, own_id, wires};
use core::cell::Cell;
use core::hint::black_box;
use core::pin::pin;
use core::task::{Context, Waker};
use cortex_m_rt::entry;
use static_cell::ConstStaticCell;
use ww_chorus::Node;
use ww_client_server::held::SharedTime;

#[cfg(feature = "chorus-caller")]
mod asking {
    use chorus_bus_api::JointTorque;
    use core::hint::black_box;
    use ww_device::chorus::caller::BusCaller;
    use ww_device::{Clock, Instant};
    use ww_si::Millis;

    // --8<-- [start:codegen]
    mod robot {
        use wire_weaver::prelude::*;

        ww_codegen!(
            chorus_bus_api :: Robot for RobotBus,
            client = "embedded_bus", no_alloc = true, use_async = true,
        );
    }
    // --8<-- [end:codegen]

    /// The joints of the robot.
    const NODES: usize = 14;
    const WITHIN: Millis<u32> = Millis::new(20);

    /// A clock the compiler can't see through.
    pub struct OpaqueClock;

    impl Clock for OpaqueClock {
        fn now(&self) -> Instant {
            Instant::from_micros(black_box(0))
        }

        async fn wait_until(&self, at: Instant) {
            core::future::poll_fn(|cx| {
                black_box((cx, at));
                black_box(core::task::Poll::Ready(()))
            })
            .await
        }
    }

    pub static CALLER: BusCaller<
        NODES,
        { robot::ANSWER_LEN },
        { robot::REQUEST_LEN },
        OpaqueClock,
    > = BusCaller::with_clock(OpaqueClock);

    // --8<-- [start:task]
    /// The control loop of the robot: reads every angle, gives a leg its torques and applies them.
    pub async fn task() {
        let bus = robot::RobotBus::new(&CALLER);
        let Some(leg) = robot::Leg::new(black_box(1)) else {
            return;
        };
        loop {
            let angles = bus.all().joint().angle().read().collect::<NODES>(WITHIN);
            let Ok(angles) = angles.await else { return };
            let mut torques = [JointTorque::new(0); 3];
            for ((_, angle), torque) in angles.values().zip(&mut torques) {
                *torque = JointTorque::new(angle.get());
            }
            let torque = bus.group(leg).torque().write_each(&torques);
            let given = torque.collect::<3>(WITHIN).await;
            if given.is_ok_and(|given| given.is_all_ok()) {
                black_box(bus.sync().step().send().await.is_ok());
            }
        }
    }
    // --8<-- [end:task]
}

#[entry]
fn main() -> ! {
    static NOW: ConstStaticCell<Cell<u64>> = ConstStaticCell::new(Cell::new(0));
    static NODE: ConstStaticCell<Node<8, 4, 64, 0>> = ConstStaticCell::new(
        Node::new(JointBoard::CHORUS).in_group(JointBoard::CHORUS_LEG.at(1), 1),
    );
    let server = board_server(black_box(wires()), own_id(), ManualClock(NOW.take()))
        .with_sessions::<0>()
        .with_chorus(NODE.take(), || black_box(SharedTime::Free))
        .with_discovery(chorus_server::discovery());
    #[cfg(feature = "chorus-caller")]
    let server = server.with_caller(&asking::CALLER, &[]);
    let mut server = server;
    let mut run = pin!(server.run(board()));
    #[cfg(feature = "chorus-caller")]
    let mut task = pin!(asking::task());
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        _ = run.as_mut().poll(&mut cx);
        // it ends when the server's buffers are too short for a request
        #[cfg(feature = "chorus-caller")]
        if task.as_mut().poll(&mut cx).is_ready() {
            loop {
                black_box(());
            }
        }
    }
}
