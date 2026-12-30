//! Where the events of the `qemu-registry` and `qemu-flash-registry` bins go: a buffer, then nowhere.

use core::hint::black_box;
use wire_weaver::BlockingEventOut;

/// Counts the bytes of the events it is given.
pub struct Sink {
    pub bytes: usize,
    scratch: [u8; 256],
}

impl Sink {
    pub const fn new() -> Self {
        Sink {
            bytes: 0,
            scratch: [0; 256],
        }
    }
}

impl BlockingEventOut for Sink {
    fn send_with_blocking<F>(&mut self, mut ser: F) -> Result<(), wire_weaver::SendError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, wire_weaver::shrink_wrap::Error>,
    {
        let len = ser(&mut self.scratch).map_err(wire_weaver::SendError::Serialize)?;
        self.bytes += len;
        black_box(&self.scratch);
        Ok(())
    }
}
