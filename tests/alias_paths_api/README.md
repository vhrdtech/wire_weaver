# alias_paths_api

> Test API naming types only through aliases of another crate, its local trait reached by path, used by `tests/serve_trait`

Every type of `SessionsApi` is an alias of `alias_paths_types` whose right-hand side names `exact_units` or
`standalone_units`. This crate depends on neither: its local trait `Sessions` and `SessionsByPath` compile only
because generated code names those types by their aliases (API-45).
