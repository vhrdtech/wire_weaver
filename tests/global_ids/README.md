# global_ids

Checks the `ww_global` registry against this repository (API-20, SRV-61), see `tests/stdlib_traits.rs`:

- every public trait of the framework crates `ww_client_server` and `ww_timebase` has an id;
- every trait id naming a crate of this repository, test fixtures included, names a public trait that exists.
