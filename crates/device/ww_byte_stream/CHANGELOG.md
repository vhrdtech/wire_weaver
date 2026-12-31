# Changelog

## Unreleased

### Fixes

- `MessageReader` and `WsReader` allocate for bytes received, never for a length a peer only claims (SRV-107).

### Features

- Feature `connect`: `connect::tcp` and `connect::spawn` open a TCP connection or a started command's pipes; not on `wasm32` (CLT-56).
- `MessageReader::received`, `WsReader::received`: bytes read so far, those of a message still coming in included (SRV-120).
- `DISCONNECT_OVERRUN`: the disconnect reason of a tunnel whose device sent more than the hub holds (SRV-113).
- `DISCONNECT_MOVED`: the disconnect reason of a tunnel whose program took the device into its own process (CLT-97).
- `Answer::parse` reads a preamble answer from bytes without IO, for readers whose wait may be dropped (SRV-78).
- WebSocket framing `ws` (feature `ws`): `Upgrade`, `refuse`, `WsReader`, `WsWriter`, and `ws::medium` with `device` (TR-19).
- `medium` (feature `device`): one connection on a byte stream as a `ww_device` medium, `StreamTx` and `StreamRx`.
- `MessageReader`, `MessageWriter`, `Preamble::read` and `Answer::read` take futures-io streams, no tokio needed; `MessageWriter::close` replaces `shutdown`.
- Preamble target `Target::Service(name)` (TR-19): one listener serves several APIs; statuses `UnknownTarget`, `UnknownService` and `Busy`.
- New crate (TR-19): `Preamble`, `Answer`, `MessageReader` and `MessageWriter` moved here from `ww_local_socket`.
