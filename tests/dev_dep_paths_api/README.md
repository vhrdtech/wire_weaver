# dev_dep_paths_api

Wire types of a crate with `ww_api` as a dependency and `ww_version` only as a dev-dependency. `source_bundle!()` and `wire_version!()` in its library name `ww_version` through `ww_api`: a dev-dependency is linked only into tests, examples and benches, so code naming it directly fails the library's normal build. The integration test builds the library that way and checks `SOURCE_WIRE` and `WIRE` against the declared line.
