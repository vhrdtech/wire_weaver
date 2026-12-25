//! Flash of the blocking client for firmware (CLT-14). Built only, never run: the line and the clock are opaque, so
//! nothing of the client is dropped. `fw_budget --client` (`just client-budget`) compares its features:
//!
//! - none: the bootloader of `examples/boot_loader`, over packets;
//! - `client-uart`: the same over a serial line, with its framing;
//! - `client-none`: an image without a client, what the runtime and a panic take;
//! - `client-server`: the bootloader's client in a board that serves too, against `qemu-flash-staged-link`;
//! - `client-calls8`, `client-calls16`: every method of an API in place of the bootloader, also with `client-server`:
//!   for the flash of one more, and of the client without its calls.
#![no_main]
#![no_std]

#[path = "../quiet_panic.rs"]
mod quiet_panic;

#[cfg(feature = "client-server")]
#[path = "../staged_server.rs"]
#[expect(dead_code, reason = "what the packets did is only read in qemu-staged")]
mod staged_server;

use core::hint::black_box;
use cortex_m_rt::entry;

/// A driver the compiler can't see through.
#[cfg(not(feature = "client-none"))]
mod line {
    use core::hint::black_box;
    use ww_device::Instant;
    use ww_device::blocking::PacketSink;
    use ww_device::client::blocking::{Clock, PacketSource};
    use ww_device::uart::{BlockingRead, BlockingWrite};
    use ww_link::UsbFraming;

    pub struct Driver;

    impl PacketSink for Driver {
        type Error = ();
        type Framing = UsbFraming;

        fn write_packet(&mut self, packet: &[u8]) -> Result<(), ()> {
            black_box(packet);
            black_box(Ok(()))
        }
    }

    impl ww_device::blocking::LimitWait for Driver {
        /// Nothing to limit: the write is opaque and returns at once.
        fn limit_wait(&mut self, _until: Option<ww_device::Instant>) {}

        fn now(&self) -> Option<ww_device::Instant> {
            None
        }
    }

    impl PacketSource for Driver {
        type Error = ();

        fn read_packet(&mut self, buf: &mut [u8]) -> Result<Option<usize>, ()> {
            black_box(buf);
            black_box(Ok(None))
        }
    }

    impl BlockingWrite for Driver {
        type Error = ();

        fn write_all(&mut self, bytes: &[u8]) -> Result<(), ()> {
            black_box(bytes);
            black_box(Ok(()))
        }
    }

    impl BlockingRead for Driver {
        type Error = ();

        fn read(&mut self, buf: &mut [u8]) -> Result<usize, ()> {
            black_box(buf);
            black_box(Ok(0))
        }
    }

    impl Clock for Driver {
        fn now(&self) -> Instant {
            Instant::from_micros(black_box(0))
        }
    }

    pub fn token() -> u64 {
        black_box(1)
    }
}

/// The bootloader.
#[cfg(not(any(
    feature = "client-none",
    feature = "client-calls8",
    feature = "client-calls16"
)))]
fn client() {
    struct Slot;

    impl boot_loader::Slot for Slot {
        type Error = ();

        fn write(&mut self, at: ww_si::Bytes<u32>, piece: &[u8]) -> Result<(), ()> {
            black_box((at, piece));
            black_box(Ok(()))
        }
    }

    #[cfg(feature = "client-uart")]
    let line = ww_device::uart::blocking_line(line::Driver, line::Driver);
    #[cfg(not(feature = "client-uart"))]
    let line = line::Driver;
    let done = boot_loader::update(line, line::Driver, line::token, &mut Slot);
    let _ = black_box(done);
}

#[cfg(feature = "client-none")]
fn client() {}

/// A client that calls each of the named methods.
#[cfg(any(feature = "client-calls8", feature = "client-calls16"))]
macro_rules! call_all {
    ($api:ident: $($method:ident)*) => {
        mod calls {
            wire_weaver::ww_codegen!(
                flash_budget_api :: $api for Board,
                client = "embedded", use_async = false, slot_len = 128,
            );
        }

        fn client() {
            let mut buffers = ww_device::client::blocking::Buffers::<{ calls::MESSAGE_LEN }>::new();
            let config = calls::link_config(line::token);
            let Ok(mut board) =
                calls::Board::connect(line::Driver, line::Driver, config, &mut buffers)
            else {
                return;
            };
            $(black_box(board.$method().blocking_call().is_ok());)*
        }
    };
}
#[cfg(feature = "client-calls8")]
call_all!(Calls8: x0 x1 x2 x3 x4 x5 x6 x7);
#[cfg(feature = "client-calls16")]
call_all!(Calls16: x0 x1 x2 x3 x4 x5 x6 x7 x8 x9 x10 x11 x12 x13 x14 x15);

#[cfg(feature = "client-server")]
fn serve() {
    use ww_device::Instant;

    let (mut server, stage) = staged_server::link_server();
    let packet = [0u8; staged_server::PACKET_LEN];
    server.on_transport_up(Instant::from_micros(black_box(0)));
    for _ in 0..black_box(1) {
        let now = Instant::from_micros(black_box(0));
        black_box(server.on_packet(now, black_box(&packet), stage));
        black_box(server.poll(now));
        black_box(server.poll_timed(now, stage));
        black_box(server.poll_timeout());
        black_box(server.timed_timeout());
    }
}

#[entry]
fn main() -> ! {
    #[cfg(feature = "client-server")]
    serve();
    client();
    loop {
        black_box(());
    }
}
