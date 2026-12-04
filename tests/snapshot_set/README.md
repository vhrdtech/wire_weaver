# snapshot_set

Tests `snapshot_set!` (EVO-90): the set the macro embeds while the test compiles holds the snapshots and superseded definitions of every crate in the workspace's `Cargo.lock` that has an `api_snapshots/`, with the bytes `ww_snapshots::build::set_files` reads from them, and resolves a definition with nothing else at hand.
