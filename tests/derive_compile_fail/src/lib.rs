//! Compile-fail tests of `wire_weaver_derive`'s bundle and version macros and of `#[derive(Settings)]` live in
//! `tests/derive_ui.rs`; the cases in `tests/ui/` call them through `ww_api` and `ww_settings`, which trybuild's
//! projects take from this crate's dependencies.

/// The crate whose bundle and version macros the cases call.
pub use ww_api;
/// The crate whose `#[derive(Settings)]` the cases call.
pub use ww_settings;
