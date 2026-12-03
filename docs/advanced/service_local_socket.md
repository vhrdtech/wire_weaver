---
level: advanced
---

# Programs on the same computer

Most [[clients]] of a service on the PC are other programs on the same computer. They reach it on a [[local socket]]: a Unix
domain socket on Linux and macOS, a named pipe on Windows. A local socket tells the [[server]] which user runs the
client, so the service can decide by it ([Who may call](service_access.md)). This page shows how the job queue
listens on one, how it lets in other users, and how it runs on stdio or under systemd.

## A local socket

`LocalSocketIncoming` (feature `local_socket`) accepts programs of the same user. A [[client]] connects with
`ClientConfig::ipc_path`, the same way it reaches a device that another process serves; [the
hub](hub_sharing.md) uses these sockets too.

```rust
--8<-- "examples/job_queue/src/serve.rs:local_socket"
```

`ww_local_socket::listen` makes a socket that only its owner can reach, and the [[listener]] checks the user of every
client again when it accepts it. On Unix the [[peer]] of a [[connection]] is `Peer::Unix` with the client's user, group and
process id. On Windows it is `Peer::Windows` with the client's account (its SID) and process id. The account comes from
the token the pipe gives the server, so it belongs to the connection. A client whose account can't be read, such as one
that opened the pipe anonymously, is refused. Any device name reaches the API of this [[server]], and a client that
asks for the [[hub]]'s own API is refused.

## Letting in other users

`ww_local_socket::listen_with` takes a `PeerPolicy`. The policy sets the modes of the socket file and of its
directory (`dir_with`), and the [[listener]] checks it again for every [[connection]] it accepts:

| Policy | Socket file | Directory | Accepted |
|---|---|---|---|
| `SameUser` (the default, `listen`) | 0600 | 0700 | the server's user |
| `Users { group, uids }` | 0660, group `group` | 0710, group `group` | the server's user and `uids`; every member of `group` when `uids` is empty |
| `Any` | 0666 | 0711 | every local user, their uid passed to the hook |

The job queue serves every member of a group, such as `lp`, on a socket in a directory of its own:

```rust
--8<-- "examples/job_queue/src/serve.rs:group"
```

The kernel checks group membership, supplementary groups included, when a [[client]] opens the socket file. The [[peer]]
credentials carry only the effective group, so the listener can't check it. The socket is bound at 0600 and gets its
group before its mode is widened, so it is never open to the wrong group. Nothing is world-writable unless the policy
is `Any`.

A client of another user's service checks that service's user: `ww_local_socket::connect_to(path, server_uid)`, in a
`ClientConfig::stream` opener. Windows takes `SameUser` only (SRV-90).

## A server on stdio

A [[server]] run as an ssh forced command, or started by its [[client]], serves its stdin and stdout. Its logs then go to
stderr:

```rust
--8<-- "examples/job_queue/src/serve.rs:stdio"
```

The client starts it with `ClientConfig::command("ssh", ["host", "job-queue", "--stdio"])`. The [[peer]] is `Peer::Unix`
with the server's own user, since whoever could start the program is that user. The server ends when its client
leaves.

## Socket activation

Under systemd, a `.socket` unit can own the socket and start the service when the first [[client]] connects. The service
then takes the socket it was passed instead of creating its own. `ww_local_socket::inherited` returns it. It fails
with `ActivationError::NotActivated` when the program was started without one, so the same program also runs by hand:

```rust
--8<-- "examples/job_queue/src/serve.rs:activated"
```

The units of a user service look like this. `FileDescriptorName` is the name that `inherited` looks for; without a
name, `inherited(None, ..)` takes the first socket passed.

```ini
# ~/.config/systemd/user/job-queue.socket
[Socket]
ListenStream=%t/job-queue.sock
SocketMode=0600
FileDescriptorName=api

[Install]
WantedBy=sockets.target

# ~/.config/systemd/user/job-queue.service
[Service]
ExecStart=%h/.cargo/bin/job-queue
```

The socket file and its mode are the unit's, so `SocketMode=0600` keeps other users out. `inherited` checks that the
file lets in no one the policy doesn't. A looser mode, another group or an abstract socket (`ListenStream=@name`,
which has no permissions at all) is refused with `ActivationError::Loose`. A passed socket is taken once per process,
and the programs that the service starts don't inherit it.

## Where to go next

- [UDP and other event loops](service_udp_calloop.md): hosts on the network, and a [[server]] on a calloop loop.
- [Who may call](service_access.md): the [[peer]] of each [[listener]], and a hook that decides each [[request]].
