# source_bundle_api

Plain wire types on `w0` with no `#[ww_api_root]`, whose values a file carries with their description. `source_bundle!()` embeds the crate's bundle as `SOURCE_BUNDLE` and `SOURCE_API_HASH` (EVO-89): made from the source when the crate compiles, with the definitions of `exact_units` (through `ww_si`) in-line. `type_bundle!` embeds the bundle of one of its types (EVO-114). Its tests check the embedded bytes against a walk of the same source and that no definition is left out.
