//! The server of `qemu-flash-calls8` in the image of a request table (feature `table-server`): firmware that is a client
//! too, so what both use (`memcpy`, the formatting of a panic) is linked anyway.

use crate::flash_budget::black_box;
use wire_weaver::prelude::*;

flash_budget_server_impl!(Calls8);

impl ServerState {
    base_handlers!();
    calls!(x0, x1, x2, x3, x4, x5, x6, x7,);
}

/// Serves one request.
pub fn run() {
    let mut request = [0u8; 64];
    black_box(serve(black_box(&mut request[..])));
}
