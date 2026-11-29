# dissector_api

> API of the packet dissector example: flows a host finds by their key instead of their index

An API-only crate (`no_std` by default, `std` feature for owned types). It declares `Dissector`: an array of flows
keyed by protocol, endpoints and first-seen time, and an array of capture detectors keyed by name. The book's chapter
"Keyed arrays" includes its source. The `dissector` crate holds the simulated device and the client.
