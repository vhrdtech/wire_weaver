//! Flash of a server with staged properties behind its link (API-66), and with the feature `timed` also the queue of
//! requests at a shared time: the difference is what `with_timed` costs a firmware. Built only, never run: the packet
//! and the clock are opaque, so nothing of the server is dropped. See `src/staged_server.rs`.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

#[path = "../staged_server.rs"]
#[expect(dead_code, reason = "what the packets did is only read in qemu-staged")]
mod staged_server;

use core::hint::black_box;
use cortex_m_rt::entry;
use ww_device::Instant;

#[entry]
fn main() -> ! {
    let (server, stage) = staged_server::link_server();
    #[cfg(feature = "timed")]
    let server = {
        use ww_client_server::timed::{AtQueue, SharedTime};
        static QUEUE: static_cell::ConstStaticCell<AtQueue> =
            static_cell::ConstStaticCell::new(AtQueue::new());
        server.with_timed(QUEUE.take(), || black_box(SharedTime::Free))
    };
    let mut server = server;
    let packet = [0u8; staged_server::PACKET_LEN];
    server.on_transport_up(Instant::from_micros(black_box(0)));
    loop {
        let now = Instant::from_micros(black_box(0));
        black_box(server.on_packet(now, black_box(&packet), stage));
        black_box(server.poll(now));
        black_box(server.poll_timed(now, stage));
        black_box(server.poll_timeout());
        black_box(server.timed_timeout());
    }
}
