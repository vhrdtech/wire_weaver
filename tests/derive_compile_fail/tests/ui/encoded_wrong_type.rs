//! A method and a property that answer `u16`, their handlers give the bytes of a `u8` (SRV-121).
use wire_weaver::{Encoded, GetResult, RpcResult, shrink_wrap::BufWriter};
use ww_client_server::dispatch::{Dispatch, reply_call, reply_get_common};

type NoDetail = core::convert::Infallible;

fn method(wr: &mut BufWriter<'_>, d: &Dispatch<'_, false>, level: Encoded<u8>) {
    reply_call::<_, u16, NoDetail, _>(wr, d, RpcResult::Ready(level));
}

fn property(wr: &mut BufWriter<'_>, d: &Dispatch<'_, false>, level: Encoded<u8>) {
    reply_get_common::<_, u16, NoDetail, _>(wr, d, GetResult::Value(level));
}

fn main() {}
