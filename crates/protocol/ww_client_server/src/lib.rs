//! Client-server API model data types for both `no_std` and `std`: [`dispatch`]'s request/response envelopes,
//! [`observe`] for property change notifications, [`stream`] for reliable and counted streams, path and
//! sequence-number bookkeeping ([`max_len`], [`err_seq`]). Generated client and server code builds on these; a
//! few types (errors, paths) reach user code directly. See the crate's README for a worked example.
#![cfg_attr(not(feature = "std"), no_std)]
#![doc = include_str!("../README.md")]

pub mod builder;
pub mod dispatch;
pub mod err_seq;
#[cfg(feature = "mounts")]
pub mod extended;
pub mod forwarded;
pub mod held;
#[cfg(feature = "hold-terms")]
pub mod hold;
pub mod max_len;
pub mod mount;
#[cfg(feature = "multi")]
pub mod multi_req;
pub mod observe;
#[cfg(feature = "std")]
pub mod path_op;
pub mod request;
pub mod staged;
pub mod stream;
#[cfg(feature = "std")]
pub mod target;
#[cfg(feature = "hold-terms")]
pub mod terms;
#[cfg(feature = "timed")]
pub mod timed;
pub mod util;

/// Units of this protocol that no other crate needs.
pub mod units {
    ww_si::unit! {
        /// A count of resources, resource: the methods, properties, streams and traits of one trait level, numbered
        /// by their resource index (the numbers of request paths and the introspection data);
        /// `Index<Resource, UNib32>` is one of them.
        pub struct Resource = "resource" (long "resource"), base;
    }
}

/// Resource index within a trait level, see [units::Resource].
pub type ResourceIndex = ww_si::Index<units::Resource, UNib32>;

/// A resource path from its numbers: `resource_path([0, 3])`, the same bytes as the `UNib32`s it holds. `const`, so
/// generated servers keep their paths in tables.
pub const fn resource_path<const N: usize>(ids: [u32; N]) -> [ResourceIndex; N] {
    let mut path = [const { ResourceIndex::new(UNib32(0)) }; N];
    let mut i = 0;
    while i < N {
        path[i] = ResourceIndex::new(UNib32(ids[i]));
        i += 1;
    }
    path
}

pub use wire_weaver::Priority;
use wire_weaver::{prelude::*, shrink_wrap::tail_bytes::TailBytes};
use ww_error::{CommonError, Detail, RawCommonError};
/// The units of this protocol's numbers (periods, byte grants, budgets), for code that builds them, generated code
/// too.
pub use ww_si;
use ww_version::{CompactVersion, FullVersion, WireVersion};

use observe::ObserveRequest;
#[cfg(feature = "std")]
use observe::ObserveRequestOwned;
use stream::StreamCursor;
#[cfg(feature = "streams")]
use stream::StreamHead;

#[cfg(feature = "std")]
use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
#[cfg(feature = "std")]
use ww_error::{RawCommonErrorOwned, RawDetail};
#[cfg(feature = "std")]
use ww_version::FullVersionOwned;

/// Called by a server generated with `multi_req = true`: a compile error that says what to turn on when this crate
/// is built without its `multi` feature (a firmware with `default-features = false`).
#[cfg(feature = "multi")]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_multi {
    () => {};
}

#[cfg(not(feature = "multi"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_multi {
    () => {
        compile_error!(
            "this server is generated with `multi_req = true`, which needs the `multi` feature of ww_client_server: \
             add `features = [\"multi\"]` to the firmware's ww_client_server dependency (hosts have it through `std`)"
        );
    };
}

/// The [dispatch::Dispatch] of a generated server, whose const parameter comes first. Without `mounts` it is a plain
/// struct: `Dispatch::new`, though inlined, changes the flash of a server without slots by some bytes.
#[cfg(feature = "mounts")]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_dispatch {
    ($multi:literal, $request:expr, $path:expr, $before:expr) => {
        $crate::dispatch::Dispatch::<'_, $multi>::new($request, $path, $before)
    };
    ($multi:literal, $request:expr, $path:expr, $before:expr, element) => {
        $crate::dispatch::Dispatch::<'_, $multi>::new($request, $path, $before).element()
    };
}

#[cfg(not(feature = "mounts"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_dispatch {
    ($multi:literal, $request:expr, $path:expr, $before:expr) => {
        $crate::dispatch::Dispatch::<'_, $multi> {
            request: $request,
            path: $path,
            before: $before,
            in_multi: false,
        }
    };
    ($multi:literal, $request:expr, $path:expr, $before:expr, element) => {
        $crate::dispatch::Dispatch::<'_, $multi> {
            request: $request,
            path: $path,
            before: $before,
            in_multi: true,
        }
    };
}

/// Called by a server generated with a mount slot: a compile error that says what to turn on when this crate is built
/// without its `mounts` feature.
#[cfg(feature = "mounts")]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_mounts {
    () => {};
}

#[cfg(not(feature = "mounts"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_mounts {
    () => {
        compile_error!(
            "this server has a mount slot, which needs the `mounts` feature of ww_client_server: add \
             `features = [\"mounts\"]` to the firmware's ww_device dependency (hosts have it through `std`)"
        );
    };
}

/// Called by a server generated with a counted or reliable stream or a credit sink, named by `$item`: a compile error
/// that says what to turn on when this crate is built without its `streams` feature.
#[cfg(feature = "streams")]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_streams {
    ($item:literal) => {};
}

#[cfg(not(feature = "streams"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_streams {
    ($item:literal) => {
        compile_error!(concat!(
            $item,
            " needs the `streams` feature of ww_client_server and ww_stream: add `features = [\"streams\"]` to the \
             firmware's ww_client_server and ww_stream dependencies (hosts have it through `std`)"
        ));
    };
}

/// Called by a server of an API whose levels can be armed or have safe values (SRV-122): a compile error that says what
/// to turn on when this crate is built without its `hold-terms` feature.
#[cfg(feature = "hold-terms")]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_lifecycle {
    () => {};
}

#[cfg(not(feature = "hold-terms"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_lifecycle {
    () => {
        compile_error!(
            "this API has `#[lifecycle(..)]` or `#[safe(..)]`, which needs the `hold-terms` feature of \
             ww_client_server: add `features = [\"arming\"]` to the firmware's ww_device dependency (it turns on the \
             other; hosts have it through `std`)"
        );
    };
}

/// Called by a server generated with `lock = true` (CBUS-26): a compile error that says what to turn on when this crate
/// is built without its `lock` feature.
#[cfg(feature = "lock")]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_lock {
    () => {};
}

#[cfg(not(feature = "lock"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __ww_require_lock {
    () => {
        compile_error!(
            "`lock = true` needs the `lock` feature of ww_client_server: add `features = [\"lock\"]` to the \
             firmware's ww_device dependency (it turns on the other; hosts have it through `std`)"
        );
    };
}

/// What a locked device answers a request that would leave a lasting change (CBUS-26).
#[cfg(feature = "lock")]
pub const fn locked() -> Error<'static> {
    Error {
        err_seq: UNib32(err_seq::REQUEST_DENIED),
        kind: ErrorKind::Denied {
            reason: Some("the device is locked: open its lock at the device"),
        },
    }
}

/// Version of this protocol itself, exchanged and checked during the link setup phase with a remote device.
pub const FULL_VERSION: FullVersion = full_version!();
pub const COMPACT_VERSION: CompactVersion = CompactVersion::new(
    ww_global::WW_CLIENT_SERVER,
    FULL_VERSION.version.major.0,
    FULL_VERSION.version.minor.0,
    FULL_VERSION.version.patch.0,
);

/// Generation of this API model (requests, events, their envelopes), sent in the link setup hello
/// (`ww_link::Hello`). It counts only wire breaks, never additions; link setup decides on it, not on the crate
/// version above. It is the line of the crate's wire version, `[package.metadata.wire_weaver] wire` in its
/// `Cargo.toml` (`shrink_wrap::wire_line`).
pub const GENERATION: u8 = wire_weaver::shrink_wrap::generation_from_manifest!();

/// Wire version of this API model, `[package.metadata.wire_weaver] wire` in its `Cargo.toml` (a test keeps the two
/// equal). A client sends it in link setup (`ww_link::LinkSetup::host_model_wire`), so a server knows which forms the
/// client reads: the error kinds of [CONTEXT_SINCE] and later.
pub const WIRE_VERSION: WireVersion = WireVersion::new(GENERATION as u32, 3);

/// The wire version that added requests naming the API mounted in a slot (SRV-129): [RequestKind::Extended] with
/// `ExtendedKind::InMount`, commits that name the load of their values with `ExtendedKind::InLoad`, and the error kind
/// `MountChanged`.
pub const MOUNT_TAGS_SINCE: WireVersion = WireVersion::new(3, 3);

/// The wire version that added staged and timed actions (API-66): [RequestKind::Commit], [RequestKind::At],
/// [EventKind::Queued] and the error kinds `ClockNotLocked` and `AtQueueFull`.
pub const STAGED_SINCE: WireVersion = WireVersion::new(3, 1);

/// The wire version that added mount slots (SRV-76): the error kind [ErrorKind::Unavailable].
pub const MOUNTS_SINCE: WireVersion = WireVersion::new(2, 2);

/// The wire version that added request contexts (SRV-47): [Request::context], [RequestKind::Cancel] and the error
/// kinds `Denied`, `DeadlineExceeded`, `Cancelled` and `Internal`.
pub const CONTEXT_SINCE: WireVersion = WireVersion::new(2, 1);

/// A client of model `client` reads the forms added in `since`: a later revision of its line, or a later line.
/// `None`, a client that didn't say, reads none of them.
pub const fn model_reads(client: Option<WireVersion>, since: WireVersion) -> bool {
    match client {
        Some(c) => {
            c.line.0 > since.line.0
                || (c.line.0 == since.line.0 && c.revision.0 >= since.revision.0)
        }
        None => false,
    }
}

