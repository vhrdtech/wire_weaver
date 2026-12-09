# introspect_by_hash

Tests devices built with introspection off (INT-22): they send only their API hashes, and the host finds the bundle by hash. Each test puts the device's bundle in exactly one place (an embedded `ww_snapshots::Set`, a crate's `api_snapshots/bundles/`, the cache) and checks that the dynamic client and `introspect().get()` find it and that calls work. Its API is `introspect_compressed_api`.
