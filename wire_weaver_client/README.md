# wire_weaver_client

> The std client runtime: event loop, Commander, the dynamic client and property observation

The `std`-side runtime a generated client depends on: the event loop, `Commander`, the dynamic client (`facade`,
its quantities from `ww_quantity`) and property observation (`observe`). Host transports (USB, RTT (real-time
transfer), WebSocket, UDP, local socket, in-process, the ww hub) are `Transport` implementations behind their own
feature (`usb`, `rtt`,
`ws`, `udp`, `local_socket`, `in_process`, `hub`), selected by a generated client's `ClientConfig`. There is no
`no_std` client yet (CLT-14); `client = "requests"` gives firmware the requests alone (CLT-117).

The features `usb`, `clock_sync` and `hub` are on by default. With `hub`, `connect()` reaches a device that another
program's hub holds through that hub, instead of failing because the device is busy.

API snapshots a device leaves out are looked for on this machine. A fetch from crates.io or the crate's repository,
with its TLS stack, is the `snapshot_fetch` feature, off by default.

See the [main repo](https://github.com/vhrdtech/wire_weaver) for the full picture and
[documentation](https://vhrdtech.github.io/wire_weaver) for the step-by-step guide.
