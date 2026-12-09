# alias_paths_types

> Type aliases over ww_si and standalone_units, used by `tests/alias_paths_api` without depending on their crates

`SessionTime` and `Stamp<T>` alias ww_si's Unix time points, `limits::Timeout` its `Millis`, `Supply` a type of
`standalone_units`, which nothing re-exports.
