//! A CAN and CAN FD bus in memory, for tests of nodes and hosts that share one, without hardware and without a wall
//! clock.
//!
//! Nodes attach to a [Bus] and exchange [Frame]s. The simulated controllers do what real ones do: the lowest
//! identifier wins the arbitration, a frame takes as long as its bits with their stuff bits, a missing ACK or an
//! error makes the sender repeat it, and error counters take a node off the bus. The identifier's bits have no other
//! meaning here: what they stand for is up to the protocol under test.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread", start_paused = true)]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use ww_can_sim::{BitRate, Bus, BusConfig, Frame, Id, NodeConfig};
//!
//! let bus = Bus::new(BusConfig::classic(BitRate::M1));
//! let sensor = bus.attach(NodeConfig::default());
//! let host = bus.attach(NodeConfig::default());
//!
//! let id = Id::standard(0x123).expect("fits 11 bits");
//! sensor.send(Frame::classic(id, &[1, 2, 3])?).await?;
//! assert_eq!(host.recv().await.frame.data(), [1, 2, 3]);
//! assert_eq!(bus.candump(), "(0000000000.000072) can0 123#010203\n");
//! # Ok(())
//! # }
//! ```
//!
//! # Time
//!
//! The bus needs tokio's paused clock (`#[tokio::test(start_paused = true)]`). While something is on the wire, it
//! moves the clock itself, to the nanosecond at which the next thing happens, after every other task has nothing left
//! to do. So a node's answer is queued at the very time the question arrived, and which frame goes next never depends
//! on the machine's load. While the bus is idle, tokio moves the clock to the next timer, as in any other test.
//! Tokio's own timers fire on whole milliseconds, also on this clock; [Bus::sleep] waits for shorter times.
//!
//! Two limits follow from it. A runtime holds one bus, because two would both move its clock. And nothing the bus waits
//! for may run outside of the runtime: the clock moves past a thread or a real socket.
//!
//! # Faults
//!
//! Nothing goes wrong until a test asks for it:
//!
//! - [Bus::inject] puts a [Fault] on the next transmission, [Bus::set_faults] decides about each one: error frames,
//!   an error only one receiver sees, double reception, a lost frame in one receiver.
//! - A node that doesn't read overflows its RX FIFO ([NodeConfig::rx_fifo_len], [FifoFull]).
//! - [TxOrder::Priority] sends frames with equal identifiers out of order, as bxCAN does by default.
//! - A node goes bus-off after enough failed transmissions or by [Node::force_bus_off], and comes back after 128
//!   sequences of 11 recessive bits ([Recovery]).
//! - Two nodes that send different frames with the same identifier destroy each other's frames.
//! - Dropping a [Node] is a power loss, also in the middle of its frame.
//!
//! Not simulated: remote frames, overload frames other than the one after an error in the last bit of a frame, bit
//! timing (sample points, oscillator tolerance, a cable too long for its bit rate) and classic controllers on a CAN FD
//! bus.
//!
//! # Hardware timestamps
//!
//! [Received::started] and [Node::take_started] are what a controller's timestamps say: when a frame's start of frame
//! passed the node, [NodeConfig::cable] apart for nodes on a long cable. A `Crystal` (feature `ww_device`) turns them
//! into a node's own clock, which drifts.

mod bus;
mod controller;
#[cfg(feature = "ww_device")]
mod device;
mod fault;
mod frame;
#[cfg(feature = "ww_device")]
mod hold;
mod layout;
mod log;
mod medium;
mod node;
mod timing;

pub use bus::{Bus, BusConfig};
#[cfg(feature = "ww_device")]
pub use device::{Crystal, Driver};
pub use fault::{Attempt, Fault, Field};
pub use frame::{CLASSIC_LEN_MAX, FD_LEN_MAX, Filter, Format, Frame, FrameError, Id};
#[cfg(feature = "ww_device")]
pub use hold::HoldDriver;
pub use log::{Event, LogEntry};
pub use node::{
    ErrorState, FifoFull, Node, NodeConfig, NodeKey, Outcome, Received, Recovery, SendError,
    Started, Stats, TakenBack, TxOrder,
};
pub use timing::BitRate;
