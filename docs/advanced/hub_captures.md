---
level: advanced
---

# Captures and who holds a device

Programs that share devices need to know who is on the other end. This chapter covers three things the [[hub]] and
the [[client]] library keep for that.

The [[client meta]] is what a program says about itself when it connects. The lock files say which program holds
which device. [[Hub captures|hub capture]] record a device's traffic through the hub. The chapter builds on
[Sharing a device](hub_sharing.md) and [Claims](hub_claims.md).

## Who connects: client meta

A device, a log or a list of holders is more useful when it can say who is on the other end of a link. It can then
show "`ww`, pid 4711, started by roman on pc1, a command line tool" instead of "a host". So every [[client]] tells
the device who it is in link setup. This [[client meta]] is an optional field of the link setup message, and the
[[hub]] and the lock files show the same fields.

Nothing decides on it, with one exception below: it is free text for people, not authentication, and a client can say
what it likes.

| Field | Meaning | Default |
|---|---|---|
| `program` | program name | the running executable's file name, without `.exe` |
| `app_version` | the program's version, free text | empty |
| `label` | a name the user gave this client | empty |
| `kind` | `Cli`, `Gui`, `Notebook`, `Service`, `Hub` or `Test` | `Cli` when the parent process is a shell, else `Unknown`; Python sets `Notebook` |
| `pid` | process id | this process |
| `user` | login name | `$USER`, `$LOGNAME` or `$USERNAME` |
| `host` | the PC's host name | the PC's host name |
| `purpose` | what the program does with the device, such as "DFU update" | none |
| `instance_id` | a random number per client object, shared by all its connections | picked when the `ClientMeta` is made |

`ClientConfig::client_meta(meta)` sets it, and every field not set is filled in. The sweep of the shared bench sets
its purpose and gives clones of one `ClientMeta` to both its clients:

```rust
--8<-- "examples/shared_bench/examples/sweep.rs:main"
```

