//! Shared body of `qemu-detail-text` and `qemu-detail-typed` (API-80): a server whose one call is always refused with
//! `InUse` and a detail, a text in `flash_budget_api::RefuseText` and a `Holder` in `RefuseTyped`. The bin defines
//! the handler and calls [detail_main]. One request through the server is bracketed for `qemu_icount` (cold, then
//! warm), and the stack it used is the high-water mark of a painted stack. `examples_mcu/fw_budget --detail`
//! (`just detail-budget`) builds both and compares them.

use core::fmt::Write;
use cortex_m_semihosting::{debug, hio};

#[inline(never)]
pub fn mark_start() {
    unsafe { core::arch::asm!("nop", options(nostack, preserves_flags)) }
}

#[inline(never)]
pub fn mark_end() {
    unsafe { core::arch::asm!("nop", "nop", options(nostack, preserves_flags)) }
}

const PAINT: u8 = 0xA5;

unsafe extern "C" {
    static mut __sheap: u8;
}

/// Paints the free RAM below the stack pointer, from the end of the heap start `__sheap` up, with [PAINT].
#[inline(never)]
pub fn paint_stack() {
    let sp: usize;
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) };
    let start = core::ptr::addr_of_mut!(__sheap) as usize;
    // a margin for this function's own frame and the caller's
    let end = sp - 64;
    let mut at = start;
    while at < end {
        unsafe { (at as *mut u8).write_volatile(PAINT) };
        at += 1;
    }
}

/// Bytes of stack used below `from`, the stack pointer where [paint_stack] ran: the painted bytes that changed.
#[inline(never)]
pub fn stack_used(from: usize) -> usize {
    let start = core::ptr::addr_of_mut!(__sheap) as usize;
    let mut at = start;
    while at < from && unsafe { (at as *const u8).read_volatile() } == PAINT {
        at += 1;
    }
    from - at
}

#[inline(never)]
pub fn sp() -> usize {
    let sp: usize;
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

/// FNV-1a of a reply, to compare replies across builds.
pub fn fnv(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5u32, |h, &b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    })
}

/// The request of the call `locked`, the root's only resource.
pub fn request(buf: &mut [u8]) -> &[u8] {
    use wire_weaver::prelude::*;
    use wire_weaver::shrink_wrap::UVlq32Backfill;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytes;
    use ww_client_server::{PathKind, Priority, Request, RequestKind};
    let path = ww_client_server::resource_path([0]);
    let req = Request {
        seq: UVlq32Backfill(7),
        priority: Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::absolute(&path),
        kind: RequestKind::Call {
            args: TailBytes(&[]),
        },
    };
    req.to_ww_bytes(buf).unwrap()
}

/// Prints the lines `fw_budget --detail` reads: brackets for `qemu_icount`, the reply, the stack used and, with
/// `flash-async`, the size of the dispatcher's future.
pub fn report(
    run_one: impl Fn(&[u8], &mut [u8]) -> usize,
    #[cfg(feature = "flash-async")] future_bytes: usize,
) -> ! {
    let mut stdout = hio::hstdout().unwrap();
    let mut buf = [0u8; 64];
    let req = request(&mut buf);
    mark_start();
    mark_end();
    let mut reply = [0u8; 64];
    let mut len = 0;
    for run in 0..2 {
        writeln!(stdout, "bracket={run} refusal run={run} ops=1").unwrap();
        let mut scratch = [0u8; 256];
        mark_start();
        len = run_one(core::hint::black_box(req), &mut scratch);
        mark_end();
        reply[..len.min(64)].copy_from_slice(&scratch[..len.min(64)]);
    }
    // the stack of one more request, from a painted stack
    let from = sp();
    paint_stack();
    let mut scratch = [0u8; 256];
    run_one(core::hint::black_box(req), &mut scratch);
    let used = stack_used(from);
    writeln!(
        stdout,
        "refusal | bytes={len} hash={:08x} reply={:02x?}",
        fnv(&reply[..len.min(64)]),
        &reply[..len.min(64)]
    )
    .unwrap();
    writeln!(stdout, "stack bytes={used}").unwrap();
    #[cfg(feature = "flash-async")]
    writeln!(stdout, "future bytes={future_bytes}").unwrap();
    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}

/// `serve_reply` (one request through `ServerState`, as `ww_device`'s servers do it, SRV-66: sync, each event goes
/// to the medium as it is written; async, the queue is drained into it while the dispatcher runs), the
/// `HardFault` handler and `main`, for a bin that defined `ServerState` and its handler.
macro_rules! detail_main {
    () => {
        /// One request through the server, its reply into `scratch`: the reply's length.
        #[inline(never)]
        fn serve_reply(request: &[u8], scratch: &mut [u8]) -> usize {
            let mut event_scratch = [0u8; 256];
            let mut server = ServerState {};
            #[cfg(not(feature = "flash-async"))]
            let r = {
                let mut tx = DummyTx;
                let buffer =
                    wire_weaver::EventBuffer::with_blocking_sink(&mut event_scratch, &mut tx);
                server.process_request_bytes(request, scratch, &mut buffer.queue(), ())
            };
            #[cfg(feature = "flash-async")]
            let r = {
                let buffer =
                    wire_weaver::EventBuffer::<wire_weaver::NoopRawMutex>::new(&mut event_scratch);
                let mut fut = core::pin::pin!(async {
                    let mut out = buffer.queue();
                    let dispatch = core::pin::pin!(server.process_request_bytes(
                        request,
                        scratch,
                        &mut out,
                        ()
                    ));
                    buffer.serve(dispatch, &mut DummyTx).await
                });
                let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
                match fut.as_mut().poll(&mut cx) {
                    core::task::Poll::Ready(r) => r,
                    core::task::Poll::Pending => Ok(&[][..]),
                }
            };
            r.map(|b| b.len()).unwrap_or(0)
        }

        /// The size of `process_request_bytes`' future, outside of the brackets.
        #[cfg(feature = "flash-async")]
        #[inline(never)]
        fn future_bytes() -> usize {
            let (mut event_scratch, mut scratch) = ([0u8; 4], [0u8; 4]);
            let mut server = ServerState {};
            let buffer =
                wire_weaver::EventBuffer::<wire_weaver::NoopRawMutex>::new(&mut event_scratch);
            let mut out = buffer.queue();
            let fut =
                core::pin::pin!(server.process_request_bytes(&[], &mut scratch, &mut out, ()));
            core::mem::size_of_val(&*fut)
        }

        #[cortex_m_rt::exception]
        unsafe fn HardFault(_frame: &cortex_m_rt::ExceptionFrame) -> ! {
            cortex_m_semihosting::debug::exit(cortex_m_semihosting::debug::EXIT_FAILURE);
            loop {}
        }

        #[cortex_m_rt::entry]
        fn main() -> ! {
            // serve() is linked too, as in the flash bins, so this ELF's dispatcher is theirs
            core::hint::black_box(serve(core::hint::black_box(&[])));
            $crate::detail_budget::report(
                serve_reply,
                #[cfg(feature = "flash-async")]
                future_bytes(),
            )
        }
    };
}
pub(crate) use detail_main;
