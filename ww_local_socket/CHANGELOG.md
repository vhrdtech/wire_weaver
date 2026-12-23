# Changelog

## Unreleased

### Features

- Builds for wasm32, where the runtime directory answers `Unsupported` (CLT-56).
- `Peer::sid` on Windows: a named pipe's client is known by its account, read from the token the pipe gives the server; a client whose account can't be read is refused (SRV-71).
- `PeerPolicy::admits_account`, `Refused::Account`; `Sid` re-exported from `wire_weaver` (SRV-71).
- `exists`: whether a socket is at a path without connecting; on Windows a pipe of that name, which has no file (SRV-71).
- `own_account` on Windows: the account this process runs as, which a same-user server checks its callers against (SRV-71).

### Security

- Windows: the pipe's owner and only access entry is this account (no longer `OWNER RIGHTS`, which is Administrators for an elevated process, nor a deny of network logons, which kept out this user's own ssh sessions); remote clients stay rejected (SRV-71).
- Windows: a taken pipe name is refused with `AddrInUse` (`FILE_FLAG_FIRST_PIPE_INSTANCE`), never joined (SRV-71).
- Windows: `connect` opens the pipe at identification level, so a server squatting the name can't act as the client (SRV-71).

### Documentation

- A README.

### Breaking

- `inherited(name, policy)` takes a `PeerPolicy` and refuses a passed socket whose file lets in more (SRV-46).

- The handover messages read from futures-io streams (`futures_util::io::AsyncRead`).
- `Stream` is a futures-io stream (tokio-util `Compat`), with `ReadHalf` and `WriteHalf` from `futures_util::io::AsyncReadExt::split` (TR-19).
- `Preamble`, `Answer`, `Status`, `Target`, `Version`, `Generations`, the preamble constants, `MessageReader` and `MessageWriter` moved to `ww_byte_stream` (TR-19): import them from there.
- Declares `rust-version = "1.99"`: cargo of an older Rust refuses the crate.
- `Preamble` has the new public field `adopt` (CLT-44): struct literals and exhaustive patterns need it (`..`).
- `Preamble` has the new public field `generations` (EVO-23): struct literals and exhaustive patterns need it (`..`).
- `Peer` has the new Unix fields `uid` and `gid` (SRV-12): struct literals and exhaustive patterns need them.

### Features

- `PeerPolicy` (same user, a group with a uid list, any user), `listen_with`, `dir_with` and `connect_to` (SRV-46).

- `inherited` (SRV-12, Unix): the listening socket systemd socket activation passed (`LISTEN_FDS`), by `FileDescriptorName=`.
- Preamble trailer entry `TAG_GENERATIONS` (EVO-23, `Preamble::generations`, `with_generations`, `Generations`): the client's framer, link, shrink_wrap and API model generations, the bytes of its link hello; a later client's longer entry is read for its first four. A hub before it skips the entry. `Status::Versions` reads "versions or generations are not served".
- Preamble trailer entry `TAG_ADOPT` (`Preamble::adopt`, `with_adopt`): the tunnel of a program whose live link the hub adopted (CLT-44) names the adoption's id. A hub before it skips the entry.
- `HandoverRequest` / `HandoverAnswer` (CLT-43): what a program asks a direct holder of a device on the holder's socket,
  frozen like the preamble: `"WWHO"`, version (1), op (`Op::HandToHub`) or status (`HandoverStatus::Released`,
  `Refused`, `Failed`), and the preamble's skippable trailer, whose `TAG_META` entries carry the sender's client
  metadata. `files::HOLDERS_DIR` also holds the holders' sockets.

- Preamble version 2 (SRV-30): a trailer after the key, `| trailer_len: u16 LE | entries |` of `| tag | len | value |`, that a reader skips where it doesn't know an entry; later fields only come as new entries. `TAG_LINK_VERSION` and `TAG_API_MODEL_VERSION` carry the client's `ww_link` and `ww_client_server` versions (`Version`, `Version::is_compatible` by Cargo's SemVer rule); `Preamble::with_versions`, `Preamble::link_version` / `api_model_version` (None for version 1), `Preamble::v1()` for a hub that reads only version 1. `Preamble::read` takes versions 1 and 2, `PREAMBLE_VERSION` is 2, `PreambleError::TrailerTooLong`.
- `Status::Lent` (5): the preamble's answer for a device the hub lent to a program outside it (SRV-32), and `DISCONNECT_LENT`, the `DisconnectReason::Other` code its tunnels are closed with then.
- `files::OPENS_DIR` (the open counter of each device) and `files::HUB_LOG` (stderr of a hub a client started), CLT-39.

- New crate (TR-16): WireWeaver over local sockets. `runtime_dir()` (the per-user `ww` directory, created 0700 and
  refused when someone else owns it), `listen` / `connect` (a Unix socket on Linux and macOS, a named pipe on Windows,
  user-only: socket 0600, pipe DACL for the owner only and no network logons; the other end's user is checked on
  both sides), the hub `Preamble` / `Answer` (`WWHB`, frozen), and `MessageReader` / `MessageWriter`
  (`len: u32 LE | kind | payload`, cancel-safe; the reader takes a batch of messages with one read). Feature `socket` (default) has everything but `runtime_dir` and
  `files`, so the lock files of `wire_weaver_client::holders` share the runtime dir without pulling in sockets.