The instance id is picked when `ClientMeta::new()` runs, so every [[connection]] made with clones of one meta shares
it. That is the exception. A [[claim]] belongs to an instance id ([Taking a claim](hub_claims.md#taking-a-claim)), and
every connection that carries it may use the claimed [[resource]]. The viewer lists programs by their instance id for
the same reason. Each of a program's connections is a client of its own to the hub.

Long values are cut, names to 48 bytes, so the message stays small. A device with a tiny receive buffer gets a short
form. One that can't take even that gets none, so a connection never fails because of its meta.
`no_client_meta()` sends nothing.

On the device, `ww_device::DeviceLink::peer_meta()` returns the last host's meta, cut to fit about 90 bytes of RAM, or
`None` for a host that sent nothing. It is set before the link reports `LinkEvent::Up`, so firmware that logs who
connected reads it there.

The field was added to the link setup message with `#[default = None]`, so devices and hosts built before it
understand those built after, both ways. Its kind has `future_version = Newer`, so a kind added later decodes as
`Newer`.

## Who holds a device

Every program that links `wire_weaver_client` and opens a USB interface or a [[debug probe]] writes a lock file first,
with a [[hub]] or without. The files live in `holders/` in the runtime directory, which only the user can reach, as
[Who can connect](hub_sharing.md#who-can-connect) explains.

A lock file is named after the device's [[device key]]. A USB serial number is a string the device chose, so the device
key is untrusted input. In the file name, every byte but lower-case letters, digits and `-` becomes `_` and its hex
value. Two device keys never share a file, also on a filesystem that ignores case. A device with a crafted serial thus
can't make another one look held.

Before it takes the USB interface or attaches the probe, the holder takes an exclusive OS lock on the file
(`File::try_lock`). It keeps the file open while it holds the device. The OS releases the lock when the process
exits, cleanly or not, so a lock never outlives its program. The file's content is a few `key = value` lines:

```text
key = usb:046d:c52b:ABCD1234:0
pid = 4821
program = pw
exe = /home/user/.cargo/bin/pw
mode = direct
since = 1771234567
ww_version = 0.5.0
kind = Cli
user = roman
host = pc1
label =
purpose =
instance_id = 9318842301562216747
handover = /run/user/1000/ww/holders/usb_046d_c52b_ABCD1234_0.sock
```

`mode` is `direct` for a program and `hub` for the hub. `kind` to `instance_id` are the holder's [[client meta]].
`handover` is its socket for a [polite handover](hub_handover.md#polite-handover). A reader ignores lines it doesn't
know and reads the content only after it found the lock held, never from the content alone.

A program refused because another one holds the device says who, from the holder's lock file:

```text
device is already open by another WireWeaver program or connection; held by pw, pid 4711, Cli, roman@pc1, direct,
since 14:02:03 UTC; to share a device between programs, let the ww hub hold it: `ww hub take`, or WW_HUB=prefer for
both programs (a hub comes with `ww`: cargo install wire_weaver_cli)
```

A program that doesn't speak WireWeaver, such as probe-rs or `minicom`, writes no lock file. On Linux the busy error
then scans `/proc/*/fd` for the process that has the device's node open and names it. On other platforms it says
"another program".

`wire_weaver_client::holders::holder_of(key)` answers for one device, and `holders::list()` for every device held now.
The hub's device list and `ww hub who` build on them, and `ww hub who` works without a hub.

## Captures

A [[hub]] records the links of the devices it holds while a program asks it to, through the group `captures` of its
API. It taps a device only while a [[hub capture]] of it exists, opening the device for that if needed. It records
sessions, the link going up and down, [[frames|frame]] and messages both ways. For each [[request]] it forwards, it
records which program sent it under which seq. A hub capture reads traffic and changes nothing on the device, so it
needs no [[claim]].

The hub keeps no records itself: the program that hosts it passes a capture host in `HubConfig::captures`. The `ww`
of the ww_tools repository and the Python package pass one. A hub hosted by a test or an example doesn't, and
answers `CaptureError::NotAvailable`, naming itself. `ww hub status` says beforehand whether the hub records.

| Call | What it does |
|---|---|
| `start(key, options)` | records the device; several programs share one capture, with what to record united |
| `stop(id)` | ends this program's part; the capture ends with the last part |
| `save(id, path)` | writes what is in the hub's RAM, then everything after, to a new file, until the capture ends |
| `discard(id)` | ends the capture for everyone and drops what is in RAM; a saved file stays |
| `set_ram_max(id, bytes)` | the capture's RAM limit while unsaved, 32 MiB by default |
| `captures(after)` | lists the captures, one message's worth at a time |
| `watch(id, pressure)` | reads the capture as it grows, on the stream `watches[w].records` |

A capture ends with the last [[connection]] of the last program that has a part in it. A program that records a long run
thus stays connected.

A watch reads with a pressure policy. `RealTime` skips to the newest records when it falls too far behind, and marks the
skipped records with a `Gap` entry. `Everything` reads in order as fast as the program takes it, with a `Gap` entry for
what the capture dropped at its RAM limit. The device's [[event loop]] in the hub never waits for a watch.

A capture lives in the hub: nothing of it survives a hub restart or a [[handover]] unless it was saved.

### Trust and limits

Every [[connection]] runs as the [[hub]]'s own OS user, so a capture gives a program nothing it couldn't record itself.
Some calls still need care:

- `save` writes as the hub's user at a path another process chose. The path must be absolute, without `.` or `..`, in
  an existing directory, and must name no existing file or symlink. The file is created with mode 0600, since a
  capture can hold secrets, and never overwrites anything.
- The id of an [arming](arming.md) proves which program has a level. Recorded messages have it blanked, so two programs'
  armings look like one program's in a replay. Raw frames are recorded as they were sent and contain the ids: treat a
  capture with frames as a secret while a level in it is armed.
- What each caller may do is one allow-list in the hub, deny by default. `discard` and `set_ram_max` need a part in
  the capture, so one program never drops or shrinks another's capture. A [[client]] of kind `Hub` may only `start` and
  `stop`, and only a few captures.
- Both checks rest on what a client says of itself: its instance id and its kind. That holds between programs of one
  OS user, the only ones the socket lets in.
- Every list and string of the captures API is bounded by a `const` of `ww_hub_api`, checked when decoded.
- A capture host that panics doesn't take the hub with it. Its tap is dropped from the link, the link goes on, and
  `captures()` lists the capture as broken.

## Where to go next

- [The hub's API](hub_sharing.md#the-hubs-api): the registry that lists devices, holders and [[clients|client]].
- [Capturing traffic](tap.md): the link tap a [[hub capture]] is made with.
- [Firmware update](../std_library/ww_dfu.md): the next part, the [[standard library]] in depth, starts with `ww dfu`,
  which takes the whole device through the [[hub]].