/// Operation (call, read, write, etc.) to be performed on a resource together with a request ID and resource path.
///
/// Requests are serialized with seq set to 0 (taking 5 bytes), and then [Request::set_seq] fills in the actual one
/// right before sending and returns a shorter slice without padding.
///
/// Smallest size after [Request::set_seq]:
/// - 3B (seq <= 127, empty Absolute path - root req, Kind with no data)
/// - 4B (seq <= 127, path len 1 <= 7, Kind with 1B args)
///
/// The priority (3 bits) and the flag of `context` right after `seq` share a byte with `path_kind`'s discriminant.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone))]
// --8<-- [start:request]
pub struct Request<'i> {
    /// Request ID, starting from 1 and wrapping back to 1 that allows to map responses to requests.
    /// 0 means no answer is expected.
    /// Serialized as 1 byte if <= 127, 2 bytes if <= 16383, etc., once [Request::set_seq] is used.
    pub seq: UVlq32Backfill,

    /// How soon the request and its reply should go out (CLT-50), see [Priority](wire_weaver::Priority) for the
    /// scale: `2` ([Priority::NORMAL](wire_weaver::Priority::NORMAL)) by default, `4` and up are flushed at once
    /// instead of waiting for the link's accumulation window. 8 levels, as CAN and Cyphal carry (EVO-76).
    pub priority: U3,

    /// What the client says about the request beyond the operation (SRV-47): its trace and what is left of its time
    /// budget, see [ContextField].
    pub context: ContextField<'i>,

    /// Specifies whether a resource is addressed explicitly, using a full path to it or through global trait ID.
    pub path_kind: PathKind<'i>,

    /// Action being requested
    pub kind: RequestKind<'i>,
}
// --8<-- [end:request]

/// [Request::context]: the [RequestContext], decoded when it is read ([RefBox::read]). `None` is the bytes of the bit
/// that was reserved there, at `false` (EVO-84).
///
/// A context is sent only to a server that announced it reads one (`ww_link::DeviceInfo::request_context`): an older
/// reader takes its flag for the reserved bit and reads on from the wrong place. A firmware never announces it, so
/// without the `std` feature the field is the flag alone and the firmware links no decoder for it.
#[cfg(feature = "std")]
pub type ContextField<'i> = Option<RefBox<'i, RequestContext>>;
/// [RequestOwned::context].
#[cfg(feature = "std")]
pub type ContextFieldOwned = Option<Box<RequestContext>>;
/// [Request::context] of a firmware: the flag alone, always `false` (see the `std` form).
#[cfg(not(feature = "std"))]
pub type ContextField<'i> = bool;

/// The terms a client sends with a request (SRV-47), in [Request::context]: each one optional, and appended ones
/// are skipped by older readers. A server copies them into the handler's `CallContext` (`cx.call()`).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    elide_defaults,
    derive(Debug, Clone, Copy, PartialEq, Eq)
)]
pub struct RequestContext {
    /// W3C trace context of the caller's span, for the spans the request makes.
    pub trace: Option<wire_weaver::TraceContext>,
    /// What was left of the caller's time budget when the request was sent: a host server drops the request when it
    /// runs out, before or while it runs, and answers [ErrorKind::DeadlineExceeded].
    pub deadline: Option<ww_si::Millis<UNib32>>,
    /// Who the request is from, when a mount forwarder (SRV-78) sent it on for a client of its own (SRV-79): the peer
    /// its front's transport saw. A server takes it only from a connection it trusts to forward, see
    /// [forwarded](crate::forwarded).
    #[default = None]
    pub forwarded_for: Option<forwarded::ForwardedPeer>,
    /// The application's principal a mount forwarder's authorization hook ran the request for (SRV-95): the person
    /// who approved an agent's call there. A server takes it only from a connection it trusts to forward, as
    /// [forwarded_for](Self::forwarded_for).
    #[default = None]
    pub principal: Option<forwarded::ForwardedPrincipal>,
}

/// Path to a resource.
/// 3 modes of addressing are supported:
/// * Absolute - only the number path to a resource is used, the smallest size
/// * GlobalCompact - request to a trait resource, for commonly used traits that are used often and have an ID assigned
/// * GlobalFull - request to a trait resource defined in an arbitrary Rust crate, full crate name, and its version is used as an ID
///
/// A server serves a global path wherever the trait sits in its API tree (API-20): it looks the trait up by its
/// identity, checks that its own version of the trait crate is protocol compatible (see
/// `FullVersion::is_protocol_compatible`), and continues with `path_from_trait` from there. Global paths work
/// whatever the user API version, which is what makes them usable across API versions (firmware update, device
/// info). A trait under a resource array (`ww_impl!(port[]: Bank)`) can't be reached this way, and when a trait is
/// implemented several times, the first one in the tree (depth first, in id order) answers.
/// [ErrorKind::TraitNotFound] when the device doesn't implement a compatible version of the trait.
///
/// [Global ID registry](https://github.com/vhrdtech/wire_weaver/tree/master/ww_global)
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum PathKind<'i> {
    /// Full path to a resource, regardless of whether it is in a trait or not.
    Absolute { path: RefVec<'i, ResourceIndex> },

    /// Request is for a trait implemented anywhere in the API tree, through a global unique ID (manually assigned for
    /// common traits, one per trait).
    GlobalCompact {
        /// CompactVersion consists of 3 UNib32's, so the smallest additional size of such a call if all numbers are <= 7 is 2 bytes.
        gid: CompactVersion,
        /// Used to identify a trait resource, starting from trait root.
        path_from_trait: RefVec<'i, ResourceIndex>,
    },

    /// Request is for a trait implemented anywhere in the API tree, through a crates.io name and version (any crate
    /// can be used as is) and the trait's name in that crate.
    /// This kind of request is the biggest, because full crate name is used.
    GlobalFull {
        gid: FullGid<'i>,
        /// Name of the trait in the `gid` crate, a crate can define several.
        trait_name: TraitName<'i>,
        /// Used to identify a trait resource, starting from trait root.
        path_from_trait: RefVec<'i, ResourceIndex>,
    },
}

/// Crate name and version in a [PathKind::GlobalFull]; only its bytes with the feature `brief-paths`.
#[cfg(not(all(feature = "brief-paths", not(feature = "std"))))]
pub type FullGid<'i> = FullVersion<'i>;
/// Crate name and version in a [PathKind::GlobalFull]; only its bytes with the feature `brief-paths`.
#[cfg(all(feature = "brief-paths", not(feature = "std")))]
pub type FullGid<'i> = wire_weaver::version_bytes::FullVersionBytes<'i>;
/// [FullGid] of a [PathKindOwned].
#[cfg(feature = "std")]
pub type FullGidOwned = FullVersionOwned;

/// Trait name in a [PathKind::GlobalFull]; only its bytes with the feature `brief-paths`.
#[cfg(not(all(feature = "brief-paths", not(feature = "std"))))]
pub type TraitName<'i> = &'i str;
/// Trait name in a [PathKind::GlobalFull]; only its bytes with the feature `brief-paths`.
#[cfg(all(feature = "brief-paths", not(feature = "std")))]
pub type TraitName<'i> = wire_weaver::version_bytes::StrBytes<'i>;
/// [TraitName] of a [PathKindOwned].
#[cfg(feature = "std")]
pub type TraitNameOwned = String;

