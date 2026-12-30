//! A chip's RAM with RTT channels in it, and the debug probe that reads and writes them.

use std::sync::atomic::{AtomicUsize, Ordering};

use rtt_target::rtt::RttChannel;
use rtt_target::{ChannelMode, DownChannel, UpChannel};
use wire_weaver_client::in_process::RttProbe;

/// A channel as it lies in RAM, by the layout that SEGGER's control block fixes: what a probe sees of it.
#[repr(C)]
struct Channel {
    name: *const u8,
    buffer: *mut u8,
    size: usize,
    write: AtomicUsize,
    read: AtomicUsize,
    flags: AtomicUsize,
}

const _: () = assert!(
    size_of::<Channel>() == size_of::<RttChannel>()
        && align_of::<Channel>() == align_of::<RttChannel>(),
    "rtt-target has another layout"
);

/// The probe's end of an up and a down channel.
pub struct Rings {
    up: &'static Channel,
    down: &'static Channel,
}

// SAFETY: the pointers are to memory that lives as long as the process. `size` and the pointers don't change after
// `channels`, the positions are atomic, and each side touches only the bytes of the ring that the positions give it.
unsafe impl Send for Rings {}

/// An up and a down channel with rings of these lengths, and the probe on them. One byte of a ring stays free.
pub fn channels(up_len: usize, down_len: usize) -> (UpChannel, DownChannel, Rings) {
    let up = channel(c"ww_up", ChannelMode::NoBlockTrim, up_len);
    let down = channel(c"ww_down", ChannelMode::NoBlockSkip, down_len);
    // SAFETY: both are initialized and live as long as the process, and nothing else of the firmware has them. The
    // probe sees them through `Channel`, which has their layout, as a real one reads the RAM beside the program.
    unsafe {
        (
            UpChannel::new(up),
            DownChannel::new(down),
            Rings {
                up: &*up.cast::<Channel>(),
                down: &*down.cast::<Channel>(),
            },
        )
    }
}

fn channel(name: &'static core::ffi::CStr, mode: ChannelMode, len: usize) -> *mut RttChannel {
    let ring: &'static mut [u8] = Box::leak(vec![0u8; len].into_boxed_slice());
    // SAFETY: a channel is plain integers and pointers, for which zeros are valid, as `rtt_init!` starts them
    let channel: Box<RttChannel> = Box::new(unsafe { core::mem::zeroed() });
    let channel = Box::into_raw(channel);
    // SAFETY: the name ends with a zero, the ring is writable, and both live as long as the process
    unsafe { (*channel).init(name.as_ptr().cast(), mode, ring) };
    channel
}

impl Channel {
    /// Take bytes out, up to the end of the ring at most.
    fn take(&self, buf: &mut [u8]) -> usize {
        let (write, read) = self.positions();
        let end = if read > write { self.size } else { write };
        let len = (end - read).min(buf.len());
        // SAFETY: `read..read + len` is within the ring, and written: the other side writes elsewhere until `read` moves
        unsafe { core::ptr::copy_nonoverlapping(self.buffer.add(read), buf.as_mut_ptr(), len) };
        self.read.store((read + len) % self.size, Ordering::SeqCst);
        len
    }

    /// Put bytes in, up to the end of the ring at most.
    fn put(&self, bytes: &[u8]) -> usize {
        let (write, read) = self.positions();
        let room = if read > write {
            read - write - 1
        } else {
            self.size - write - usize::from(read == 0)
        };
        let len = room.min(bytes.len());
        // SAFETY: `write..write + len` is within the ring, and free: the other side reads elsewhere until `write` moves
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.buffer.add(write), len) };
        self.write
            .store((write + len) % self.size, Ordering::SeqCst);
        len
    }

    fn positions(&self) -> (usize, usize) {
        let write = self.write.load(Ordering::SeqCst);
        (write, self.read.load(Ordering::SeqCst))
    }
}

impl Rings {
    /// Leave `bytes` in the up channel, as a device whose host left before it read them.
    pub fn fill_up(&mut self, bytes: &[u8]) {
        assert_eq!(self.up.put(bytes), bytes.len(), "the ring is empty");
    }

    /// Write to the device, and give the number of bytes there was room for.
    pub fn write_down(&mut self, bytes: &[u8]) -> usize {
        self.down.put(bytes)
    }
}

impl RttProbe for Rings {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        self.up.take(buf)
    }

    fn write(&mut self, bytes: &[u8]) -> usize {
        self.down.put(bytes)
    }
}
