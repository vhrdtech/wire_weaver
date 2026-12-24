//! Boards without hardware, for tests: tasks that are polled only when woken, a line that can be cut, a CAN node. The
//! time is simulated in all of them.

pub mod can;
pub mod line;
pub mod tasks;
