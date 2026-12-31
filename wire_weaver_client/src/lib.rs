//! The `std` client runtime: the event loop, `Commander`, the dynamic client ([`mod@facade`], its quantities from
//! `ww_quantity`) and property observation ([`observe`]). Host transports (USB, RTT, WebSocket, UDP, local
//! socket, in-process, the ww hub) are `Transport` impls behind features, selected by a generated client's
//! `ClientConfig`. The client for firmware, without `std`, is `ww_device::client`
//! (`client = "embedded"`).
use std::time::Duration;

// generated clients (the hub's, in `hub`; the clock's, in `clock_sync`) name this crate by its name
#[cfg(any(feature = "hub", feature = "clock_sync"))]
extern crate self as wire_weaver_client;

pub mod adopt;
mod blocking;
mod client;
pub mod client_meta;
#[cfg(feature = "clock_sync")]
pub mod clock_sync;
mod compat;
mod config;
mod connection_event;
mod detail;
mod device_info;
#[cfg(not(target_arch = "wasm32"))]
pub mod device_list;
mod device_move;
pub mod envelope;
mod error;
mod error_list;
pub(crate) mod event_loop;
mod keep_trying;
mod locked;
/// The evolution checker, now its own crate (EVO-11): `wire_weaver_evolution`.
pub use wire_weaver_evolution as evolution;
pub use ww_si;
mod api_gate;
pub mod expr;
pub mod facade;
pub mod follow;
mod global_paths;
pub mod holders;
pub mod hub;
pub mod local;
/// Observing properties (CLT-28), see [client::observe](crate::observe)
pub use client::observe;
mod learned;
mod local_registry;
pub use local_registry::{load_by_hash, product_by_hash};
mod rt;
mod selection;
pub mod tap;
pub mod totals;
mod tracing;
pub mod untrusted;

#[cfg(feature = "byte_stream")]
pub use byte_stream::{ByteStream, StreamOpener};
pub use client::arming::{Armed, ArmingLoss, ArmingLost, PreparedArm, PreparedDisarm};
pub use client::attachment::Attachment;
pub use client::batch::{Batch, BatchItem, ItemTime, Unpack, unpack_timed, unpack_untimed};
pub use client::declared::{DeclaredSafe, NotKnown, SafeValue, declared_safe};
pub use client::dyn_client::DynClient;
pub use client::dyn_observe::{DynConfig, DynObserved, DynObserver, DynSamples};
pub use client::dyn_positioned::{DynPositionedStream, DynStreamOpen, seconds};
pub use client::dynamic::{
    DynMultiArgs, DynMultiValue, DynResource, DynResourceKind, DynSink, DynStream, DynWalked,
    PathStep, parse_path,
};
pub use client::hold::state::{HoldLoss, HoldLost, LevelLost, Loss};
pub use client::hold::{Hold, PreparedHold, PreparedHoldOp};
pub use client::introspect::{Introspect, cache_introspection, decode_introspection, inline_known};
pub use client::keyed::{KEY_CACHE_ENTRIES_MAX, KeyStream, Keyed};
pub use client::mount::{MountSlot, MountView};
pub use client::multi::{self, MultiCall, MultiRead, MultiWrite};
pub use client::pending::PendingWrite;
pub use client::positioned::{
    AckMode, Cause, DEFAULT_STREAM_QUEUE_BYTES, DEFAULT_WINDOW, PositionedStream, Run, Second,
    Session, StreamEvent, StreamStats,
};
pub use client::prepared_call::{PendingCall, PreparedCall};
pub use client::prepared_commit::PreparedCommit;
pub use client::prepared_connection::{PreparedConnection, spans as connect_spans};
pub use client::prepared_disconnect::PreparedDisconnect;
pub use client::prepared_read::PreparedRead;
pub use client::prepared_stream_open::{
    OpenValue, PreparedStreamOpen, StreamHandle, StreamOpenResult,
};
pub use client::prepared_write::PreparedWrite;
pub use im_promise::{self, Failure};
pub use wire_weaver::ww_api::mount::MountPresenceOwned;
/// A call, read, write or introspection download for an immediate mode UI ([im_promise::Promise]), failing with
/// this crate's [Error] unless the item has an error type of its own.
pub type Promise<T, E = Error> = im_promise::Promise<T, E>;
pub use client::sink::CreditConfig;
pub use client::sink::Sink;
pub use client::stream::{RawStreamEvent, Stream, StreamError, TypedStreamEvent};
pub use client_meta::{ClientKind, ClientMeta};
pub use config::{ClientApi, ClientConfig, ClientLine, DEFAULT_HUB_GIVE_UP, UrlSource};
pub use connection_event::{ConnectionEvent, ConnectionState, GapReason, RetryNow, Route};
pub use detail::{CommonReply, DetailRenderer, DetailValue};
pub use device_info::{ApiInfo, DeviceApiInfo, DeviceInfo, MessageLimit};
pub use device_move::MoveError;
pub use event_loop::commander::Commander;
pub use keep_trying::{Backoff, KeepTrying};
pub use selection::choice_lines;
pub use totals::TotalsSender;
pub use wire_weaver::Priority;
pub use ww_stream::StreamCursor;
pub use ww_usb_id::{UsbDevice, UsbId, UsbIdentity, UsbMatch, UsbPath, UsbSerial};

