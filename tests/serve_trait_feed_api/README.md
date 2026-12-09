# serve_trait_feed_api

> Test API of counted and reliable streams in a local trait (CLT-77), used by `tests/serve_trait`

`changes` is a counted stream and `progress` a reliable one returning a `Result`: the local trait `Feed` gives their
items as `wire_weaver::stream::Positioned` and continues them with `changes_resume` and `progress_resume` from a
`Cursor`.