/// Operation (call, read, write, etc.) to be performed on a resource.
///
/// The discriminants are written out: the multi requests (feature `multi`) and the counted and reliable stream
/// requests (feature `streams`) are compiled out of a firmware that doesn't use them, and every build numbers the
/// rest the same. Such a firmware reads a request it left out as [RequestKind::Unknown] and answers
/// [ErrorKind::OperationNotSupported], as it does a request kind from a newer version.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure, ww_repr = nib)]
pub enum RequestKind<'i> {
    /// Call a method with provided arguments.
    /// Expected to get [EventKind::Value], unless request ID is 0.
    Call {
        /// Arguments are put into a struct and serialized using ShrinkWrap to obtain this byte array.
        args: TailBytes<'i>,
    } = 0,
    /// Call the same method over an array of traits or several methods in one request.
    #[cfg(feature = "multi")]
    MultiCall {
        /// List of resources to call
        multi_idx: MultiIndex<'i>,
        /// Some when calling the same method on an array of traits: its resource index in each trait
        in_each_array_id: Option<ResourceIndex>,
        multi_args: MultiArgs<'i>,
    } = 1,

    /// Read a property.
    /// Expected to get [EventKind::Value] with property bytes.
    Read = 2,
    /// Read the same property over an array of traits or several properties in one request.
    #[cfg(feature = "multi")]
    MultiRead {
        /// List of properties to read from
        multi_idx: MultiIndex<'i>,
        /// Some when reading the same property on an array of traits: its resource index in each trait
        in_each_array_id: Option<ResourceIndex>,
    } = 3,

    /// Write property or stream down. Property value is serialized fully into a byte array using ShrinkWrap.
    /// Objects of a stream are also serialized in full and sent as one unit.
    Write { data: TailBytes<'i> } = 4,
    /// Write multiple properties or streams in one request.
    #[cfg(feature = "multi")]
    MultiWrite {
        /// List of resources to write to
        multi_idx: MultiIndex<'i>,
        /// Some when addressing the same resource on an array of traits: its resource index in each trait
        in_each_array_id: Option<ResourceIndex>,
        multi_data: MultiArgs<'i>,
    } = 5,

    /// Stream sideband channel (open, close, frame sync, etc.). Optional to use.
    StreamSideband { sideband: StreamSideband } = 6,

    // Write default value (if available) to a property, without sending any data.
    // WriteDefault,
    /// Send serialized AST describing a resource and all related types, see `ww_self` for format.
    /// Optional, for simplicity can be implemented only at root level, sending all API tree.
    Introspect = 7,

    /// Open a counted or reliable stream (API-30, API-31): call its stream function with `args`, or resume from
    /// `resume` with the arguments the session was opened with. Answered with [EventKind::Value] holding
    /// [stream::StreamOpened].
    StreamOpen {
        /// Resume from this point instead of starting a new session.
        resume: Option<StreamCursor>,
        /// Batched streams (API-41): how old a batch may get on the device before it is sent, the host's latency
        /// choice; `None` takes the device's default. The device clamps it and answers with what it granted
        /// ([stream::StreamOpened::max_age]). Ignored by streams that aren't batched.
        max_age: Option<ww_si::Micros<UNib32>>,
        /// Compressed streams (API-55): send the items as they are, even when the device compresses this stream.
        /// `false` takes the device's own choice, which it declares in [stream::StreamOpened::codec].
        raw: bool,
        /// Arguments of the stream function, serialized like [RequestKind::Call] arguments.
        args: TailBytes<'i>,
    } = 8,

    /// Observe properties of the trait level at the path (API-38): how each one is sent from now on, see
    /// [observe]. Answered with [EventKind::Value] holding [observe::ObserveGranted]; updates arrive as
    /// [EventKind::PropertyUpdate].
    ///
    /// `cfg` is decoded when it is read ([RefBox::read]), the same bytes as a plain [ObserveRequest]: a server that
    /// observes nothing never links its decoder (SRV-54).
    Observe { cfg: RefBox<'i, ObserveRequest<'i>> } = 9,

    /// Write an item of one unit to a credit sink (API-34): its position in units from the start of the session,
    /// modulo 2^28 (`ww_stream::sink::wire_pos`), and the item itself, the serialized value. Not answered; the
    /// device acknowledges with [StreamSideband::Ack] and asks for lost writes with [StreamSideband::Resend].
    ///
    /// Exactly as long as a plain [RequestKind::Write] of the position and the item. Items of other unit counts are
    /// [RequestKind::SinkWriteUnits]: a flag for the units would cost a byte whenever the discriminant ends a byte
    /// (found in real requests), a variant of its own costs nothing. Build and read both with
    /// [RequestKind::sink_write] and [RequestKind::as_sink_write].
    #[cfg(feature = "streams")]
    SinkWrite {
        /// Position of the item's first unit, modulo 2^28.
        pos: UVlq32,
        data: TailBytes<'i>,
    } = 10,
    /// [RequestKind::SinkWrite] of an item with `units` units other than 1, which the host names (a byte sink: the
    /// bytes of its payload). Never 0.
    #[cfg(feature = "streams")]
    SinkWriteUnits {
        units: UVlq64,
        pos: UVlq32,
        data: TailBytes<'i>,
    } = 11,
    /// Cancel the request `seq` of this connection (SRV-47): a host server drops it, queued or running, and
    /// answers it [ErrorKind::Cancelled]; one that finished already is not answered again. Sent with `seq` 0 on the
    /// root path, and only to a server that announced it reads request contexts
    /// (`ww_link::DeviceInfo::request_context`). Feature `std`: a firmware reads it as [RequestKind::Unknown].
    #[cfg(feature = "std")]
    Cancel { seq: UVlq32 } = 12,

    /// Apply the values staged at or under the path (API-66): a [RequestKind::Write] of a `#[staged]` property only
    /// keeps its value, this runs the handlers of everything staged there, in the order the API declares the
    /// properties. The root path commits the whole API, a property's own path that one.
    ///
    /// Answered with [EventKind::Written], also when nothing was staged, or with the first error of a handler: the
    /// handlers after it still run. A path with no staged property under it is refused with
    /// [ErrorKind::OperationNotSupported].
    Commit = 13,

    /// Do `kind` at the request's path when the device's shared clock (`ww_timebase`) reaches `t` (API-66).
    ///
    /// A device that queued it answers with [EventKind::Queued], and later, under the same seq, as it answers
    /// `kind`. It refuses with [ErrorKind::ClockNotLocked] while its shared clock isn't locked and with
    /// [ErrorKind::AtQueueFull] when no slot is free. A `t` that passed already runs at once, without `Queued`. `kind`
    /// is a call, read, write (also of several) or `Commit`: any other, such as opening a stream, is refused with
    /// [ErrorKind::OperationNotSupported]. Feature `timed`.
    #[cfg(feature = "timed")]
    At {
        /// Shared time to run at (UTC, as `ww_timebase::Clock::shared_now`); [timed::AT_ONCE] runs on arrival.
        t: ww_si::origins::UnixMicros<u64>,
        /// What to do then, decoded when it is read: the same bytes as a plain [RequestKind].
        kind: RefBox<'i, RequestKind<'i>>,
    } = 14,

    /// A kind past the last free number: 15 is the escape, new kinds go into [ExtendedKind] from now on.
    ///
    /// `op` is decoded when it is read: the same bytes as a plain [ExtendedKind]. A firmware without any of them (the
    /// feature `mounts`) reads the kind as [RequestKind::Unknown] and has no code for it. The answer
    /// is the same as to an unknown [ExtendedKind]: [ErrorKind::OperationNotSupported]. A kind of another feature
    /// widens the `cfg` of this variant.
    #[cfg(feature = "mounts")]
    Extended {
        op: RefBox<'i, extended::ExtendedKind<'i>>,
    } = 15,
    /// A request kind this build doesn't serve, with its discriminant: one from a newer version, or one compiled out
    /// (the multi requests without the `multi` feature, credit sink writes without `streams`). Nothing after the
    /// discriminant is read. The server answers [ErrorKind::OperationNotSupported].
    #[future_version]
    Unknown(u32),
}

/// Index for a multi request. Two kinds of multi requests are possible:
///
/// ```ignore
/// #[ww_trait]
/// trait GpioBank {
///     ww_impl!(pin[]: Pin);
/// }
///
/// #[ww_trait]
/// trait Pin {
///     fn set_level(is_high: bool);
///     fn set_mode(mode: Mode);
/// }
/// ```
///
/// # Same resource in an array
/// Can make a MultiCall:: request to '/0' (array itself) with MultiIndex::Range(0..10).
/// To call set_level() on pins 0 to 10 in one request.
///
/// # Different resources at one API level
/// Can make a MultiCall:: request to '0/3' (third pin in the array) with MultiIndex::List(0, 1).
/// To call set_level(args0) and then set_mode(args1) in one request.
///
/// # Answer
/// Each index is processed as a [RequestKind::Call], [RequestKind::Read] or [RequestKind::Write] of its own, on the
/// request's path plus the index (plus `in_each_array_id`). The answer is one [EventKind::Value] with an
/// `EitherAnyVec` of `Either<Error, value>`, one per index in order (a write's value is empty): an index that fails
/// doesn't stop the others. The whole request fails with [ErrorKind::BadPath] when the path gets deeper than the
/// server handles, and with [ErrorKind::ResponseSerFailed] when the answers don't fit into its buffer (a huge
/// `Range`). A deferred method can't answer inside a multi request yet, it gets [ErrorKind::OperationNotSupported].
// An index form this side doesn't know fails the request, instead of selecting nothing (SW-47)
#[cfg(feature = "multi")]
#[derive_shrink_wrap(
    owned(feature = "std"),
    derive(Clone, Debug),
    ww_repr = u2,
    no_future_version
)]
pub enum MultiIndex<'i> {
    // All,
    // a `Range` in the API model holds only a plain number (`ww_self::Type::Range`), so this one stays `UNib32`: the
    // same numbers as `ResourceIndex`es, which `MultiIndex::iter` yields
    Range(Range<UNib32>),
    List(RefVec<'i, ResourceIndex>),
    Mask32(u32),
}

/// Serialized arguments / property or stream data for a multi-request.
/// Same can be used when all arguments are equal (e.g., calling set_mode(Output) for multiple pins).
///
/// `Same` holds the arguments (or data) once, used for every index. `Different` holds a serialized `Vec<Vec<u8>>`,
/// the arguments of each index in index order: an index without an entry is answered with
/// [ErrorKind::ArgsDesFailed], and the whole request fails with it when the list doesn't deserialize.
#[cfg(feature = "multi")]
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug), ww_repr = u1)]
pub enum MultiArgs<'i> {
    Same(RefVec<'i, u8>),
    Different(RefVec<'i, u8>),
}

/// Asynchronous result with a request ID, sent back from server to client, as a response to a Request or on stream or properties updates.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug))]
// --8<-- [start:event]
pub struct Event<'i> {
    /// Same event ID from Request.
    /// 0 for stream data updates.
    /// Serialized as 1 byte if <= 127, 2 bytes if <= 16383, etc.
    pub seq: UVlq32,
    /// Request can be wrong or unsupported, in which case an error is sent back.
    pub result: Result<EventKind<'i>, Error<'i>>,
}
// --8<-- [end:event]

