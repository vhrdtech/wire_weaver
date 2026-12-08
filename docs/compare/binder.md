---
level: basic
---

# WireWeaver and Binder

Binder is the inter-process communication system of Android. Apps, system services and hardware drivers call each other
through it, and a kernel driver carries every call from one process to another. Its design comes from OpenBinder, which
ran on BeOS and Palm OS before Android adopted it. Binder and WireWeaver both generate code from an interface definition
and both let that interface grow, but they connect different things. Binder connects processes on one Linux kernel, and
WireWeaver connects a host to a device over a link.

## What each one is

A Binder interface is written in AIDL, the Android Interface Definition Language, and generated for Java, C++ or Rust. A
call goes into the kernel driver, which copies the request once, straight into memory that the receiving process has
mapped. A thread from the receiver's pool runs the call, and the caller waits for the reply unless the method is
`oneway`. Calls can also pass references to objects and file descriptors from one process to another.

A WireWeaver API is a Rust trait with [[method]], [[property]], [[stream]] and [[sink]] items. One macro generates the
device's [[server]] and the host's [[client]]. The server runs in `no_std` Rust without an allocator, and the messages
travel over USB, a network or a [[debug probe]] in [[ShrinkWrap]], WireWeaver's [[wire format]].

## Side by side

| | Binder | WireWeaver |
|---|---|---|
| Purpose | Calls between processes on one device | Calls between a host and a device, or between programs on a PC |
| Where the server runs | Linux with the Binder driver, which needs an MMU | A microcontroller, `no_std` and without an allocator; also a PC |
| Definition | AIDL files | A Rust trait and Rust types |
| Generated code | Java, C++ and Rust | Rust; Python and the `ww` tool need no generated code |
| Transport | The kernel driver, one copy; Binder RPC over sockets and vsock | USB, RTT, UDP, WebSocket; TCP and local sockets on a PC |
| Calls | Methods, waiting or `oneway` | Methods, properties with get, set and observe, streams and sinks |
| Object references | Passed between processes, reference counted, with death notifications | None: every [[resource]] has a fixed path in the API's tree |
| File descriptors and shared memory | Passed in calls | None |
| Encoding | Parcel: fields in order, each padded to 4 bytes | ShrinkWrap: bits packed, lengths as 4-bit nibbles at the back |
| Message size | A 1 MB buffer per process, shared by all calls in progress | Bounded by the device's buffers; the [[framer]] splits large messages |
| Versioning | Stable AIDL: frozen versions, append-only changes, a hash per version | [[wire version]] lines checked at connection, append-only changes, saved [[snapshot]] files |
| Introspection | The interface's name, version and hash | Optional: the device keeps its [[introspection]] data in flash and sends it on request, with types, docs and units |
| Security | The kernel tells the server the caller's user id; SELinux checks every call | None on device links; services on a PC see the caller's user id and have an [[authorization hook]] |

## Objects and paths

Binder's central idea is the object reference. A method can take or return an interface, and the receiving process gets
a handle that it can call. The handle can travel on to a third process, and the kernel counts the references to it. When
the process behind a handle dies, the holders get a death notification. A handle also acts as a token: a service can
hand one out, and only the processes that hold it can call it.

A WireWeaver device has no objects to hand out. Its API is one tree of [[resources]], fixed when the firmware is built.
A [[request]] names a resource by its path, such as the gain of the second channel. The device never tracks which host
holds what. This fits hardware whose parts do not come and go.

## How interfaces grow

Both systems let an interface grow while old code keeps working. Both check this when the code is built. Stable AIDL
freezes each released version of an interface into an `aidl_api` folder with its hash. The build then accepts only
changes that append, such as methods at the end and parcelable fields at the end with a default.

A structured parcelable starts with its size, so an old reader skips the fields that it does not know. An old server
answers a new method with `UNKNOWN_TRANSACTION`, and a client can ask for the server's version first.

WireWeaver follows the same plan. An [[evolvable]] struct stores its size, and new fields go at its end with a default.
`ww api check` compares an API with its saved [[snapshot]] and names the version bump that each change needs.

At [[connection]], the [[link layer]] compares the [[wire versions]] of the two ends and refuses ends from different
lines. A client also knows what an older device lacks, and refuses such a call before sending it.
[Versions](../evolution/versions.md) explains the rules.

## Binder away from Android

Binder RPC carries the Binder protocol over Unix sockets, vsock and TCP. Android's virtualization framework uses it
between virtual machines, and libbinder also builds for plain Linux and the Trusty secure OS. All of these still need a
Linux-class system. Binder has no implementation for microcontrollers.

## Types and the shape of an API

| | Binder | WireWeaver |
|---|---|---|
| Types | `boolean`, `byte`, `char`, `int`, `long`, `float`, `double`, strings, arrays, lists, parcelables, unions and enums; no `short` and no unsigned types; maps in Java only; no bounds or units | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Many instances of one interface | A method returns an interface object per instance, or an array of them | An [[array]] of traits, properties, streams or sinks, such as `port[]`; the device checks each index before a handler runs |
| Items found by a key | Service names, such as `android.hardware.vibrator.IVibrator/default`, or a method that takes a name | A [[keyed array]]: elements found by any key without a float; the client caches each key's index |
| APIs attached at run time | Services registered with the service manager at run time; lazy services start on first use | A [[mount slot]]: an API served by another process or a loaded module, learned at run time |
| Identity of an API | The interface's descriptor in every transaction; stable AIDL adds a version and a SHA-1 of the frozen API, which the client may compare | The [[wire version]], checked at link setup, and the [[API hash]], 8 bytes of SHA-256 over the API's description |
| Shared interfaces | `android.hardware` packages shared by every vendor; an extension attached to any binder | Traits of any crate, attached with `ww_impl!`; the [[standard library]]'s traits have [[global trait paths]], so tools find them on any device |
| Errors | Exception codes such as `EX_ILLEGAL_ARGUMENT`; a service's own error is one integer | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

