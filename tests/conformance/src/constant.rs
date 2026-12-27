//! An answer made at build time (SRV-121) against the ordinary one, for every type with a borrowed form: the
//! dispatcher writes the same bytes from a [Encoded] as from the value, as the answer of a call or a read, and for an
//! `Unsized` type also inside a `Result` and as an element of a multi request.

use core::any::type_name;
use wire_weaver::Encoded;
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::wire_hash::WireHash;
use ww_client_server::dispatch::{Answer, Dispatch, WrAction, reply_answer, reply_value};
use ww_client_server::{PathKind, Request, RequestKind};

/// The envelopes of the protocol hold a hand-written encoder (`UVlq32Backfill`). No resource answers one.
const ENVELOPES: [&str; 2] = [
    "ww_client_server::Event<'_>",
    "ww_client_server::Request<'_>",
];

/// The bytes `reply` writes after the bits `lead`. At the root that is the `Ok` of an event's `result`: with the event
/// kind's nibble after it, the value starts at a byte.
fn written<const MULTI: bool>(
    len: usize,
    lead: &[bool],
    reply: impl FnOnce(&mut BufWriter<'_>, &Dispatch<'_, MULTI>) -> WrAction,
) -> Vec<u8> {
    let request = Request {
        seq: UVlq32Backfill(1),
        priority: wire_weaver::Priority::NORMAL.to_wire(),
        context: Default::default(),
        path_kind: PathKind::absolute(&[]),
        kind: RequestKind::Read,
    };
    let mut buf = vec![0u8; len * 2 + 128];
    let mut wr = BufWriter::new(&mut buf);
    for &bit in lead {
        wr.write_bool(bit).expect("the bit fits");
    }
    let d = Dispatch {
        request: &request,
        path: &[],
        before: wr.save_state(),
        in_multi: MULTI,
    };
    assert_eq!(reply(&mut wr, &d), WrAction::WrittenOk);
    wr.finish_and_take().expect("the reply fits").to_vec()
}

/// Answers with `value` and with its bytes, as a build script makes them.
///
/// # Panics
///
/// When the two answers differ, or a type that a resource can answer has no wire hash.
pub fn check<T: SerializeShrinkWrap + WireHash>(value: &T) {
    let ty = type_name::<T>();
    let mut buf = vec![0u8; 1 << 16];
    let Ok(bytes) = value.to_ww_bytes(&mut buf) else {
        return; // the case is a value that is read only
    };
    let len = bytes.len();
    let bytes: &'static [u8] = bytes.to_vec().leak();
    let Some(hash) = T::WIRE_HASH else {
        assert!(ENVELOPES.contains(&ty), "{ty} has no wire hash");
        return;
    };
    let encoded = Encoded::<T>::from_build_script(bytes, hash);

    assert_eq!(
        written::<false>(len, &[true], |wr, d| reply_answer::<_, T, _>(
            wr, d, value, 0
        )),
        written::<false>(len, &[true], |wr, d| reply_answer::<_, T, _>(
            wr, d, &encoded, 0
        )),
        "{ty}: the answer of a call or a read"
    );
    if !matches!(T::ELEMENT_SIZE, ElementSize::Unsized) {
        return; // refused at compile time in the two places below, see tests/derive_compile_fail
    }
    let raw = encoded.raw();
    for lead in [&[][..], &[true], &[true; 4]] {
        assert_eq!(
            written::<true>(len, lead, |wr, d| reply_value(wr, d, value, 0)),
            written::<true>(len, lead, |wr, d| reply_value(wr, d, raw, 0)),
            "{ty}: in a multi request, after the bits {lead:?}"
        );
    }
    let value: Result<_, &u8> = Ok(Answer::<T>::nested(value));
    assert_eq!(
        written::<false>(len, &[true], |wr, d| reply_value(wr, d, &value, 0)),
        written::<false>(len, &[true], |wr, d| reply_value(
            wr,
            d,
            &Ok::<_, &u8>(raw),
            0
        )),
        "{ty}: in a Result"
    );
}