/// Asynchronous event, sent back from server to client, as a response to a Request or on stream or properties updates.
#[derive_shrink_wrap(
    owned(feature = "std"),
    derive(Debug),
    final_structure,
    ww_repr = nib,
    discriminants
)]
pub enum EventKind<'i> {
    /// Sent in response to [RequestKind::Call] or [RequestKind::Read] and to the multi requests (see [MultiIndex]),
    /// unless request ID is 0.
    Value {
        /// Serialized return value of a method.
        data: TailBytes<'i>,
    } = 0,

    /// Sent in response to RequestKind::Write, only for properties and when request ID is not 0.
    Written = 1,

    /// Sent by user code whenever a stream has more data or whenever applicable.
    StreamData {
        /// When subscribing through trait interface, this path is used later to match stream updates to an original request.
        path: RefVec<'i, ResourceIndex>,
        /// Stream data can be a whole frame or a chunk of a byte stream.
        data: TailBytes<'i>,
    } = 2,

    /// Optionally sent by in response to RequestKind::StreamSideband or whenever applicable.
    StreamSideband {
        /// When subscribing through trait interface, this path is used later to match stream updates to an original request.
        path: RefVec<'i, ResourceIndex>,
        sideband: StreamSideband,
    } = 3,

    /// An event of a counted or reliable stream (API-30): the head says where its data sits in the stream, what
    /// the device dropped right before it and when it was made, see [StreamHead]. Feature `streams`.
    #[cfg(feature = "streams")]
    StreamItem {
        /// Same as in [EventKind::StreamData].
        path: RefVec<'i, ResourceIndex>,
        head: StreamHead,
        /// The serialized item.
        data: TailBytes<'i>,
    } = 4,

    /// Observed properties of one trait level (API-38), sent when any of them is due, see [observe].
    PropertyUpdate {
        /// Path of the trait level, as in its [RequestKind::Observe].
        path: RefVec<'i, ResourceIndex>,
        /// When the values were taken, on the device's clock.
        t: Option<ww_si::Second>,
        /// Sends of this level's properties that were due but did not fit the budget since the previous update.
        missed: Option<ww_si::Count<ww_si::units::Event, UNib32>>,
        /// When the samples in the update's `Batched::Samples` slots were taken (API-39, `+batched` properties):
        /// one time per sample, every `Samples` slot has as many. `None` without samples.
        sample_times: Option<wire_weaver::shrink_wrap::series::Series<'i, ww_si::Second>>,
        /// The level's properties: an `OptionAnyVec` with one slot per resource index, the properties sent this
        /// time present.
        data: TailBytes<'i>,
    } = 5,

    /// A [RequestKind::At] waits in the device's queue: its answer follows under the same seq once it ran (API-66).
    Queued {
        /// How long the request waits, rounded up: a host's timeout runs from then. Longer than the type holds is
        /// its largest value.
        wait: ww_si::Millis<UVlq32>,
    } = 6,
}

/// Stream sideband event, sent in response to StreamSidebandCommand or asynchronously.
/// Optional, user can choose to send stream updates without using the sideband channel.
///
/// `Ack`, `Resend` and `Query` belong to counted and reliable streams and credit sinks (feature `streams`); a
/// build without it reads them as [StreamSideband::Unknown] and refuses them.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(PartialEq, Eq, Debug, Copy, Clone),
    final_structure,
    ww_repr = nib
)]
pub enum StreamSideband {
    /// Plain sinks: the host opens the sink, for the device's sideband handler (no protocol meaning). Streams are
    /// opened with [RequestKind::StreamOpen] (API-31), credit sinks too (API-34, with the host's session).
    Open = 0,
    /// Sent if a stream was successfully closed
    Close = 1,
    /// If a stream is a sequence of bytes, can be used to delimit frames
    FrameSync = 2,
    /// Can be used to indicate total size of the upcoming stream updates, in a unit the stream's users agree on
    SizeHint(UNib32) = 3,
    /// User event, can be used to indicate errors or other data
    User(UNib32) = 4,
    /// Counted and reliable streams (API-30), receiver to sender: every unit before `have` (live run) and before
    /// `backfill` (backfill run, while there is one) was received; the sender may have up to `grant` bytes of events
    /// in flight beyond them. Cumulative, a lost one is replaced by the next one.
    // `backfill` first: its flag fills the nibble after the discriminant
    #[cfg(feature = "streams")]
    Ack {
        backfill: Option<UVlq64>,
        have: UVlq64,
        grant: ww_si::Bytes<UVlq32>,
    } = 5,
    /// Reliable streams, receiver to sender: units from `from` on are missing (in whichever run `from` falls), send
    /// again from there (go-back-N), with up to `grant` bytes in flight.
    #[cfg(feature = "streams")]
    Resend {
        from: UVlq64,
        grant: ww_si::Bytes<UVlq32>,
    } = 6,
    /// Reliable streams, sender to receiver: "I have sent up to `sent` (live run) and `backfill` (backfill run),
    /// where are you?" when out of credit or nothing was heard for a while; answered with [StreamSideband::Ack] or
    /// [StreamSideband::Resend].
    #[cfg(feature = "streams")]
    Query {
        backfill: Option<UVlq64>,
        sent: UVlq64,
    } = 7,
    /// A sideband message this build doesn't know, with its discriminant: one from a newer version, or one
    /// compiled out (`Ack`, `Resend`, `Query` without the `streams` feature). Nothing after the discriminant is read.
    #[future_version]
    Unknown(u32),
}

#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), final_structure)]
pub struct Error<'i> {
    /// Which site of the generated server raised it: with the firmware build, the request's path and the kind it
    /// pinpoints one place, see [err_seq] for the numbering (SRV-22).
    err_seq: UNib32,
    /// Actual error kind.
    kind: ErrorKind<'i>,
}

/// Various errors that can occur during Request processing.
#[derive_shrink_wrap(owned(feature = "std"), derive(Debug, Clone), ww_repr = u8, discriminants)]
pub enum ErrorKind<'i> {
    /// Sent a RequestKind that doesn't make sense for a particular resource
    OperationNotSupported,
    /// Tried to access a path that doesn't exist
    BadPath,
    /// Tried to access a resource array using out of bounds index
    BadIndex,
    /// Expected an array index in the resource path, but got None instead
    ExpectedArrayIndexGotNone,
    /// Tried to deserialize a resource index from the resource path, but got an error
    ArrayIndexDesFailed,

    /// Failed to deserialize arguments
    ArgsDesFailed,
    /// Failed to deserialize path
    PathDesFailed,
    /// Failed to deserialize property value
    PropertyDesFailed,
    /// Failed to serialize response
    ResponseSerFailed,
    /// Request is good, but requested operation is not yet implemented
    Unimplemented,
    /// Tried to read a property with request seq number set to 0, meaning no response is expected
    ReadPropertyWithSeqZero,
    /// Returned if only absolute paths are handled (on very resource constrained nodes)
    PathKindNotSupported,
    /// Forwarded user error in serialized form
    UserBytes(RefVec<'i, u8>),
    /// Forwarded user error
    UserStr(&'i str),
    /// A global trait path ([PathKind::GlobalCompact] or [PathKind::GlobalFull]) names a trait the device doesn't
    /// implement, implements in an incompatible version, or only under a resource array
    TraitNotFound,
    /// [RequestKind::StreamOpen] with a cursor on a stream that has no session to resume: open it with arguments
    StreamNoSession,
    /// The store of a reliable stream failed (open or resume)
    StreamStoreFailed,
    /// An error every item can answer with (`ww_error::CommonError`): the handler returned
    /// `Err(wire_weaver::Error::Common(..))`, or a hub refused the call for a claimed resource (`InUse`). A typed
    /// detail travels as its bytes (`ww_error::RawDetail`): hubs, mounts and forwarders relay it unread, a client
    /// that knows the device's detail type decodes it (`RawCommonErrorOwned::typed`).
    Common(RawCommonError<'i>),
    /// A host server refused the request before any handler saw it: too many requests run across its connections
    /// (SRV-12). Nothing ran, so it is safe to send again later. `CommonError::Busy` is the other word for "later":
    /// a handler's own, about a resource it guards.
    Overloaded,
    /// A host server refused the request for who sent it (SRV-46): the policy or the authorization hook said no.
    /// Sent only to a client whose model knows it ([KINDS_SINCE](ErrorKind::KINDS_SINCE)), an older one gets
    /// [ErrorKind::UserStr] with the same text ([ErrorKind::fallback]); so are the three below. Or a locked device
    /// refused a lasting change ([locked]), whatever the client's model. Features `std` and `lock`.
    #[cfg(any(feature = "std", feature = "lock"))]
    Denied {
        /// Why, as the hook said it (SRV-94): at most `wire_weaver::authorize::DENY_REASON_BYTES_MAX` bytes, a line
        /// for the person or agent that asked. A client of w2.1 skips it.
        #[default = None]
        reason: Option<&'i str>,
    } = 19,
    /// The request's deadline ([RequestContext::deadline]) ran out before it was answered: a host server dropped
    /// it, queued or running (SRV-47). Feature `std`, as a device never sends it; so are the two below.
    #[cfg(feature = "std")]
    DeadlineExceeded = 20,
    /// The client cancelled the request ([RequestKind::Cancel]) before it was answered (SRV-47).
    #[cfg(feature = "std")]
    Cancelled = 21,
    /// The server failed in a way the request didn't cause, a bug in it or in a handler (SRV-47).
    #[cfg(feature = "std")]
    Internal = 22,
    /// The request went into a mount slot (SRV-76) with nothing mounted, or whose backend is gone: nothing ran, the
    /// slot's `presence` says when it is back. Sent only to a client whose model knows it
    /// ([MOUNTS_SINCE]), an older one gets [ErrorKind::UserStr] with the same text ([ErrorKind::for_client]).
    #[since = "w2.2"]
    Unavailable = 23,
    /// The device's shared clock isn't locked to a source (API-66): a [RequestKind::At] was refused, or one that
    /// waited was dropped when the device lost its shared time. Nothing ran.
    #[since = "w3.1"]
    ClockNotLocked = 24,
    /// A [RequestKind::At] was refused: every slot of the device's queue holds one that waits (API-66). Nothing ran.
    #[since = "w3.1"]
    AtQueueFull = 25,
    /// The request went into a mount slot and was built for another API than the one mounted there now, or doesn't
    /// say for which (SRV-129): nothing ran. The slot's `presence` names the API to build it for. Feature `mounts`.
    #[cfg(feature = "mounts")]
    #[since = "w3.3"]
    MountChanged = 26,
}

// Optional shaper configuration request.
// #[derive_shrink_wrap]
// #[ww_repr(nib)]
// #[derive(Debug, Copy, Clone)]
// pub enum ShaperConfig {
//     NoLimit,
//     MaxBitrate { bytes_per_s: u32 },
//     MaxRate { events_per_s: u32 },
// }

impl PathKind<'_> {
    pub fn absolute(path_from_root: &[ResourceIndex]) -> PathKind<'_> {
        PathKind::Absolute {
            path: RefVec::Slice {
                slice: path_from_root,
            },
        }
    }

    /// Not with `brief-paths`, which can't name a crate.
    #[cfg(not(all(feature = "brief-paths", not(feature = "std"))))]
    pub fn global<'a>(
        global_full: FullVersion<'static>,
        global_compact: Option<CompactVersion>,
        trait_name: &'static str,
        path_from_trait: &'a [ResourceIndex],
    ) -> PathKind<'a> {
        if let Some(compact) = global_compact {
            PathKind::GlobalCompact {
                gid: compact,
                path_from_trait: RefVec::Slice {
                    slice: path_from_trait,
                },
            }
        } else {
            PathKind::GlobalFull {
                gid: global_full,
                trait_name,
                path_from_trait: RefVec::Slice {
                    slice: path_from_trait,
                },
            }
        }
    }
}

