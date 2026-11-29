# door_lock

> One door lock API used through the generated client and by a plain local struct, with one call site

- `LocalDoorLock` implements the `DoorLock` trait of `door_lock_api` directly: no server, no serialization.
- `client::DoorLockClient`, the generated client, implements the same trait (`impl_local_trait`).
- `visit` is written once against `DoorLock` and runs against both; `pick` does the same through `Arc<dyn DoorLockDyn>`.
- `server::DoorLockServer` serves one shared `LocalDoorLock` with every handler generated (`serve_trait`).

The book's chapter "The same API in process" is built on it. Run its tests with `cargo nextest run -p door_lock`.
