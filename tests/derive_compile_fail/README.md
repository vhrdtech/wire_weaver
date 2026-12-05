# derive_compile_fail

Compile-fail tests of `wire_weaver_derive`'s bundle and version macros (EVO-91), with trybuild: what `wire_version!`, `source_bundle!` and `own_snapshot!` refuse from their arguments, and `wire_version!()` in a crate that declares no wire line. Each case in `tests/ui/` has the compiler's message beside it in a `.stderr` file. Run with `just test-derive-ui` (part of `just test`); `TRYBUILD=overwrite` writes the messages again. Cases that need a crate's own manifest and source are expansion tests in `wire_weaver_derive` until EVO-92. It depends on `ww_api` only.