/// What acts at a level that must be armed is refused with while it is not.
pub(crate) fn needs_hold() -> Error<'static> {
    let reason = Detail::text("not armed");
    let kind = ErrorKind::Common(CommonError::WrongState { reason });
    Error::new(err_seq::HOLD_REQUIRED, kind)
}

impl<'i> Error<'i> {
    /// The site number, see [err_seq].
    pub fn err_seq(&self) -> u32 {
        self.err_seq.0
    }

    /// The part of the generated server [Error::err_seq] comes from.
    pub fn site(&self) -> err_seq::Site {
        err_seq::Site::of(self.err_seq.0)
    }

    pub fn kind(&self) -> &ErrorKind<'i> {
        &self.kind
    }

    pub fn new(err_seq: u32, kind: ErrorKind<'i>) -> Error<'i> {
        Self {
            err_seq: UNib32(err_seq),
            kind,
        }
    }

    pub fn not_supported(err_seq: u32) -> Self {
        Self {
            err_seq: UNib32(err_seq),
            kind: ErrorKind::OperationNotSupported,
        }
    }

    pub fn bad_path(err_seq: u32) -> Self {
        Self {
            err_seq: UNib32(err_seq),
            kind: ErrorKind::BadPath,
        }
    }

    pub fn response_ser_failed(err_seq: u32) -> Self {
        Self {
            err_seq: UNib32(err_seq),
            kind: ErrorKind::ResponseSerFailed,
        }
    }

    /// A request a host server refused for its load ([ErrorKind::Overloaded]), at
    /// [REQUEST_OVERLOADED](err_seq::REQUEST_OVERLOADED).
    pub fn overloaded() -> Self {
        Self {
            err_seq: UNib32(err_seq::REQUEST_OVERLOADED),
            kind: ErrorKind::Overloaded,
        }
    }

    pub fn unimplemented(err_seq: u32) -> Self {
        Self {
            err_seq: UNib32(err_seq),
            kind: ErrorKind::Unimplemented,
        }
    }
}

#[cfg(feature = "std")]
impl<'i> ErrorKind<'i> {
    /// The text of a kind an older client doesn't know, which it gets as [ErrorKind::UserStr] instead; `None` for
    /// the kinds every client of this line reads.
    pub const fn added_text(&self) -> Option<&'static str> {
        match self.added() {
            Some((text, _)) => Some(text),
            None => None,
        }
    }

    /// The text of a kind an older client doesn't know and the wire version that added it; `None` for the kinds
    /// every client of this line reads.
    const fn added(&self) -> Option<(&'static str, WireVersion)> {
        match self {
            ErrorKind::Denied { .. } => Some(("denied", CONTEXT_SINCE)),
            ErrorKind::DeadlineExceeded => Some(("deadline exceeded", CONTEXT_SINCE)),
            ErrorKind::Cancelled => Some(("cancelled", CONTEXT_SINCE)),
            ErrorKind::Internal => Some(("internal error", CONTEXT_SINCE)),
            ErrorKind::Unavailable => Some(("unavailable", MOUNTS_SINCE)),
            ErrorKind::ClockNotLocked => Some(("shared clock not locked", STAGED_SINCE)),
            ErrorKind::AtQueueFull => Some(("queue of timed requests full", STAGED_SINCE)),
            ErrorKind::MountChanged => Some((
                "another module is mounted there now: rebuild this program",
                MOUNT_TAGS_SINCE,
            )),
            _ => None,
        }
    }

    /// This kind as a client of model `client_model` (from its link setup) reads it: a kind added in
    /// [CONTEXT_SINCE] or later becomes [ErrorKind::UserStr] with its text for a client older than that, the rest
    /// stays.
    pub fn for_client(self, client_model: Option<WireVersion>) -> ErrorKind<'i> {
        match self.added() {
            Some((text, since)) if !model_reads(client_model, since) => ErrorKind::UserStr(text),
            _ => self,
        }
    }
}

#[cfg(feature = "std")]
impl ErrorOwned {
    /// The site number, see [err_seq].
    pub fn err_seq(&self) -> u32 {
        self.err_seq.0
    }

    /// The part of the generated server [ErrorOwned::err_seq] comes from.
    pub fn site(&self) -> err_seq::Site {
        err_seq::Site::of(self.err_seq.0)
    }
}

/// `Unimplemented at item site 2 (handler): the device does not implement it`, `BadIndex at level site 42 (index not
/// valid): no element at this index`; a common error by its
/// own text, `In use by USART2 (common error at item site 2 (handler))`.
#[cfg(feature = "std")]
impl core::fmt::Display for ErrorOwned {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.kind {
            ErrorKindOwned::Common(c) => write!(f, "{c} (common error at {})", self.site()),
            kind => {
                write!(f, "{kind:?} at {}", self.site())?;
                match kind.meaning() {
                    Some(meaning) => write!(f, ": {meaning}"),
                    None => Ok(()),
                }
            }
        }
    }
}

#[cfg(feature = "std")]
impl ErrorKindOwned {
    /// What the error means for the person who sent the request, in words they can act on; `None` for an error
    /// that is its own text (a forwarded user error, a common error) and for a kind from a newer version.
    pub fn meaning(&self) -> Option<&'static str> {
        use ErrorKindOwned as K;
        Some(match self {
            K::OperationNotSupported => "this item does not take that kind of request",
            K::BadPath => {
                "the device has no such item: its API differs from the one the request was made for"
            }
            K::BadIndex => "no element at this index",
            K::ExpectedArrayIndexGotNone => "the path names an array without an index",
            K::ArrayIndexDesFailed => "the device could not read the array index",
            K::ArgsDesFailed => {
                "the device could not read the arguments: a value it does not accept, or a number type its \
                 firmware was built without"
            }
            K::PathDesFailed => "the device could not read the path",
            K::PropertyDesFailed => {
                "the device could not read the value: a value it does not accept, or a number type its firmware \
                 was built without"
            }
            K::ResponseSerFailed => {
                "the device could not write its answer: it is longer than its buffer"
            }
            K::Unimplemented => "the device does not implement it",
            K::ReadPropertyWithSeqZero => "a read asked for no answer",
            K::PathKindNotSupported => "the device takes only paths from its root",
            K::TraitNotFound => {
                "the device does not implement this trait, or another version of it"
            }
            K::StreamNoSession => "no stream to resume: open it again",
            K::StreamStoreFailed => "the device's store of the stream failed",
            K::Overloaded => "too many requests at once: nothing ran, try again later",
            K::Denied { .. } => "refused for who sent it, or the device is locked",
            K::DeadlineExceeded => "the deadline ran out before the answer",
            K::Cancelled => "cancelled before the answer",
            K::Internal => "a bug in the server or a handler",
            K::Unavailable => "nothing is mounted there now: nothing ran",
            K::ClockNotLocked => "the device's shared clock is not locked to a source: nothing ran",
            K::AtQueueFull => {
                "every slot of the device's queue of timed requests is taken: nothing ran"
            }
            K::MountChanged => "built for another API than the one mounted there now: nothing ran",
            _ => return None,
        })
    }
}

#[cfg(feature = "std")]
impl ErrorOwned {
    pub fn new(err_seq: u32, kind: ErrorKindOwned) -> ErrorOwned {
        Self {
            err_seq: UNib32(err_seq),
            kind,
        }
    }

    /// The common error (`ww_error::CommonError`) the device or a hub answered with, `None` for any other kind. A
    /// typed detail is its bytes: `typed::<D>()` reads it with the device's detail type.
    pub fn common(&self) -> Option<&RawCommonErrorOwned> {
        match &self.kind {
            ErrorKindOwned::Common(c) => Some(c),
            _ => None,
        }
    }
}

#[cfg(feature = "std")]
impl Error<'_> {
    /// The owned form. Fails only when a typed detail held as a value (`RawDetail::Value`) fails to serialize.
    pub fn make_owned(&self) -> Result<ErrorOwned, shrink_wrap::Error> {
        let kind = match &self.kind {
            ErrorKind::OperationNotSupported => ErrorKindOwned::OperationNotSupported,
            ErrorKind::BadPath => ErrorKindOwned::BadPath,
            ErrorKind::BadIndex => ErrorKindOwned::BadIndex,
            ErrorKind::ExpectedArrayIndexGotNone => ErrorKindOwned::ExpectedArrayIndexGotNone,
            ErrorKind::ArrayIndexDesFailed => ErrorKindOwned::ArrayIndexDesFailed,
            ErrorKind::ArgsDesFailed => ErrorKindOwned::ArgsDesFailed,
            ErrorKind::PathDesFailed => ErrorKindOwned::PathDesFailed,
            ErrorKind::PropertyDesFailed => ErrorKindOwned::PropertyDesFailed,
            ErrorKind::ResponseSerFailed => ErrorKindOwned::ResponseSerFailed,
            ErrorKind::Unimplemented => ErrorKindOwned::Unimplemented,
            ErrorKind::ReadPropertyWithSeqZero => ErrorKindOwned::ReadPropertyWithSeqZero,
            ErrorKind::PathKindNotSupported => ErrorKindOwned::PathKindNotSupported,
            ErrorKind::TraitNotFound => ErrorKindOwned::TraitNotFound,
            ErrorKind::StreamNoSession => ErrorKindOwned::StreamNoSession,
            ErrorKind::StreamStoreFailed => ErrorKindOwned::StreamStoreFailed,
            ErrorKind::Overloaded => ErrorKindOwned::Overloaded,
            ErrorKind::Denied { reason } => ErrorKindOwned::Denied {
                reason: reason.map(str::to_owned),
            },
            ErrorKind::DeadlineExceeded => ErrorKindOwned::DeadlineExceeded,
            ErrorKind::Cancelled => ErrorKindOwned::Cancelled,
            ErrorKind::Internal => ErrorKindOwned::Internal,
            ErrorKind::Unavailable => ErrorKindOwned::Unavailable,
            ErrorKind::ClockNotLocked => ErrorKindOwned::ClockNotLocked,
            ErrorKind::AtQueueFull => ErrorKindOwned::AtQueueFull,
            ErrorKind::MountChanged => ErrorKindOwned::MountChanged,
            ErrorKind::UserBytes(bytes) => ErrorKindOwned::UserBytes(bytes.to_vec()),
            ErrorKind::UserStr(s) => ErrorKindOwned::UserStr(s.to_string()),
            ErrorKind::Common(c) => {
                ErrorKindOwned::Common(c.try_make_owned_with(RawDetail::make_owned)?)
            }
            ErrorKind::Unknown(d) => ErrorKindOwned::Unknown(*d),
        };
        Ok(ErrorOwned {
            err_seq: self.err_seq,
            kind,
        })
    }
}

