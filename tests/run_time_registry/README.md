# run_time_registry

An API built at start with `ww_registry` (SRV-123), end to end: served as the whole device, by a sketch of `ww_sketch` beside a blocking loop (SRV-125), and by the C interface of `ww_registry_c` (SRV-126). The C and C++ sources in `c/` are built by `build.rs`.
