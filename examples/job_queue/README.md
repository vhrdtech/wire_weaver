# job_queue

> A print queue served on the PC to many programs at once, on wire_weaver_server

- `Queue` is the service: jobs, holds, a paused flag and the news every connection hears through a `Fanout`.
- `backend::QueueBackend` is one connection's server: hand-written handlers, the peer's uid deciding who cancels a job, observed `paused`, the `printed` stream as a pump, and `end` releasing the client's hold.
- `serve` has one function per listener: in process, local socket, a group's socket, socket activation, stdio, TCP with a second service, streams the program accepted, UDP.
- `access::policy` is the authorization hook: reads only from the network, and a person's approval before `clear`.

The book's chapter "A service on the PC" is built on it. Run its tests with `cargo nextest run -p job_queue`.