#[cfg(feature = "std")]
impl PathKind<'_> {
    pub fn make_owned(&self) -> Result<PathKindOwned, shrink_wrap::Error> {
        let path = match self {
            PathKind::Absolute { path } => PathKindOwned::Absolute {
                path: path.iter().collect::<Result<Vec<_>, _>>()?,
            },
            PathKind::GlobalCompact {
                gid,
                path_from_trait,
            } => PathKindOwned::GlobalCompact {
                gid: *gid,
                path_from_trait: path_from_trait.iter().collect::<Result<Vec<_>, _>>()?,
            },
            PathKind::GlobalFull {
                gid,
                trait_name,
                path_from_trait,
            } => PathKindOwned::GlobalFull {
                gid: gid.make_owned(),
                trait_name: trait_name.to_string(),
                path_from_trait: path_from_trait.iter().collect::<Result<Vec<_>, _>>()?,
            },
        };
        Ok(path)
    }
}

#[cfg(feature = "std")]
impl PathKindOwned {
    pub fn as_ref(&self) -> PathKind<'_> {
        match self {
            PathKindOwned::Absolute { path } => PathKind::Absolute {
                path: RefVec::Slice { slice: path },
            },
            PathKindOwned::GlobalCompact {
                gid,
                path_from_trait,
            } => PathKind::GlobalCompact {
                gid: *gid,
                path_from_trait: RefVec::Slice {
                    slice: path_from_trait,
                },
            },
            PathKindOwned::GlobalFull {
                gid,
                trait_name,
                path_from_trait,
            } => PathKind::GlobalFull {
                gid: gid.as_ref(),
                trait_name,
                path_from_trait: RefVec::Slice {
                    slice: path_from_trait,
                },
            },
        }
    }
}

impl RequestKind<'_> {
    /// Whether a [RequestKind::At] may hold it. Streams, observers and introspection may not: what stands between a
    /// client and the device (a hub, a mount) keeps account of them by their kind.
    #[cfg(feature = "timed")]
    pub(crate) fn can_wait(&self) -> bool {
        match self {
            RequestKind::Call { .. }
            | RequestKind::Read
            | RequestKind::Write { .. }
            | RequestKind::Commit => true,
            #[cfg(feature = "multi")]
            RequestKind::MultiCall { .. }
            | RequestKind::MultiRead { .. }
            | RequestKind::MultiWrite { .. } => true,
            #[cfg(feature = "mounts")]
            RequestKind::Extended { .. } => match self.innermost() {
                Ok(RequestKind::Extended { .. }) | Err(_) => false,
                Ok(kind) => kind.can_wait(),
            },
            _ => false,
        }
    }

    pub fn discriminants(&self) -> EventKindDiscriminants {
        match self {
            RequestKind::Call { .. } => EventKindDiscriminants::Value,
            #[cfg(feature = "multi")]
            RequestKind::MultiCall { .. } => EventKindDiscriminants::Value,
            RequestKind::Read => EventKindDiscriminants::Value,
            #[cfg(feature = "multi")]
            RequestKind::MultiRead { .. } => EventKindDiscriminants::Value,
            RequestKind::Write { .. } => EventKindDiscriminants::Written,
            // answers of each index, like MultiRead
            #[cfg(feature = "multi")]
            RequestKind::MultiWrite { .. } => EventKindDiscriminants::Value,
            RequestKind::StreamSideband { .. } => EventKindDiscriminants::StreamSideband,
            RequestKind::Introspect => EventKindDiscriminants::StreamData,
            RequestKind::StreamOpen { .. } => EventKindDiscriminants::Value,
            RequestKind::Observe { .. } => EventKindDiscriminants::Value,
            // never answered itself: the request it names is
            #[cfg(feature = "std")]
            RequestKind::Cancel { .. } => EventKindDiscriminants::Written,
            RequestKind::Commit => EventKindDiscriminants::Written,
            // the answer of its kind comes later, under the same seq
            #[cfg(feature = "timed")]
            RequestKind::At { .. } => EventKindDiscriminants::Queued,
            // of a request into a mount slot too: what it is answered with is up to the kind inside
            #[cfg(feature = "mounts")]
            RequestKind::Extended { .. } => EventKindDiscriminants::Value,
            // not answered: acknowledged by sideband, only an error comes back
            #[cfg(feature = "streams")]
            RequestKind::SinkWrite { .. } | RequestKind::SinkWriteUnits { .. } => {
                EventKindDiscriminants::Written
            }
            // never answered with a value: refused
            RequestKind::Unknown(_) => EventKindDiscriminants::Value,
        }
    }
}

#[cfg(feature = "streams")]
impl<'i> RequestKind<'i> {
    /// A write to a credit sink: [RequestKind::SinkWrite] for one unit, [RequestKind::SinkWriteUnits] otherwise.
    pub fn sink_write(units: u64, pos: u32, data: &'i [u8]) -> Self {
        if units == 1 {
            RequestKind::SinkWrite {
                pos: UVlq32(pos),
                data: TailBytes(data),
            }
        } else {
            RequestKind::SinkWriteUnits {
                units: UVlq64(units),
                pos: UVlq32(pos),
                data: TailBytes(data),
            }
        }
    }

    /// `(units, pos, data)` of a write to a credit sink, None for other requests.
    pub fn as_sink_write(&self) -> Option<(u64, u32, &'i [u8])> {
        match self {
            RequestKind::SinkWrite { pos, data } => Some((1, pos.0, data.0)),
            RequestKind::SinkWriteUnits { units, pos, data } => Some((units.0, pos.0, data.0)),
            _ => None,
        }
    }
}

#[cfg(feature = "std")]
impl RequestKind<'_> {
    pub fn make_owned(&self) -> Result<RequestKindOwned, shrink_wrap::Error> {
        let req = match self {
            RequestKind::Call { args } => RequestKindOwned::Call {
                args: args.make_owned(),
            },
            #[cfg(feature = "multi")]
            RequestKind::MultiCall {
                multi_idx,
                in_each_array_id,
                multi_args,
            } => RequestKindOwned::MultiCall {
                multi_idx: multi_idx.make_owned()?,
                in_each_array_id: *in_each_array_id,
                multi_args: multi_args.make_owned()?,
            },
            RequestKind::Read => RequestKindOwned::Read,
            #[cfg(feature = "multi")]
            RequestKind::MultiRead {
                multi_idx,
                in_each_array_id,
            } => RequestKindOwned::MultiRead {
                multi_idx: multi_idx.make_owned()?,
                in_each_array_id: *in_each_array_id,
            },
            RequestKind::Write { data } => RequestKindOwned::Write {
                data: data.make_owned(),
            },
            #[cfg(feature = "multi")]
            RequestKind::MultiWrite {
                multi_idx,
                in_each_array_id,
                multi_data,
            } => RequestKindOwned::MultiWrite {
                multi_idx: multi_idx.make_owned()?,
                in_each_array_id: *in_each_array_id,
                multi_data: multi_data.make_owned()?,
            },
            RequestKind::StreamSideband { sideband } => RequestKindOwned::StreamSideband {
                sideband: *sideband,
            },
            RequestKind::Introspect => RequestKindOwned::Introspect,
            RequestKind::StreamOpen {
                resume,
                max_age,
                raw,
                args,
            } => RequestKindOwned::StreamOpen {
                resume: *resume,
                max_age: *max_age,
                raw: *raw,
                args: args.make_owned(),
            },
            #[cfg(feature = "streams")]
            RequestKind::SinkWrite { pos, data } => RequestKindOwned::SinkWrite {
                pos: *pos,
                data: data.make_owned(),
            },
            #[cfg(feature = "streams")]
            RequestKind::SinkWriteUnits { units, pos, data } => RequestKindOwned::SinkWriteUnits {
                units: *units,
                pos: *pos,
                data: data.make_owned(),
            },
            RequestKind::Observe { cfg } => RequestKindOwned::Observe {
                cfg: Box::new(cfg.read()?.make_owned()?),
            },
            RequestKind::Cancel { seq } => RequestKindOwned::Cancel { seq: *seq },
            RequestKind::Commit => RequestKindOwned::Commit,
            RequestKind::At { t, kind } => RequestKindOwned::At {
                t: *t,
                kind: Box::new(match kind.read()? {
                    // never valid, and not followed: a message could nest as deep as it is long
                    RequestKind::At { .. } => RequestKindOwned::Unknown(timed::AT_DISCRIMINANT),
                    kind => kind.make_owned()?,
                }),
            },
            RequestKind::Extended { op } => {
                // refuses more layers than a request has, before following them
                self.innermost()?;
                RequestKindOwned::Extended {
                    op: Box::new(op.read()?.make_owned()?),
                }
            }
            RequestKind::Unknown(d) => RequestKindOwned::Unknown(*d),
        };
        Ok(req)
    }
}

