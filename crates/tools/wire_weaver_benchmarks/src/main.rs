//! `authorize_bench`: what an [Authorized] hook costs a call in the same process, and what reading the call's
//! arguments adds (SRV-93).

use door_lock::{CODE, LocalDoorLock};
use door_lock_api::DoorLock;
use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wire_weaver::CallContext;
use wire_weaver::authorize::{Authorized, Resource, Verdict, from_fn};

/// Calls per round.
const CALLS: u32 = 200_000;
/// Rounds per variant; the fastest counts.
const ROUNDS: u32 = 7;

/// The fastest of [ROUNDS] rounds of [CALLS] calls of `call`, per call.
fn time<F: Future>(mut call: impl FnMut() -> F) -> Duration {
    (0..ROUNDS)
        .map(|_| {
            futures_lite::future::block_on(async {
                let start = Instant::now();
                for _ in 0..CALLS {
                    black_box(call().await);
                }
                start.elapsed() / CALLS
            })
        })
        .min()
        .expect("at least one round")
}

/// The door lock's model, as its server sends it.
fn model() -> Arc<ww_self::ApiBundleOwned> {
    use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned as _;
    let bytes = ww_self::compressed::bundle_bytes(&door_lock::server::api_impl::WW_SELF_BYTES)
        .expect("the server's own model unpacks");
    Arc::new(
        ww_self::ApiBundleOwned::from_ww_bytes_owned(&bytes)
            .expect("the server's own model decodes"),
    )
}

fn main() {
    let cx = CallContext::local();
    let lock = LocalDoorLock::new("bench");
    let ignores = Authorized::new(
        LocalDoorLock::new("bench"),
        from_fn(|_: &CallContext, _: &Resource<'_>| Verdict::Allow),
    );
    let bytes = Authorized::new(
        LocalDoorLock::new("bench"),
        from_fn(|_: &CallContext, resource: &Resource<'_>| {
            black_box(resource.payload.map(|p| p.bytes()));
            Verdict::Allow
        }),
    );
    let text = Authorized::new(
        LocalDoorLock::new("bench"),
        from_fn(|_: &CallContext, resource: &Resource<'_>| {
            black_box(resource.payload_text(1024)).expect("unlock's arguments render");
            Verdict::Allow
        }),
    )
    .with_api(model());
    let rows = [
        ("the implementation itself", time(|| lock.unlock(&cx, CODE))),
        (
            "Authorized, the hook doesn't read the arguments",
            time(|| ignores.unlock(&cx, CODE)),
        ),
        (
            "Authorized, the hook reads their bytes",
            time(|| bytes.unlock(&cx, CODE)),
        ),
        (
            "Authorized, the hook renders them as text",
            time(|| text.unlock(&cx, CODE)),
        ),
    ];
    println!("door lock unlock, {CALLS} calls, fastest of {ROUNDS} rounds, per call:");
    for (what, per_call) in rows {
        println!("{:>8} ns  {what}", per_call.as_nanos());
    }
}
