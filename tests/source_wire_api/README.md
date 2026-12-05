# source_wire_api

Plain wire types on `w1.2`, a stable wire line, with no `#[ww_api_root]`. `source_bundle!()` gives `SOURCE_WIRE` beside `SOURCE_BUNDLE` and `SOURCE_API_HASH` (EVO-91): the wire version its `Cargo.toml` declares, of the type a tape's `TypeRef::wire` takes. Its test checks the constant against the declared line and the walk `ww api check` makes; `tests/source_bundle_api` checks the same on `w0`.
