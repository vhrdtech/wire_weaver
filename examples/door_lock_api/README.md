# door_lock_api

> API of the door lock example: one API used through a device and as a plain Rust trait in the same process

The API of a door lock with two doors, used two ways by the `door_lock` example: through a device or service with the
generated client, and in the same process by a plain struct. Its `local` feature (on by default) generates the
`DoorLock` trait (CLT-57) and the `Door` trait of its doors (CLT-58), which both implement. The book's chapter
"The same API in process" is built on it.