impl<'i> Request<'i> {
    /// The request a dispatcher serves: a [RequestKind::At] for [AT_ONCE](timed::AT_ONCE) turned into what it does,
    /// any other into [RequestKind::Unknown], for nothing in front of the dispatcher keeps it until its time. A
    /// [RequestKind::Extended] too: only a server with mount slots serves one. Without the features `timed` and `mounts`
    /// a plain copy.
    #[inline(always)]
    #[cfg_attr(
        not(feature = "mounts"),
        expect(unused_mut, reason = "changed in place")
    )]
    pub fn at_once(self) -> Result<Request<'i>, shrink_wrap::Error> {
        let mut request = self.due()?;
        #[cfg(feature = "mounts")]
        if let RequestKind::Extended { .. } = &request.kind {
            request.kind = RequestKind::Unknown(extended::EXTENDED_DISCRIMINANT);
        }
        Ok(request)
    }

    /// [at_once](Self::at_once) for a server with mount slots: a request that names the API of its slot
    /// ([ExtendedKind::InMount](extended::ExtendedKind::InMount)) turned into what it does there, with that API. Only
    /// the outer wrapper comes off: what is inside may name the API of a slot further in.
    ///
    /// # Errors
    ///
    /// When what the request holds doesn't decode.
    #[cfg(feature = "mounts")]
    #[inline(always)]
    pub fn at_once_in_mount(
        self,
    ) -> Result<(Request<'i>, Option<mount::ApiTag>), shrink_wrap::Error> {
        let mut request = self.due()?;
        let RequestKind::Extended { op } = &request.kind else {
            return Ok((request, None));
        };
        let Ok(extended::ExtendedKind::InMount { api, kind }) = op.read() else {
            request.kind = RequestKind::Unknown(extended::EXTENDED_DISCRIMINANT);
            return Ok((request, None));
        };
        request.kind = match kind.read()? {
            #[cfg(feature = "timed")]
            RequestKind::At { .. } => RequestKind::Unknown(timed::AT_DISCRIMINANT),
            RequestKind::Extended { op } if !op.read().is_ok_and(|op| is_for_a_slot(&op)) => {
                RequestKind::Unknown(extended::EXTENDED_DISCRIMINANT)
            }
            kind => kind,
        };
        Ok((request, Some(api)))
    }

    /// Whether the request only reads, also in a mount slot (`ExtendedKind::InMount`) or as a [RequestKind::At] that is due:
    /// a safe state that comes in between leaves it as right as before.
    pub fn only_reads(&self) -> bool {
        let kind = self.clone().due().and_then(|due| due.kind.innermost());
        matches!(
            kind,
            Ok(RequestKind::Read | RequestKind::Observe { .. } | RequestKind::Introspect)
        )
    }

    /// The request with a [RequestKind::At] that is due turned into what it does, a later one into
    /// [RequestKind::Unknown].
    #[inline(always)]
    #[cfg_attr(
        not(feature = "timed"),
        expect(unused_mut, reason = "changed in place")
    )]
    fn due(mut self) -> Result<Request<'i>, shrink_wrap::Error> {
        #[cfg(feature = "timed")]
        if let RequestKind::At { t, kind } = &self.kind {
            self.kind = match kind.read()? {
                kind if *t == timed::AT_ONCE && kind.can_wait() => kind,
                _ => RequestKind::Unknown(timed::AT_DISCRIMINANT),
            };
        }
        Ok(self)
    }
}

/// Whether what a request holds in its slot is a slot's to open: the wrapper of a slot further in, or a commit that
/// names its load, also one for a slot further in.
#[cfg(feature = "mounts")]
fn is_for_a_slot(op: &extended::ExtendedKind<'_>) -> bool {
    match op {
        extended::ExtendedKind::InMount { .. } => true,
        extended::ExtendedKind::InLoad { kind, .. } => match kind.read() {
            Ok(RequestKind::Commit) => true,
            Ok(RequestKind::Extended { op }) => {
                matches!(op.read(), Ok(extended::ExtendedKind::InMount { .. }))
            }
            _ => false,
        },
        _ => false,
    }
}

impl Request<'_> {
    /// Fill in `seq` of a request serialized into `bytes` and return the slice to be sent, starting at the shortest
    /// encoding of `seq`. `bytes` as a whole stays a valid request as well, see [UVlq32Backfill::backfill].
    pub fn set_seq(bytes: &mut [u8], seq: u32) -> Result<&mut [u8], shrink_wrap::Error> {
        UVlq32Backfill::backfill(bytes, seq)
    }

    /// Read `seq` of a serialized request, without deserializing the rest of it.
    pub fn peek_seq(bytes: &[u8]) -> Result<u32, shrink_wrap::Error> {
        BufReader::new(bytes).read_uvlq32()
    }

    /// Read `priority` of a serialized request, without deserializing the rest of it.
    pub fn peek_priority(bytes: &[u8]) -> Result<wire_weaver::Priority, shrink_wrap::Error> {
        let mut rd = BufReader::new(bytes);
        rd.read_uvlq32()?;
        Ok(U3::des_shrink_wrap(&mut rd)?.into())
    }

    /// Whether a serialized request names a global trait path ([PathKind::GlobalFull], [PathKind::GlobalCompact]),
    /// without deserializing its path or kind: a firmware asks before each request whether it goes into a module
    /// (SRV-82).
    pub fn peek_is_global(bytes: &[u8]) -> Result<bool, shrink_wrap::Error> {
        let mut rd = BufReader::new(bytes);
        rd.read_uvlq32()?;
        U3::des_shrink_wrap(&mut rd)?;
        ContextField::des_shrink_wrap(&mut rd)?;
        // `PathKind`'s discriminant, `Absolute` is 0
        Ok(rd.read_nib_value()? != 0)
    }
}

#[cfg(feature = "std")]
impl Request<'_> {
    pub fn make_owned(&self) -> Result<RequestOwned, shrink_wrap::Error> {
        Ok(RequestOwned {
            seq: self.seq,
            priority: self.priority,
            context: match &self.context {
                Some(context) => Some(Box::new(context.read()?)),
                None => None,
            },
            path_kind: self.path_kind.make_owned()?,
            kind: self.kind.make_owned()?,
        })
    }
}

#[cfg(all(feature = "std", feature = "multi"))]
impl MultiArgs<'_> {
    pub fn make_owned(&self) -> Result<MultiArgsOwned, shrink_wrap::Error> {
        match self {
            MultiArgs::Same(args) => Ok(MultiArgsOwned::Same(args.to_vec())),
            MultiArgs::Different(args) => Ok(MultiArgsOwned::Different(args.to_vec())),
        }
    }
}

