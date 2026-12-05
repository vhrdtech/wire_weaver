//! Compile-fail tests of `wire_weaver_derive`'s bundle and version macros live in `tests/derive_ui.rs`; the cases in
//! `tests/ui/` call them through `ww_api`, which trybuild's projects take from this crate's dependencies.

/// The crate whose macros the cases call.
pub use ww_api;
