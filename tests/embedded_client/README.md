# embedded_client

Tests `client = "embedded", use_async = false` (CLT-14), the client one board calls another with: the generated client
of `embedded_client_api` and `ww_device::client::blocking` against a generated server, over packets on a simulated line.

Covers calls, reads, writes and commits, own and common errors, `Queued`, timeouts, late answers, a lost packet, a
device of another wire line or revision, disconnects and connecting again. The requests are compared byte for byte with
those of the PC client.