#[cfg(all(feature = "std", feature = "multi"))]
impl MultiIndex<'_> {
    pub fn make_owned(&self) -> Result<MultiIndexOwned, shrink_wrap::Error> {
        match self {
            // MultiIndex::All => Ok(MultiIndexOwned::All),
            MultiIndex::Range(r) => Ok(MultiIndexOwned::Range(r.clone())),
            MultiIndex::List(list) => Ok(MultiIndexOwned::List(
                list.iter().collect::<Result<Vec<_>, _>>()?,
            )),
            MultiIndex::Mask32(mask) => Ok(MultiIndexOwned::Mask32(*mask)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_clones() {
        let error = Error::new(7, ErrorKind::UserStr("worn"));
        let copy = error.clone();
        assert_eq!(copy.err_seq, UNib32(7));
        assert!(matches!(copy.kind, ErrorKind::UserStr("worn")));
    }

    #[test]
    fn request_set_seq() {
        let request = Request {
            seq: UVlq32Backfill(0),
            priority: crate::Priority::NORMAL.to_wire(),
            context: None,
            path_kind: PathKind::absolute(&[]),
            kind: RequestKind::Read,
        };
        let mut buf = [0u8; 16];
        let len = request.to_ww_bytes(&mut buf).unwrap().len();
        assert_eq!(len, UVlq32Backfill::LEN + 2);

        for (seq, seq_len) in [(0, 1), (1, 1), (127, 1), (128, 2), (16383, 2), (16384, 3)] {
            let bytes = Request::set_seq(&mut buf[..len], seq).unwrap();
            assert_eq!(bytes.len(), seq_len + 2, "seq: {seq}");
            assert_eq!(Request::peek_seq(bytes), Ok(seq));
            let request = Request::from_ww_bytes(bytes).unwrap();
            assert_eq!(request.seq, UVlq32Backfill(seq));
            assert!(matches!(request.kind, RequestKind::Read));
        }
    }

    /// The peek agrees with a full decode for each path kind, with and without a context.
    #[test]
    fn peek_is_global_agrees_with_the_decode() {
        let gid = ww_version::FullVersion::new("player_api", ww_version::Version::new(0, 3, 0));
        let compact =
            ww_version::CompactVersion::new(ww_version::GlobalTypeId { id: UNib32(77) }, 0, 3, 0);
        let from = resource_path([4, 5]);
        let kinds = [
            PathKind::absolute(&from),
            PathKind::GlobalFull {
                gid,
                trait_name: "Player",
                path_from_trait: RefVec::Slice { slice: &from },
            },
            PathKind::GlobalCompact {
                gid: compact,
                path_from_trait: RefVec::Slice { slice: &from },
            },
        ];
        let context = RequestContext {
            trace: None,
            deadline: Some(ww_si::Millis::new(UNib32(250))),
            forwarded_for: None,
            principal: None,
        };
        for (i, path_kind) in kinds.into_iter().enumerate() {
            for context in [None, Some(RefBox::new(&context))] {
                let request = Request {
                    seq: UVlq32Backfill(300),
                    priority: crate::Priority::NORMAL.to_wire(),
                    context,
                    path_kind: path_kind.clone(),
                    kind: RequestKind::Read,
                };
                let mut buf = [0u8; 64];
                let bytes = request.to_ww_bytes(&mut buf).unwrap();
                assert_eq!(Request::peek_is_global(bytes), Ok(i != 0), "kind {i}");
            }
        }
        assert!(Request::peek_is_global(&[]).is_err());
    }

    #[test]
    fn wire_version_is_the_manifests() {
        let manifest = include_str!("../Cargo.toml");
        let line = format!(
            "wire = \"w{}.{}\"",
            WIRE_VERSION.line.0, WIRE_VERSION.revision.0
        );
        assert!(manifest.contains(&line), "Cargo.toml has no {line}");
    }

    #[test]
    fn added_kinds_reach_only_clients_that_read_them() {
        let older = Some(WireVersion::new(2, 0));
        for client in [None, older] {
            assert!(matches!(
                ErrorKind::DeadlineExceeded.for_client(client),
                ErrorKind::UserStr("deadline exceeded")
            ));
        }
        for client in [Some(CONTEXT_SINCE), Some(WireVersion::new(3, 0))] {
            assert!(matches!(
                ErrorKind::Cancelled.for_client(client),
                ErrorKind::Cancelled
            ));
        }
        // the kinds every client reads stay
        assert!(matches!(
            ErrorKind::Overloaded.for_client(None),
            ErrorKind::Overloaded
        ));
        assert!(!model_reads(Some(WireVersion::new(1, 9)), CONTEXT_SINCE));
    }

    #[test]
    fn unavailable_reaches_only_clients_of_mounts() {
        for client in [None, Some(CONTEXT_SINCE)] {
            assert!(matches!(
                ErrorKind::Unavailable.for_client(client),
                ErrorKind::UserStr("unavailable")
            ));
        }
        for client in [Some(MOUNTS_SINCE), Some(WIRE_VERSION)] {
            assert!(matches!(
                ErrorKind::Unavailable.for_client(client),
                ErrorKind::Unavailable
            ));
        }
    }

    #[test]
    fn mount_changed_reaches_only_clients_that_read_it() {
        for client in [None, Some(WireVersion::new(3, 2))] {
            assert!(matches!(
                ErrorKind::MountChanged.for_client(client),
                ErrorKind::UserStr("another module is mounted there now: rebuild this program")
            ));
        }
        for client in [Some(MOUNT_TAGS_SINCE), Some(WIRE_VERSION)] {
            assert!(matches!(
                ErrorKind::MountChanged.for_client(client),
                ErrorKind::MountChanged
            ));
        }
    }

    /// A message of nothing but nested `At`s costs one level, however long it is.
    #[test]
    fn nested_at_is_not_followed() {
        let mut kind = RequestKind::Read.make_owned().unwrap();
        for _ in 0..3 {
            kind = RequestKindOwned::At {
                t: timed::AT_ONCE,
                kind: Box::new(kind),
            };
        }
        let bytes = wire_weaver::shrink_wrap::SerializeShrinkWrapOwned::to_ww_bytes_owned(&kind);
        let bytes = bytes.unwrap();
        let back = RequestKind::from_ww_bytes(&bytes).unwrap();
        let RequestKindOwned::At { kind, .. } = back.make_owned().unwrap() else {
            panic!("not an At");
        };
        assert!(matches!(
            *kind,
            RequestKindOwned::Unknown(timed::AT_DISCRIMINANT)
        ));
    }

    #[test]
    fn request_context_round_trip() {
        let context = RequestContext {
            trace: Some(wire_weaver::TraceContext {
                trace_id: wire_weaver::TraceId([1; 16]),
                parent_id: wire_weaver::SpanId([2; 8]),
                flags: wire_weaver::TraceFlags::SAMPLED,
            }),
            deadline: Some(ww_si::Millis::new(UNib32(250))),
            forwarded_for: None,
            principal: Some(forwarded::ForwardedPrincipal(0x5eed_0000_0000_0007)),
        };
        let request = Request {
            seq: UVlq32Backfill(0),
            priority: crate::Priority::NORMAL.to_wire(),
            context: Some(RefBox::new(&context)),
            path_kind: PathKind::absolute(&[]),
            kind: RequestKind::Call {
                args: TailBytes(&[7, 8]),
            },
        };
        let mut buf = [0u8; 64];
        let bytes = request.to_ww_bytes(&mut buf).unwrap();
        let back = Request::from_ww_bytes(bytes).unwrap();
        assert_eq!(back.context.unwrap().read().unwrap(), context);
        assert!(matches!(back.kind, RequestKind::Call { args } if args.0 == [7, 8]));
    }

    #[test]
    fn event_seq_size() {
        let event = Event {
            seq: UVlq32(1),
            result: Ok(EventKind::Written),
        };
        let mut buf = [0u8; 16];
        assert_eq!(event.to_ww_bytes(&mut buf).unwrap().len(), 2);
    }

    fn bytes<T: SerializeShrinkWrap>(value: &T) -> std::vec::Vec<u8> {
        let mut buf = [0u8; 64];
        value.to_ww_bytes(&mut buf).unwrap().to_vec()
    }

    #[test]
    fn sink_write_encoding() {
        let write =
            |units: u64, pos: u32, data: &'static [u8]| RequestKind::sink_write(units, pos, data);
        // one unit: as long as a Write of a position and the item
        assert_eq!(bytes(&write(1, 5, &[1, 2, 3])), [0xa0, 5, 1, 2, 3]);
        assert_eq!(
            bytes(&RequestKind::Write {
                data: TailBytes(&[5, 1, 2, 3])
            }),
            [0x40, 5, 1, 2, 3]
        );
        // a byte sink names its units: one byte up to 127, two up to 16 Ki
        assert_eq!(bytes(&write(3, 5, &[1, 2, 3])), [0xb0, 3, 5, 1, 2, 3]);
        assert_eq!(bytes(&write(200, 5, &[9])), [0xb0, 0x81, 0x48, 5, 9]);
        // the largest position on the wire (2^28 - 1) takes 4 bytes
        assert_eq!(
            bytes(&write(1, (1 << 28) - 1, &[9])),
            [0xa0, 0xff, 0xff, 0xff, 0x7f, 9]
        );
        for (units, pos, data) in [(1u64, 300u32, &[7u8, 7][..]), (1 << 40, 0, &[])] {
            let b = bytes(&RequestKind::sink_write(units, pos, data));
            let back = RequestKind::from_ww_bytes(&b).unwrap();
            assert_eq!(back.as_sink_write(), Some((units, pos, data)));
        }
        assert_eq!(RequestKind::Read.as_sink_write(), None);
    }

    #[test]
    fn sink_write_in_a_request_is_as_long_as_a_write() {
        // in a whole request the discriminant's nibble lands on either half of a byte, depending on the path
        for path in [&[3u32][..], &[3, 1], &[3, 1, 2]] {
            let path: std::vec::Vec<ResourceIndex> = path
                .iter()
                .map(|i| ResourceIndex::new(UNib32(*i)))
                .collect();
            let request = |kind| Request {
                seq: UVlq32Backfill(0),
                priority: crate::Priority::NORMAL.to_wire(),
                context: None,
                path_kind: PathKind::absolute(&path),
                kind,
            };
            let write = bytes(&request(RequestKind::Write {
                data: TailBytes(&[5, 1, 2, 3]),
            }));
            let sink = bytes(&request(RequestKind::sink_write(1, 5, &[1, 2, 3])));
            assert_eq!(sink.len(), write.len(), "path {path:?}");
            let units = bytes(&request(RequestKind::sink_write(3, 5, &[1, 2, 3])));
            assert_eq!(units.len(), write.len() + 1, "path {path:?}");
        }
    }

    #[test]
    fn sink_sideband_sizes() {
        // credit sinks put positions modulo 2^28 into the streams' messages: at most 4 bytes each; `backfill`
        // (streams only) comes first, so its flag takes the nibble after the discriminant
        let ack = |have: u64, grant: u32| StreamSideband::Ack {
            have: UVlq64(have),
            backfill: None,
            grant: ww_si::Bytes::new(UVlq32(grant)),
        };
        assert_eq!(bytes(&ack(0, 4096)), [0x50, 0x00, 0xa0, 0x00]);
        assert_eq!(bytes(&ack((1 << 28) - 1, 4096)).len(), 7);
        let query = StreamSideband::Query {
            sent: UVlq64(300),
            backfill: None,
        };
        assert_eq!(bytes(&query), [0x70, 0x82, 0x2c]);
        let resend = StreamSideband::Resend {
            from: UVlq64(5),
            grant: ww_si::Bytes::new(UVlq32(7)),
        };
        assert_eq!(bytes(&resend), [0x60, 0x05, 0x07]);
    }

    #[test]
    fn opened_with_capacity() {
        use stream::StreamOpened;
        let opened = |capacity: Option<u32>| {
            StreamOpened {
                session: UVlq32(1),
                oldest: UVlq64(1000),
                live_from: UVlq64(1000),
                resume_from: None,
                max_age: None,
                capacity: None,
                codec: None,
                result: TailBytes(&[]),
            }
            .with_capacity(capacity.map(|c| ww_si::Bytes::new(UVlq32(c))))
        };
        // streams pay nothing for it: its flag shares the byte of the other flags
        assert_eq!(bytes(&opened(None)), [1, 0x87, 0x68, 0x87, 0x68, 0x00]);
        assert_eq!(
            bytes(&opened(Some(4096))),
            [1, 0x87, 0x68, 0x87, 0x68, 0x40, 0xa0, 0x00, 0x00]
        );
        let b = bytes(&opened(Some(4096)));
        assert_eq!(
            StreamOpened::from_ww_bytes(&b).unwrap().capacity,
            Some(ww_si::Bytes::new(UVlq32(4096)))
        );
    }
}
