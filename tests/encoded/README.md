# encoded

Tests constant answers made at build time (SRV-121): `build.rs` encodes them, `src/lib.rs` serves them.

The same API is served with values and with ready bytes, by sync and async servers, with and without multi requests. Every reply must have the same bytes.
