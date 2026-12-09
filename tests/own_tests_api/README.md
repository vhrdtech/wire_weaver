# own_tests_api

An API crate whose integration test (`tests/it`) calls `ww_codegen!(own_tests_api::OwnTests, bundle = "with_docs")` itself. A package never depends on itself, so the walker takes a dependency named as the package's own library for the package (API-77). The test reads the bundle back and checks its items and docs.
