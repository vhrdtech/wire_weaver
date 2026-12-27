//! Compile-fail tests of `wire_weaver_derive`'s bundle and version macros and of `#[derive(Settings)]` live in
//! `tests/derive_ui.rs`; the cases in `tests/ui/` call them through `ww_api` and `ww_settings`, which trybuild's
//! projects take from this crate's dependencies.
//!
//! A `#[safe(..)]` value out of its property's bounds (API-85) is a doctest here and no case: the message names the
//! file of `exact_units` that checks the bounds, which differs on every PC. `#[ww_trait]` puts the value into a const
//! of the property's type, `SUPPLY_SAFE_VOLTAGE_LOST: Voltage`. The largest value the type takes compiles:
//!
//! ```
//! use lifecycle_api::{SUPPLY_SAFE_VOLTAGE_LOST, Voltage};
//! const LOST: Voltage = Voltage::bounded(5000);
//! assert!(SUPPLY_SAFE_VOLTAGE_LOST < LOST);
//! ```
//!
//! The next one, in the same lines, does not:
//!
//! ```compile_fail,E0080
//! use lifecycle_api::{SUPPLY_SAFE_VOLTAGE_LOST, Voltage};
//! const LOST: Voltage = Voltage::bounded(5001);
//! assert!(SUPPLY_SAFE_VOLTAGE_LOST < LOST);
//! ```
//!
//! Two more are no cases because the error comes only once the server is built: a constant answer (SRV-121) of a type
//! without a length of its own, inside a `Result` and in a server with multi requests. The first one builds:
//!
//! ```
//! use wire_weaver::{Encoded, RpcResult, shrink_wrap::BufWriter};
//! use ww_client_server::dispatch::{Dispatch, reply_call};
//! fn reply(wr: &mut BufWriter<'_>, d: &Dispatch<'_, false>, name: Encoded<&'static str>) {
//!     reply_call::<false, &str, core::convert::Infallible, _>(wr, d, RpcResult::Ready(name));
//! }
//! reply as fn(&mut BufWriter<'_>, &Dispatch<'_, false>, Encoded<&'static str>);
//! ```
//!
//! ```compile_fail,E0080
//! use wire_weaver::{Encoded, RpcResult, shrink_wrap::BufWriter};
//! use ww_client_server::dispatch::{Dispatch, reply_call};
//! fn reply(wr: &mut BufWriter<'_>, d: &Dispatch<'_, true>, name: Encoded<&'static str>) {
//!     reply_call::<true, &str, core::convert::Infallible, _>(wr, d, RpcResult::Ready(name));
//! }
//! reply as fn(&mut BufWriter<'_>, &Dispatch<'_, true>, Encoded<&'static str>);
//! ```
//!
//! ```compile_fail,E0080
//! use wire_weaver::{Encoded, Error, RpcResult, shrink_wrap::BufWriter};
//! use ww_client_server::dispatch::{Dispatch, reply_call_result};
//! fn reply(wr: &mut BufWriter<'_>, d: &Dispatch<'_, false>, name: Encoded<&'static str>) {
//!     let name: Result<_, Error<'_, u8>> = Ok(name);
//!     reply_call_result::<false, &str, u8, _, _>(wr, d, RpcResult::Ready(name));
//! }
//! reply as fn(&mut BufWriter<'_>, &Dispatch<'_, false>, Encoded<&'static str>);
//! ```

/// The crate whose bundle and version macros the cases call.
pub use ww_api;
/// The crate whose `#[derive(Settings)]` the cases call.
pub use ww_settings;
