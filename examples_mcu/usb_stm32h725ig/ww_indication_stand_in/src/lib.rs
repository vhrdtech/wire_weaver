//! Stand-in for `ww_indication` of ww_stdlib. `bedrock_led` names it behind its feature `ww-indication`, which this
//! firmware leaves off, so it is resolved and never compiled.
#![no_std]
#![forbid(unsafe_code)]

compile_error!("bedrock_led's feature ww-indication needs the real ww_indication: remove the [patch] of this crate");
