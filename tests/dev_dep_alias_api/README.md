# dev_dep_alias_api

> Test API whose local trait names aliased types, the crate they expand to a dev-dependency only

`Clock` names its types by aliases of `alias_paths_types` that expand to `ww_si` and `exact_units` types. This crate
has `ww_si` only as a dev-dependency, which is linked into its tests, examples and benches but not into its library.
The local trait `Clocks`, generated into the library, therefore names the types by their aliases, never through
`ww_si`. The integration test builds the library without its dev-dependencies and serves the trait.
