//! The library of `dev_dep_alias_api`, built as this test's dependency without its dev-dependencies, generates
//! `Clocks` naming its types by their aliases; this test names the same types through `ww_si`.

use dev_dep_alias_api::Clocks;
use futures_lite::future::block_on;
use wire_weaver::CallContext;
use wire_weaver::call::Error;
use ww_si::Millis;
use ww_si::origins::UnixMicros;

/// Adds the timeout to the start.
struct Wall;

impl Clocks for Wall {
    async fn after(
        &self,
        _cx: &CallContext,
        at: UnixMicros<u64>,
        timeout: Millis<u16>,
    ) -> Result<UnixMicros<u64>, Error> {
        Ok(UnixMicros::from_raw(
            at.raw() + u64::from(timeout.get()) * 1000,
        ))
    }
}

/// The aliases of the library's trait and the `ww_si` types of the test are the same types.
#[test]
fn local_trait_takes_the_types_the_aliases_name() {
    let ended = block_on(Wall.after(
        &CallContext::local(),
        UnixMicros::from_raw(1_000_000),
        Millis::new(250),
    ))
    .unwrap();
    assert_eq!(ended.raw(), 1_250_000);
}