Binder reaches many instances through object references. A method returns an interface object for each channel, and the
service manager finds services by name at run time. WireWeaver has no object references: arrays, keys and
[[mount slots]] are places in one tree of paths. A host can list the valid indices and keys.

Both name an API revision with a hash. Stable AIDL hashes the frozen AIDL files with SHA-1, and each client decides
whether to compare it. A WireWeaver device reports its [[API hash]] at link setup. A host that meets a new hash when it
reconnects learns the API again before it calls.

## Calls over time

| | Binder | WireWeaver |
|---|---|---|
| Timeouts | None in a call: `transact()` blocks until the service returns | Set per call by the [[client]]; a [[server]] on a PC also receives the deadline with the request and drops the request when it runs out; a device does not |
| Cancelling a call | No cancel message; a `oneway` call does not wait, and a client learns of a dead service through a death notification | A call whose future is dropped is cancelled; a server on a PC learns of it and stops the [[handler]]; a device does not |
| Flow control | None for calls; bulk data goes through a fast message queue in shared memory, in C++ only | Chosen per [[stream]]: a host queue that drops and counts each loss, a window of bytes for [[reliable streams]], or credit in bytes for [[credit sinks]] |
| Large data | A 1 MB transaction buffer shared by every call of the process in flight; a larger call fails | Each side states its longest message at link setup, and the framer splits a message over packets; streams carry results longer than that |
| Several items in one request | One call per transaction; `oneway` calls return without waiting for a reply | A [[multi request]] reads, writes or calls several items at one level, or one item across a whole [[array]]; each item answers in its own slot, and a [[server]] opts in with `multi_req = true` |
| Small messages in one packet | No packets: one transaction per call | The [[framer]] packs requests, replies and events into one frame during the [[accumulation window]], 1 ms on full-speed USB; a small message's head is 1 byte |
| Urgent traffic | None in the call; Android kernels pass the caller's thread priority to the thread that serves it | A priority from 0 to 7 on every request; 4 and up skips the accumulation window, and so does its reply; queues served in priority order are planned |

[Packing messages into packets](framing.md) compares how each framework fills its packets.

Binder calls block without a deadline, and a caller cancels nothing on the wire. Android passes a
`CancellationSignal` object for operations that the service may cancel. WireWeaver cancels when a call's future is
dropped, and a service on a PC stops the handler. Both cap a message: Binder at 1 MB per process, WireWeaver at the
limit both sides agree on.

## Metadata, languages and tools

| | Binder | WireWeaver |
|---|---|---|
| Metadata of an item | Annotations such as `@nullable`, `@Backing` and `@VintfStability`; `@deprecated` in a comment reaches Java; no units or bounds | Doc comments, optional in the [[introspection]] data; units and [[bounds]] in the type; [[effects]], [[claims]] and labels as typed attributes, with the effects mapped to MCP tool annotations |
| Languages | Java, C++ in two forms, and Rust, all from AOSP | Rust on devices and hosts; Python and other dynamic clients without generated code; C99 reads and writes [[ShrinkWrap]] |
| Tools | `dumpsys` lists and dumps services, and `service` calls one from a shell | `ww`: list, introspect, call, observe and stream; `ww api check` and `diff` for API changes; a Python console; a [[hub]] that shares a device between programs |
| Maturity | In the mainline Linux kernel since 2015, with roots in Be's OpenBinder; every Android device | Started in 2020; pre-1.0, 0.4 on crates.io; each wire break starts a new [[wire version]] line |

Binder runs in every Android device, and its tools come with the platform. Its annotations tell the code
generator how to store a value, not what a call does. A WireWeaver [[effect]] says what a call does, and a GUI or an
agent reads it from the device.

## Which one fits

Binder fits calls between processes on one Linux system, where its object references, file descriptor passing and
kernel-checked caller identity matter. On Android it is the standard way to talk to system services and hardware.

WireWeaver fits a device that a host reaches over a link. Its API can be mostly data, such as values to [[observe]],
[[streams]] of samples and settings, next to [[method]] calls. It keeps the firmware small, and the device can describe
its API to tools.

## Sources

- Binder overview: <https://source.android.com/docs/core/architecture/ipc/binder-overview>
- Binder IPC, device nodes and priority inheritance: <https://source.android.com/docs/core/architecture/hidl/binder-ipc>
- The AIDL language and its generated code: <https://source.android.com/docs/core/architecture/aidl/aidl-language>, <https://source.android.com/docs/core/architecture/aidl/aidl-backends>
- Stable AIDL and versioning: <https://source.android.com/docs/core/architecture/aidl/stable-aidl>
- `IBinder` reference: <https://developer.android.com/reference/android/os/IBinder>
- `Parcel` reference: <https://developer.android.com/reference/android/os/Parcel>
- `Binder` reference: <https://developer.android.com/reference/android/os/Binder>
- Transaction size limit: <https://developer.android.com/reference/android/os/TransactionTooLargeException>
- Binder in the Android Virtualization Framework: <https://source.android.com/docs/core/virtualization/microdroid>
- The Rust Binder driver in Linux: <https://rust-for-linux.com/android-binder-driver>
- OpenBinder documentation: <http://www.angryredplanet.com/~hackbod/openbinder/docs/html/main.html>
- Fast message queues: <https://source.android.com/docs/core/architecture/hidl/fmq>
- AIDL annotations: <https://source.android.com/docs/core/architecture/aidl/aidl-annotations>
