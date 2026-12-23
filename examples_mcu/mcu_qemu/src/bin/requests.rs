//! The requests of an API without `std`, an allocator or a client (`client = "requests"`, CLT-117): one buffer of
//! `SLOT_LEN` bytes holds a request, then its answer.
#![no_main]
#![no_std]

extern crate panic_semihosting;

use core::fmt::Write;
use cortex_m_rt::entry;
use cortex_m_semihosting::{debug, hio};
use wire_weaver::prelude::*;
use ww_client_server::Priority;
use ww_client_server::builder::{PlainKind, write_request};
use ww_client_server::request::RequestInfo;
use ww_client_server::util::{Reply, read_reply};

mod api {
    // `unbounded` takes any number of bytes, so the slot is given and not computed
    wire_weaver::ww_codegen!(bounded_api::Bounded, client = "requests", slot_len = 40);
}
use api::SLOT_LEN;
use api::bounded_api_bounded::request::write;

// the slot holds the longest `write` and its answer
const _: () = assert!(matches!(
    (write::Call::REQUEST_MAX_LEN, write::Call::ANSWER_SLOT_LEN),
    (Some(request), Some(answer)) if request <= SLOT_LEN && answer <= SLOT_LEN
));

const SEQ: u32 = 7;

#[entry]
fn main() -> ! {
    let mut stdout = hio::hstdout().unwrap();
    let mut slot = [0u8; SLOT_LEN];

    let args = write::WriteArgs {
        offset: 0x100,
        last: true,
        data: MaxLen::new(RefVec::new_bytes(&[0xAA; 8])).unwrap(),
    };
    let mut args_buf = [0u8; SLOT_LEN];
    let args = PlainKind::Call(args.to_ww_bytes(&mut args_buf).unwrap());
    let request = write_request(&mut slot, SEQ, Priority::NORMAL, &write::path(), args).unwrap();
    writeln!(stdout, "{}: {request:02x?}", write::RESOURCE).unwrap();

    // what a device answers: seq, no error, a value, 8
    slot[..3].copy_from_slice(&[SEQ as u8, 0x80, 8]);
    let (seq, reply) = read_reply(&slot[..3]).unwrap();
    let Reply::Ran(value) = reply else {
        panic!("not a value");
    };
    let stored = <write::Call as RequestInfo>::Output::from_ww_bytes(value).unwrap();
    writeln!(stdout, "answer to {seq}: {stored} bytes stored").unwrap();

    debug::exit(debug::EXIT_SUCCESS);
    loop {}
}
