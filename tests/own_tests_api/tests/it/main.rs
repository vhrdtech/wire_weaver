//! `ww_codegen!` in the integration test of the API crate it names (API-77).

use ww_api::prelude::*;
use ww_api::shrink_wrap::DeserializeShrinkWrapOwned;
use ww_self::{ApiBundleOwned, ApiItemKindOwned};

ww_codegen!(own_tests_api::OwnTests, bundle = "with_docs");

/// The bundle generated here has the API's method with its docs.
#[test]
fn bundle_of_the_own_library() {
    let bundle = ApiBundleOwned::from_ww_bytes_owned(&OWN_TESTS_BUNDLE).unwrap();
    let item = &bundle.root.items[0];
    assert_eq!(item.ident, "arm");
    assert!(matches!(item.kind, ApiItemKindOwned::Method { .. }));
    assert_eq!(item.docs, ["Arms the switch, or disarms it."]);
}
