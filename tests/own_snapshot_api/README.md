# own_snapshot_api

Plain wire types on `w0`, the design line, with no `#[ww_api_root]`: the shape of a crate whose values a file or a message carries with their description. `own_snapshot!()` embeds the crate's saved snapshot as `SNAPSHOT_BUNDLE` and `SNAPSHOT_API_HASH` (EVO-86). `tests/own_snapshot` checks the embedded bytes.

`WW_API_SAVE=1 cargo test -p own_snapshot_api --test evolution` saves the snapshot again after a change.