#[cfg(any(
    feature = "usb",
    feature = "udp",
    feature = "uart",
    feature = "can",
    feature = "in_process",
    feature = "local_socket"
))]
mod framing;
#[cfg(feature = "usb")]
mod usb;
#[cfg(feature = "usb")]
pub use usb::{list_all_devices as list_all_usb_devices, list_devices as list_usb_devices};

#[cfg(feature = "rtt")]
mod rtt;
#[cfg(feature = "rtt")]
pub use rtt::{ProbeInfo, chip_known as rtt_chip_known, chips as rtt_chips, list_probes};

#[cfg(feature = "byte_stream")]
mod byte_stream;
#[cfg(feature = "in_process")]
pub mod in_process;
#[cfg(feature = "local_socket")]
pub mod local_socket;
#[cfg(feature = "local_socket")]
pub mod usb_sim;

#[cfg(feature = "dns_sd")]
pub mod discovery;

#[cfg(all(feature = "ws", not(target_arch = "wasm32")))]
mod ws;
#[cfg(all(feature = "ws", target_arch = "wasm32"))]
#[path = "ws_web.rs"]
mod ws;

#[cfg(feature = "udp")]
mod udp;

#[cfg(feature = "uart")]
mod uart;
#[cfg(feature = "uart")]
pub use uart::BaudRate;

#[cfg(feature = "can")]
pub mod can;

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(1);
const DEFAULT_CMD_QUEUE_SIZE: usize = 8_192;
/// Default for [ClientConfig::max_message_len]: the longest message this host receives, advertised to a device in
/// link setup (CLT-55). The link's limit is the smaller of it and the device's.
pub const DEFAULT_MAX_MESSAGE_LEN: usize = 16_384;
pub type SeqTy = u32;
/// Default for [ClientConfig::max_seq], the largest request seq number that is serialized into 3 bytes.
pub const DEFAULT_MAX_SEQ: SeqTy = (1 << 21) - 1;
pub use error::{CallError, DecodeReply, Error, OutcomeError, Overrun};
pub use error_list::{ErrorList, set_strict_error_lists};

pub use ww_arming;
pub use ww_client_server;
/// The common error every item can answer with (`CallError::Common`, `Error::common`).
pub use ww_error;
pub use ww_numeric;
pub use ww_self;
pub use ww_snapshots as snapshots;
pub use ww_tap;
pub use ww_version;

pub mod internal {
    pub use crate::client::hold::clock::now as hold_now;
    pub use crate::device_info::ConnectionInfo;
    #[cfg(feature = "hub")]
    pub use crate::event_loop::command::GaveBack;
    pub use crate::event_loop::command::{
        Adopted, Command, ForwardCheck, ForwardSink, ForwardTag, Forwarded, LoopbackParams,
        TestProgress,
    };
    pub use crate::tracing::TraceEvent;
}

pub trait WwClient {
    fn default_config() -> ClientConfig;

    /// Builds the client from a connected [Commander], or says why it can't (CLT-62): a client of one wire line
    /// (most of them) answers `Ok` unconditionally; a facade of several wire lines ([ClientConfig::speaks],
    /// EVO-28) answers [Error::NoClientForLine] for a line it has no client of, rather than `unreachable!` — link
    /// setup already refused every other line, so that only catches a bug in the facade's own set of clients.
    fn try_from_cmd(cmd: Commander) -> Result<Self, Error>
    where
        Self: Sized;

    /// Builds the client, panicking where [Self::try_from_cmd] would answer `Err`. Sound to call only where that
    /// can't happen, e.g. a client of one wire line.
    fn from_cmd(cmd: Commander) -> Self
    where
        Self: Sized,
    {
        match Self::try_from_cmd(cmd) {
            Ok(client) => client,
            Err(e) => panic!("{e:#}"),
        }
    }
}

/// The resolver this crate's tests connect and inline through: [ww_snapshots::Resolver::offline] over the
/// workspace.
#[cfg(test)]
pub(crate) fn test_resolver() -> &'static ww_snapshots::Resolver {
    static RESOLVER: std::sync::LazyLock<ww_snapshots::Resolver> = std::sync::LazyLock::new(|| {
        ww_snapshots::Resolver::offline(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
    });
    &RESOLVER
}

#[cfg(test)]
mod ww_client_tests {
    use super::{ClientConfig, Commander, Error, WwClient};

    fn bare_commander() -> Commander {
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        Commander::new(tx)
    }

    /// A client of one wire line implements only `try_from_cmd`, answering `Ok` unconditionally.
    struct OneLine;
    impl WwClient for OneLine {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }
        fn try_from_cmd(_cmd: Commander) -> Result<Self, Error> {
            Ok(OneLine)
        }
    }

    #[test]
    fn from_cmd_defaults_to_unwrapping_try_from_cmd() {
        let _ = OneLine::from_cmd(bare_commander());
    }

    /// A facade of several wire lines answers `Err` for a line it has no client of (CLT-62): `from_cmd`'s default
    /// panics on it.
    struct Facade;
    impl WwClient for Facade {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }
        fn try_from_cmd(cmd: Commander) -> Result<Self, Error> {
            Err(Error::NoClientForLine {
                client: std::any::type_name::<Self>(),
                line: cmd.device_api_info().user_api_wire,
                device: Box::new(cmd.device_api_info().user_api_version.clone()),
            })
        }
    }

    #[test]
    #[should_panic]
    fn from_cmd_defaults_to_panicking_on_try_from_cmds_err() {
        Facade::from_cmd(bare_commander());
    }
}
