//! What `wire_version!`, `source_bundle!`, `own_snapshot!` (EVO-91), `type_bundle!` (EVO-114),
//! `#[derive(Settings)]` (EVO-99), `#[ww_api_root(..)]` (API-80), `ww_codegen!(.., slot_len = "auto")` (CLT-117),
//! a server without the driver of a level's steps (SRV-118) or without `observe_state()` (SRV-132) and a constant answer (SRV-121) refuse at compile time,
//! and what a wrong `#[safe]` value says (API-85).
//!
//! trybuild builds each case in a project of its own, whose generated `Cargo.toml` has no
//! `[package.metadata.wire_weaver]` and no crate source: it covers wrong arguments and a crate that declares no wire
//! line. Cases that need a declared line or a source tree are expansion tests in `wire_weaver_derive` and
//! `ww_settings_derive` (EVO-92).

/// trybuild builds the crates again in its own target directory, minutes on a clean checkout: more than nextest's
/// hang limit, so this runs through `just test-derive-ui` (part of `just test`) with plain `cargo test`.
#[test]
#[ignore = "run by `just test-derive-ui`"]
fn derive_ui() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/*.rs");
}
