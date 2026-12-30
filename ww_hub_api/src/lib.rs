//! API of the ww hub (SRV-13, SRV-28): the per-user process that holds devices (USB, RTT, ...) and serves every
//! program of the user over a local socket (`ww_local_socket`). The hub serves it like any device serves its API, so
//! introspection, versioning, the dynamic client and Python work on it unchanged.
//!
//! The crate's version is the API's identity. [Hub::info] and [Hub::handover] are frozen: a client of any version
//! uses them to find out what hub runs and to have an older one replaced (SRV-30). Everything else evolves by the
//! usual rules (`docs/evolution/rules.md`), area by area in its own sub-trait.
#![cfg_attr(not(feature = "std"), no_std)]

use ww_api::prelude::*;
use ww_api::ww_version::WireVersion;
#[cfg(feature = "std")]
use ww_chorus_api::NodeInfoOwned;
use ww_chorus_api::{BusBitRates, NodeId, NodeInfo, UniqueId};
use ww_si::origins::UnixMillis;
use ww_si::prefix::One;
use ww_si::units::Record;
use ww_si::{Bytes, Fixed, Millis, Nanos, RangeU64};

#[ww_api_root]
pub trait Hub {
    /// What hub runs: versions, process, socket. Frozen.
    #[effect(read)]
    fn info() -> HubInfo<'i>;

    /// Hand the devices over to a newer hub listening on `socket`, then exit (SRV-30). Frozen.
    #[effect(reset)]
    fn handover(socket: &'i str) -> Result<(), HandoverError>;

    /// Who started the hub and when it would exit: the numbers behind `ww hub status`.
    #[effect(read)]
    fn status() -> HubStatus<'i>;

    /// Exit now: clients see their tunnels close, devices are released.
    #[effect(reset)]
    fn shutdown();

    /// Stay up at least `seconds` from now even without clients (a bench), `0` back to the idle timeout.
    #[effect(edit)]
    fn keep(seconds: u32);

    /// Devices, clients and what happens to them.
    ww_impl!(registry: Registry);

    /// Resources of a device one program has to itself for a while (SRV-34).
    ww_impl!(claims: Claims);

    /// How the hub keeps its devices' clocks on UTC (SRV-31).
    ww_impl!(sync: ClockSync);

    /// Live link handover from a program holding a device directly (CLT-44).
    ww_impl!(adopt: Adopt);

    /// Recording of devices' links (SRV-64): captures, saving them, live watches.
    ww_impl!(captures: Captures);

    /// CAN buses several programs share (CBUS-22).
    ww_impl!(buses: Buses);

    /// Who holds the levels of a device, and ending a hold for its program (SRV-118).
    ww_impl!(holds: Holds);

    /// Who has armed the levels of a device, and stopping a program there (SRV-122).
    ww_impl!(armed: Armed);
}

/// Levels of devices that programs arm through the trait `ww_arming::Arming` (SRV-122): a program in charge of a level
/// pings the device, and the device writes the level's safe values when the pings stop. The hub passes them on and never
/// makes one. When a program's connection closes with a level armed, the hub tells the device at once. A handover, a
/// restart or a lend ends no arming.
///
/// `arm`, `ping` and `disarm` are ordinary calls of the device's API, so the hub knows them only from [Armed::tell].
/// To [Claims] `arm` is a write: another program's claim at, above or under the level refuses it. A ping and a disarm
/// pass, for the device compares the secret they carry.
#[ww_trait]
pub trait Armed {
    /// The caller is about to arm the level at `level` of the device `key`, or has it armed: before the first `arm`, and
    /// after each reconnect to a hub. The client library says it by itself, for the connection of the same program.
    ///
    /// `arming` is the item id of the trait's mount in the level, `of` the trait it is. `who` is the program's name, `time`
    /// the time in force, `None` when the program doesn't know it yet. The program's secret is never in it.
    #[effect(edit)]
    fn tell(
        key: &'i str,
        level: RefVec<'i, UNib32>,
        arming: UNib32,
        of: TraitId<'i>,
        who: &'i str,
        time: Option<Millis<UNib32>>,
    ) -> Result<(), TellError>;

    /// The levels of the device `key` that programs behind this hub have armed, as far as they told it. The device alone
    /// knows whether a time ran out since the last ping ([ArmedEntry::pinged]).
    #[effect(read)]
    fn list(key: &'i str) -> RefVec<'i, ArmedEntry<'i>>;

    /// Stops the program that has the level `id` of the device `key` armed: the device writes the level's safe values.
    /// Any program may do this, whoever has the claim. The stopped one hears it at its next ping. It stays connected and
    /// can arm the level again.
    #[effect(actuate)]
    fn disarm(key: &'i str, id: ArmedId) -> Result<(), DisarmError<'i>>;
}

/// A trait of a crate on one line of its wire format.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct TraitId<'i> {
    /// Name of the crate: `ww_arming`.
    pub crate_id: &'i str,
    /// Name of the trait: `Arming`.
    pub name: &'i str,
    /// The crate's wire version.
    pub wire: WireVersion,
}

/// An armed level of one device, unique while the hub has the device open. Another one after a program armed the level
/// again.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Clone, Copy, Debug, PartialEq, Eq, Hash)
)]
pub struct ArmedId(pub u32);

/// One armed level, see [Armed::list].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct ArmedEntry<'i> {
    /// Its id for [Armed::disarm].
    pub id: ArmedId,
    /// The level: resource ids from the device's root, array indices included.
    pub path: RefVec<'i, UNib32>,
    /// The name of the program.
    pub who: &'i str,
    /// How long the device waits for a ping, `None` while the hub doesn't know it.
    pub time: Option<Millis<UNib32>>,
    /// The connection the last ping came through.
    pub client: ClientEntry<'i>,
    /// When the hub first heard of the arming.
    pub since: UnixMillis<u64>,
    /// When the hub passed on the last ping.
    pub pinged: UnixMillis<u64>,
}

/// Why [Armed::tell] failed. The program arms the level all the same, without the hub's help.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum TellError {
    /// The hub can't read the calls of this trait, or of this version of it
    UnknownTrait,
    /// By the device's API there is no such trait at this level
    NoSuchLevel,
    /// The caller has no connection to this device through this hub
    NotConnected,
}

ww_api::api_error!(TellError);

/// Why [Armed::disarm] failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum DisarmError<'i> {
    /// No such level: it was disarmed, or its program left
    UnknownId,
    /// The device didn't answer: the level may be armed still
    NoAnswer,
    /// The device refused (why)
    Refused { why: &'i str },
}

ww_api::api_error!(DisarmError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(DisarmErrorOwned);

/// Holds on the levels of devices (SRV-118): a program in charge of a level gives the device signs of life, and the
/// device takes the level to its safe state when they stop. The hub passes them on and never makes one. When a
/// program's connection closes with a hold open, the hub tells the device at once. A handover, a restart or a lend
/// ends no hold.
///
/// To [Claims] a hold is a write: another program's claim at, above or under the level refuses it.
#[ww_trait]
pub trait Holds {
    /// The open holds on the device `key` whose programs go through this hub, as far as it heard. The device alone
    /// knows whether one ran out since its last sign of life ([HoldEntry::fed]).
    #[effect(read)]
    fn list(key: &'i str) -> RefVec<'i, HoldEntry<'i>>;

    /// Ends the hold `id` on the device `key` for its program: the device takes the level to its safe state as if the
    /// program were lost. Any program may do this, whoever has the claim. The holder hears it at its next sign of
    /// life. It stays connected and can take the level again.
    #[effect(actuate)]
    fn end(key: &'i str, id: HoldId) -> Result<(), EndHoldError<'i>>;
}

/// A hold on one device, unique while the hub has the device open. Another one after the program took the level again.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Clone, Copy, Debug, PartialEq, Eq, Hash)
)]
pub struct HoldId(pub u32);

/// One open hold, see [Holds::list].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct HoldEntry<'i> {
    /// Its id for [Holds::end].
    pub id: HoldId,
    /// The level: resource ids from the device's root, array indices included. `None` when the program named the
    /// level by its trait.
    pub path: Option<RefVec<'i, UNib32>>,
    /// The name the program gave with the hold. Empty when the hub saw only its signs of life.
    pub who: &'i str,
    /// The connection the last sign of life came through.
    pub client: ClientEntry<'i>,
    /// When the hub first heard of the hold.
    pub since: UnixMillis<u64>,
    /// When the hub passed on the last sign of life.
    pub fed: UnixMillis<u64>,
}

/// Why [Holds::end] failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum EndHoldError<'i> {
    /// No such hold: it ended, or its program left
    UnknownHold,
    /// The device didn't answer: the hold may be open still
    NoAnswer,
    /// The device refused (why)
    Refused { why: &'i str },
}

ww_api::api_error!(EndHoldError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(EndHoldErrorOwned);

/// A program holding a device directly hands its live link to the hub (CLT-44, `docs/transport/hub.md`): the hub goes
/// on with the same link, so the device never sees a reconnect, and the program goes on through the hub. In two steps,
/// so that either side dying on the way leaves one working holder: until the commit the program still has the device.
#[ww_trait]
pub trait Adopt {
    /// Prepares to adopt the link `snapshot` describes (`wire_weaver_client::adopt::HandoverOwned`: the link residual and
    /// the medium residual, internal state of the same `wire_weaver_client` major.minor): checks it, keeps others from
    /// opening the device meanwhile and reserves the program's tunnel. Answers the id for [Adopt::commit] and the
    /// tunnel's preamble. Forgotten when this connection closes before the commit.
    #[effect(edit)]
    fn prepare(snapshot: RefVec<'i, u8>) -> Result<u64, AdoptError<'i>>;

    /// The program let go of the device: the hub opens it and goes on with the link. The program's tunnel (preamble
    /// `Device(key)` with the id, `ww_byte_stream::TAG_ADOPT`) must come within 5 s, or the hub takes the program as
    /// gone.
    #[effect(edit)]
    fn commit(id: u64) -> Result<(), AdoptError<'i>>;

    /// [Adopt::prepare] for a link with streams or observed levels in mount slots that check which API a request was
    /// built for (SRV-129). A hub without this method would lose them, so it must not be asked to prepare such a link:
    /// it answers that it has no such method, and the program still has the device.
    #[effect(edit)]
    fn prepare_in_slots(snapshot: RefVec<'i, u8>) -> Result<u64, AdoptError<'i>>;
}

/// Devices the hub knows and the programs connected to it.
#[ww_trait]
pub trait Registry {
    /// Every device seen, open or not.
    #[effect(read)]
    fn devices() -> RefVec<'i, DeviceEntry<'i>>;

    /// Every connected program.
    #[effect(read)]
    fn clients() -> RefVec<'i, ClientEntry<'i>>;

    /// Open the device now and keep it (`ww hub take`), so programs reach it through the hub from their first call.
    #[effect(edit)]
    fn take(key: &'i str) -> Result<(), TakeError<'i>>;

    /// Plug, open, close and client changes, as they happen.
    stream!(events: Event<'i>);
}

/// Claims on resources of devices (SRV-34): while a program holds one, the hub answers other programs' calls and
/// property writes at or under the claimed path itself, with `Common(InUse)` naming the holder, without reaching the
/// device; their reads, streams and observing stay open (taken too for a `#[claim(observe)]` resource). Which
/// resources can be claimed, and how, is in the device's API (`#[claim(..)]`, `docs/api/metadata.md`); a device's
/// root always can, exclusively.
///
/// A claim belongs to the program's client instance (the instance id of its `ClientMeta`, CLT-41) as the OS user it
/// runs as: every connection of that instance, to the hub's API and to the device, may use the resource. It is
/// released by [Claims::release], when the instance's last connection closes (a crash frees it), or after its ttl.
///
/// Device-wide exclusive access (SRV-32: firmware updates, settings writes) is a claim on the root path: every other
/// program's calls and writes are refused, and the hub pauses its clock steering of the device (SRV-31) while it is
/// held. [Claims::lend] goes one step further for a tool that isn't a WireWeaver program (probe-rs, dfu-util).
#[ww_trait]
pub trait Claims {
    /// Claims the resource at `path` (resource ids from the device's root, array indices included, as in a request)
    /// of the device `key` for `purpose` (shown to others), for `ttl_s` seconds or until released.
    #[effect(edit)]
    fn claim(
        key: &'i str,
        path: RefVec<'i, UNib32>,
        purpose: &'i str,
        ttl_s: Option<u32>,
    ) -> Result<u32, ClaimError<'i>>;

    /// Releases a claim this client instance holds. A lent device ([Claims::lend]) is returned: the hub opens it
    /// again if it held it before.
    #[effect(edit)]
    fn release(id: u32) -> Result<(), ReleaseError>;

    /// Claims held on the device `key`.
    #[effect(read)]
    fn claims(key: &'i str) -> RefVec<'i, ClaimEntry<'i>>;

    /// Lends the device `key` to a program outside the hub (`ww hub lend`, SRV-32): a root claim, and the hub closes
    /// the device (its tunnels see a disconnect with `ww_byte_stream::DISCONNECT_LENT`) and doesn't open it again
    /// until the claim is released, answering new tunnels `Status::Lent` meanwhile. Returns once the device is
    /// closed, so the other program can open it right after.
    #[effect(edit, reset)]
    fn lend(key: &'i str, purpose: &'i str, ttl_s: Option<u32>) -> Result<u32, ClaimError<'i>>;

    /// Gives the device `key` to the calling program to hold directly (CLT-97, `Commander::move_to_direct`). It is a
    /// [Claims::lend] to the caller itself, refused while another program uses the device through the hub. The hub
    /// closes the device first, then the caller's tunnels with `ww_byte_stream::DISCONNECT_MOVED`, so the caller
    /// opens it at once. The device stays closed until the claim goes, and the hub doesn't open it again then.
    /// Returns the claim's id: the caller releases it once it holds the device.
    #[effect(edit, reset)]
    fn give(key: &'i str) -> Result<u32, GiveError<'i>>;

    /// Gives the device `key` to the calling program with its live link (CLT-98, `Commander::move_to_direct`): the
    /// device sees no reconnect. The caller paused its only tunnel to the device after writing `written` messages
    /// to it. The hub forwards them all, pauses its own link, closes the tunnel with
    /// `ww_byte_stream::DISCONNECT_MOVED` and answers the link's state. Refused as [Claims::give] is, and with
    /// [GiveError::NotLive] when the link can't go over live: the caller then uses [Claims::give].
    #[effect(edit, reset)]
    fn give_live(
        key: &'i str,
        written: Fixed<Message, One, u64>,
    ) -> Result<GivenBack<'i>, GiveError<'i>>;
}

ww_si::unit! {
    /// A whole message of a link, counted.
    pub struct Message = "message", base;
}

/// A device's live link the hub gave back, see [Claims::give_live].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct GivenBack<'i> {
    /// The claim on the device: the caller releases it once it holds the device.
    pub claim: u32,
    /// The paused link (`wire_weaver_client::adopt::HandoverOwned`: the link residual and the medium residual,
    /// internal state of the same `wire_weaver_client` major.minor).
    pub handover: RefVec<'i, u8>,
    /// The caller's requests the device has not answered yet.
    pub in_flight: RefVec<'i, SeqMap>,
}

/// One request in flight, see [GivenBack::in_flight].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct SeqMap {
    /// The request's seq on the device's link (a raw protocol field).
    pub device: UNib32,
    /// The request's seq on the caller's tunnel (a raw protocol field).
    pub tunnel: UNib32,
}

/// Clock sync of the hub's devices (SRV-31): the hub steers every device it holds open that serves
/// `ww_timebase::Clock` with the `host_sync` group, wherever in its API, onto this PC's UTC (`ww_clock_sync`), and
/// keeps such a device open for [ClockSync::linger] after its last client left, so short commands don't leave it
/// coasting. Programs see the steering here instead of steering themselves (`ww sync` with a hub).
#[ww_trait]
pub trait ClockSync {
    /// Every device the hub holds open, with how its clock is steered.
    #[effect(read)]
    fn devices() -> RefVec<'i, SyncEntry<'i>>;

    /// Steering on (the default) or off, for the device `key` or, with `None`, for every device (a device's own
    /// setting is then dropped). A device whose steering goes off coasts in holdover.
    #[effect(edit)]
    fn set_enabled(key: Option<&'i str>, on: bool);

    /// How long a steered device stays open after its last client left, in seconds: `Some(0)` only while clients
    /// are connected, `None` forever (a bench). The hub's default is 30 min (`WW_HUB_SYNC_LINGER`).
    #[effect(edit)]
    property!(rw linger: Option<u32>);

    /// Each device's [SyncEntry] whenever it changes, a few times a second at most per device.
    stream!(stats: SyncEntry<'i>);
}

/// How one device's clock is steered, see [ClockSync::devices].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq))]
pub struct SyncEntry<'i> {
    /// The device's key, as in [DeviceEntry::key].
    pub key: &'i str,
    pub phase: SyncPhase<'i>,
    /// The device's sync state at the last check (`Acquiring`, `Locked`, `Holdover`, ...), `None` before one.
    pub state: Option<ww_timebase::SyncState>,
    /// The source the device follows, as it answered the last steer point.
    pub source: Option<ww_timebase::SyncSource>,
    /// The host whose steer points the device follows, by its own word: the hub itself, or a program on another PC
    /// or with another link to the device; `None` when the device doesn't tell.
    pub steerer: Option<ww_timebase::Steerer<'i>>,
    /// Another steerer the device only notes.
    pub noted: Option<ww_timebase::Steerer<'i>>,
    /// The device follows the hub's points; `None` when it doesn't tell.
    pub followed: Option<bool>,
    /// The device clock's rate against this PC's, in ppb (negative: it runs fast).
    pub rate_ppb: Option<i32>,
    /// The rate came from the rate cache (this PC measured it before), not yet from this connection's readings.
    pub rate_from_cache: bool,
    /// Shortest round trip of the readings in the fit, ns.
    pub min_rtt_ns: Option<u64>,
    /// The device's shared time minus this PC's UTC at the last check (`shared_now`), ns, good to half of
    /// `check_rtt_ns`.
    pub residual_ns: Option<i64>,
    /// Round trip of the last check, ns.
    pub check_rtt_ns: Option<u64>,
    /// The device's own bound of its error against UTC, µs.
    pub error_us: Option<u32>,
    /// Offset the device still slews in, µs.
    pub slew_us: Option<i32>,
    /// Readings in the fit's window.
    pub samples: u32,
    /// Steer points the device answered.
    pub steers: u64,
    /// The device restarted (its clock went backwards) this often while steered.
    pub restarts: u32,
    /// The last error of a call, `None` once a call works again.
    pub error: Option<&'i str>,
}

/// What the hub does with a device's clock, see [SyncEntry::phase].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum SyncPhase<'i> {
    /// Looking at the device's API
    Starting,
    /// Steering it
    Steering,
    /// Steering is off for it (`ClockSync::set_enabled`, `WW_HUB_SYNC=off`)
    Off,
    /// Paused while a program has the whole device to itself (SRV-32)
    Paused,
    /// The device has no `ww_timebase::Clock` with `host_sync`
    Unsupported,
    /// Steering failed to start
    Failed { why: &'i str },
}

/// Why [Adopt::prepare] or [Adopt::commit] failed: the program goes on with the device itself, or hands it over by
/// releasing it (CLT-43).
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum AdoptError<'i> {
    /// The hub is built with another `wire_weaver_client` minor (its version)
    Versions { hub: &'i str },
    /// The snapshot can't be adopted
    Snapshot { why: &'i str },
    /// The hub holds the device already, it is lent, or another adoption of it is under way
    Busy,
    /// No adoption with this id was prepared on this connection
    UnknownId,
    /// The hub couldn't open the device
    Open { why: &'i str },
}

ww_api::api_error!(AdoptError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(AdoptErrorOwned);

/// See [Hub::info].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct HubInfo<'i> {
    /// `ww_hub` crate version: newer replaces older (SRV-30).
    pub hub_version: &'i str,
    /// `wire_weaver` version the hub is built with.
    pub ww_version: &'i str,
    pub pid: u32,
    /// Executable the hub runs from.
    pub exe: &'i str,
    /// Start time, ms since the Unix epoch.
    pub started_ms: u64,
    /// Socket path (Windows: the pipe's path in the runtime dir it is named after).
    pub socket: &'i str,
}

/// See [Hub::status].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct HubStatus<'i> {
    /// Program (and pid) that started the hub, as the starter said (`WW_HUB_STARTED_BY`) or the parent process's name;
    /// empty if unknown.
    pub started_by: &'i str,
    /// Idle exit, seconds without connections.
    pub idle_exit_s: u32,
    /// Seconds until the hub exits if nothing connects, `None` while a program is connected or the hub is kept.
    pub exits_in_s: Option<u32>,
    /// Seconds left of `Hub::keep`, `None` if not kept.
    pub keep_left_s: Option<u32>,
    /// Open connections of any kind (programs on the hub API and on devices).
    pub connections: u32,
    /// The hub records: its host gave it a capture host, so [Captures::start] works. A hub without one answers
    /// [CaptureError::NotAvailable].
    #[default = false]
    pub captures: bool,
}

/// Why [Hub::handover] was refused.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum HandoverError {
    /// The new hub isn't newer than this one
    NotNewer,
    /// Nothing answers on the socket given
    Unreachable,
}

ww_api::api_error!(HandoverError);

/// One device, see [Registry::devices].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct DeviceEntry<'i> {
    /// Stable key: `usb:<vid>:<pid>:<serial>[:<iface>]`, `rtt:<probe serial>:<chip>`, ...; the preamble's target.
    pub key: &'i str,
    pub product: &'i str,
    pub serial: &'i str,
    /// The device's API, `crate@version`, once known.
    pub api: Option<&'i str>,
    pub state: DeviceState<'i>,
    /// Connections to it through the hub.
    pub tunnels: u32,
    /// Where it is connected, e.g. `usb 3-1.2 c0de:cafe`; `None` if unknown (a device known from its lock file only).
    #[default = None]
    pub location: Option<&'i str>,
    /// User assigned label, `None` if not set.
    #[default = None]
    pub label: Option<&'i str>,
    /// Truncated API hash without docs, `None` if not reported.
    #[default = None]
    pub api_hash: Option<&'i str>,
    /// The device's short product name (`pw`, API-81) from its API, `None` if the API declares none or the device
    /// doesn't say. Lower-case letters and digits only: apps name devices from it with a number, `pw0`.
    #[default = None]
    pub short_name: Option<&'i str>,
    /// Number and revision of the device's board, `b135b` (SRV-112), from its USB API id; `None` if the device doesn't
    /// say. Lower-case letters and digits only.
    #[default = None]
    pub board: Option<&'i str>,
}

/// See [DeviceEntry::state].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum DeviceState<'i> {
    /// Known from before, not plugged in now
    Absent,
    /// Plugged in, not opened by the hub
    Present,
    /// Opened by the hub
    Open,
    /// Another program holds it directly
    HeldElsewhere { holder: Holder<'i> },
    /// The hub's task for it failed
    Faulted { why: &'i str },
    /// Lent out to another program with a claim on its root ([Claims::lend], `ww hub lend`): closed by the hub until
    /// it is returned. The claim names who borrowed it, what for and since when.
    Lent { claim: ClaimEntry<'i> },
}

/// A program holding a device, from its lock file (CLT-38).
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct Holder<'i> {
    pub pid: u32,
    pub program: &'i str,
    pub exe: &'i str,
    /// `direct` or `hub`
    pub mode: &'i str,
    /// Since when, ms since the Unix epoch.
    pub since_ms: u64,
}

/// Why [Registry::take] failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum TakeError<'i> {
    /// No device with this key is plugged in
    UnknownDevice,
    /// Another program holds it directly
    HeldElsewhere { holder: Holder<'i> },
    /// Opening it failed
    Failed { why: &'i str },
}

ww_api::api_error!(TakeError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(TakeErrorOwned);

/// One connected program, see [Registry::clients]: what its link setup said about it (`ww_link::ClientMeta`, CLT-41)
/// and what the OS says.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct ClientEntry<'i> {
    /// Hub-wide id of the connection
    pub id: u32,
    /// Process id the OS reports for the other end (Linux, Windows), else the one the program sent, `0` if neither.
    pub pid: u32,
    /// Program name, as the program sent it.
    pub program: &'i str,
    /// `Cli`, `Gui`, `Notebook`, `Service`, `Hub`, `Test`, empty if not sent.
    pub kind: &'i str,
    pub user: &'i str,
    pub host: &'i str,
    /// Shared by every connection of one client object.
    pub instance_id: u64,
    /// Connected since, ms since the Unix epoch.
    pub since_ms: u64,
}

/// What a claim takes from other programs, as the device's API says (`#[claim(..)]`).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum ClaimKind {
    /// One holder: others' calls and writes are refused
    Exclusive,
    /// Several holders together: calls and writes of programs without a claim are refused
    Shared,
    /// One holder: others' calls, writes, reads, streams and observing are refused
    Observe,
}

/// One claim, see [Claims::claims].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct ClaimEntry<'i> {
    pub id: u32,
    pub key: &'i str,
    pub path: RefVec<'i, UNib32>,
    pub kind: ClaimKind,
    /// The resource's `#[label]`, empty without one.
    pub label: &'i str,
    pub purpose: &'i str,
    /// The connection that claimed it (its instance's other connections share the claim).
    pub holder: ClientEntry<'i>,
    /// Claimed at, ms since the Unix epoch.
    pub since_ms: u64,
    /// Released by itself then, ms since the Unix epoch.
    pub expires_ms: Option<u64>,
    /// The device is lent out with it ([Claims::lend]): closed by the hub until the claim is released.
    #[default = false]
    pub lent: bool,
}

/// Why [Claims::claim] failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum ClaimError<'i> {
    /// No device with this key, or it can't be opened
    UnknownDevice,
    /// The device's API isn't known (introspection disabled or failed): only its root can be claimed
    ApiUnknown,
    /// The path names no resource of the device's API
    BadPath,
    /// The resource isn't marked `#[claim]` in the device's API
    NotClaimable,
    /// Another program holds a claim on this resource, or has a hold (SRV-118) at, above or under it: then `claim`
    /// has id 0, the held level's path, and the program that holds it
    InUse { claim: ClaimEntry<'i> },
    /// Another program holds a claim on a resource above or below this one, or one sharing its pins or peripherals
    Overlap { claim: ClaimEntry<'i> },
}

ww_api::api_error!(ClaimError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(ClaimErrorOwned);

/// Why [Claims::give] failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum GiveError<'i> {
    /// The hub doesn't hold the device open
    NotOpen,
    /// Other programs use the device through the hub: moving it would cut them off
    InUse {
        clients: RefVec<'i, ClientEntry<'i>>,
    },
    /// Another program holds a claim on the device
    Claimed { claim: ClaimEntry<'i> },
    /// [Claims::give_live] only: the link can't go over live (why); [Claims::give] still can
    NotLive { why: &'i str },
}

ww_api::api_error!(GiveError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(GiveErrorOwned);

/// Why [Claims::release] failed.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum ReleaseError {
    /// No such claim, or it was released already
    UnknownClaim,
    /// The claim belongs to another program
    NotHolder,
}

ww_api::api_error!(ReleaseError);

/// See [Registry::events].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Event<'i> {
    Plugged {
        key: &'i str,
    },
    Unplugged {
        key: &'i str,
    },
    Opened {
        key: &'i str,
    },
    Closed {
        key: &'i str,
    },
    ClientJoined {
        id: u32,
        program: &'i str,
    },
    ClientLeft {
        id: u32,
    },
    /// A program outside the hub took or released a device
    HolderChanged {
        key: &'i str,
    },
    /// This hub hands over to a newer one: reconnect (SRV-30)
    Handover,
    /// A resource was claimed (SRV-34)
    Claimed {
        key: &'i str,
        id: u32,
    },
    /// A claim was released, by its holder, its holder leaving or its ttl
    Released {
        key: &'i str,
        id: u32,
    },
    /// The device was lent to a program outside the hub with the claim `id` (SRV-32), and closed
    Lent {
        key: &'i str,
        id: u32,
    },
    /// A lent device was returned: the hub opens it again on demand (at once if it held it before)
    Returned {
        key: &'i str,
    },
}

/// Longest device key [Captures::start] takes.
pub const MAX_KEY_LEN: usize = 1024;
/// Longest path [Captures::save] takes.
pub const MAX_PATH_LEN: usize = 4096;
/// Captures a hub holds at once.
pub const MAX_CAPTURES: usize = 64;
/// Client instances sharing one capture ([Captures::start]).
pub const MAX_CAPTURE_CLIENTS: usize = 16;
/// Captures relaying hubs hold at once, all of them together.
pub const MAX_RELAY_CAPTURES: usize = 4;
/// A [CapturePage] is at most this long on the wire: the hub fills pages up to it. One entry always fits.
pub const MAX_CAPTURE_PAGE_BYTES: usize = 49_152;
/// Watches one connection holds at once ([Captures::watch]), and the length of `watches[]`.
pub const MAX_WATCHES: usize = 16;
/// Entries in one [RecordBatch].
pub const MAX_BATCH_ENTRIES: usize = 256;
/// Longest record item in a [RecordBatch]: a longer one is sent as a [GapCause::TooLong] gap.
pub const MAX_ITEM_LEN: usize = 32_768;
/// Longest link key in a [WatchEntry::Link] (`ww_tap::LinkKey`'s bytes).
pub const MAX_LINK_KEY_LEN: usize = 1024;
/// A [RecordBatch] is at most this long on the wire: the hub fills batches up to it.
pub const MAX_BATCH_BYTES: usize = 49_152;
/// Smallest RAM limit of a capture: 64 KiB.
pub const RAM_MAX_MIN: u64 = 65_536;
/// Largest RAM limit of a capture: 16 GiB.
pub const RAM_MAX_MAX: u64 = 17_179_869_184;
/// RAM limit of a capture that asks for none: 32 MiB, about 1 s at 40 MB/s, minutes at a USB device's few hundred
/// KB/s.
pub const RAM_MAX_DEFAULT: u64 = 33_554_432;

/// A capture's RAM limit: what of its records the hub keeps in memory while it isn't saved; at the limit the oldest
/// go, counted, and an [Pressure::Everything] watch behind them gets a [GapCause::RamLimit] gap.
pub type RamMax = Bytes<u64, RangeU64<RAM_MAX_MIN, RAM_MAX_MAX>>;

/// Records the links of the hub's devices (SRV-64): sessions, link events, frames and messages both ways, and which
/// client sent which request (`ww_tap::ClientMap`). A capture is a run of the hub's capture host (eventfull), kept in
/// the hub's RAM up to its limit until it is saved to a file. The hub taps a device only while a capture of it
/// exists, opening it for that if needed; recording reads traffic and changes nothing on the device, so it needs no
/// claim.
///
/// A capture belongs to the client instances that started it (as claims do, `Claims`): it ends when the last one
/// stops it or leaves. A saved capture's file is then closed as written; an unsaved one's records are dropped. A
/// capture nobody holds never records on: a program that wants to record stays connected. Only a client instance
/// with a part in a capture (it started or joined it) may `discard` it or `set_ram_max`. A hub whose host gave it no
/// capture host answers [CaptureError::NotAvailable] ([HubStatus::captures] says so beforehand).
///
/// A relaying hub (`ClientMeta` kind `Hub`; federation, SRV-33, has no trust model yet) may only `start` and `stop`,
/// at most [MAX_RELAY_CAPTURES] captures for all relaying hubs together; every other method is refused
/// [CaptureError::NotAllowed]: a remote peer would write files, read traffic, or touch others' captures on this PC.
/// What a relaying hub asks for never widens a capture others started (what it records, its RAM limit).
///
/// Who has a part in a capture, and who is a relaying hub, is what the client says of itself (its `ClientMeta`
/// instance id and kind): it holds between programs of the same OS user, the only ones the hub's socket lets in.
/// Federation must take the principal from the transport before these checks mean anything across PCs.
///
/// `client_map` records each forwarded request as it is sent, with the device seq it went out with, whether or not an
/// answer ever comes.
#[ww_trait]
pub trait Captures {
    /// Records the device `key` (opened if needed, kept open while recorded). Several clients share one capture of a
    /// device: the same id, `record` the union of what they asked for, `ram_max` the largest; `links` is fixed by the
    /// first start. Starting a capture this client instance has already is answered with its id. At most
    /// [MAX_CAPTURE_CLIENTS] client instances share one capture.
    #[effect(edit, job)]
    fn start(
        key: MaxLen<&'i str, MAX_KEY_LEN>,
        options: CaptureOptions,
    ) -> Result<CaptureId, CaptureError<'i>>;

    /// This client instance's interest in the capture ends; the capture ends when no client is left: its file, if
    /// saved, is closed as written, else its records are dropped.
    #[effect(edit)]
    fn stop(id: CaptureId) -> Result<(), CaptureError<'i>>;

    /// Saves the capture to `path` on the hub's PC as a project file with one run: what is in the hub's RAM now, then
    /// everything after, until the capture ends (its last client stops it or leaves). `path` is absolute, names no
    /// existing file (nothing is overwritten) and its directory exists; the hub writes it as its own user, readable
    /// only by that user. A failed save removes the file it created.
    #[effect(persist, job)]
    fn save(
        id: CaptureId,
        path: MaxLen<&'i str, MAX_PATH_LEN>,
    ) -> Result<SaveInfo<'i>, CaptureError<'i>>;

    /// Ends the capture for every client and drops what is in RAM. A file it was saved to stays as written. Only a
    /// client instance with a part in the capture may (the instance id the client gave, see [Captures]).
    #[effect(destructive)]
    fn discard(id: CaptureId) -> Result<(), CaptureError<'i>>;

    /// Changes the capture's RAM limit while it runs, for every client. Only a client instance with a part in the
    /// capture may (the instance id the client gave, see [Captures]).
    #[effect(edit)]
    fn set_ram_max(id: CaptureId, ram_max: RamMax) -> Result<(), CaptureError<'i>>;

    /// The captures the hub holds, by id, from the first after `after`: as many as fit [MAX_CAPTURE_PAGE_BYTES];
    /// [CapturePage::more] says whether to ask again after the last one.
    #[effect(read)]
    fn captures(after: Option<CaptureId>) -> Result<CapturePage<'i>, CaptureError<'i>>;

    /// A watch of the capture: its records from now on, sent on `watches[w].records` once that stream is opened,
    /// read as `pressure` says. Ends with the stream's close, the capture's end, or the connection.
    #[effect(edit)]
    fn watch(id: CaptureId, pressure: Pressure) -> Result<WatchId, CaptureError<'i>>;

    ww_impl!(watches[]: Watch);
}

/// A watch of a capture ([Captures::watch]), at its [WatchId] in `watches[]`.
#[ww_trait]
pub trait Watch {
    /// Batches of the capture's records, in order per link and stream: a link before its records, gaps where records
    /// were skipped, with their cause.
    stream!(records: RecordBatch<'i>);
}

/// A capture of the hub, unique while the hub runs.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)
)]
pub struct CaptureId(pub u32);

/// A watch of one connection: its index in `watches[]`, below [MAX_WATCHES].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)
)]
pub struct WatchId(pub u32);

/// A link of a capture: `n` of its track paths `link[n]`, in the order the capture saw the link (by peer: the
/// peer's first link).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)
)]
pub struct LinkNo(pub u32);

/// What a capture records, see [Captures::start].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct CaptureOptions {
    /// What is recorded besides sessions and link events.
    pub record: RecordWhat,
    pub links: LinkIds,
    /// RAM limit, `None` for [RAM_MAX_DEFAULT].
    pub ram_max: Option<RamMax>,
}

/// What a capture records besides sessions and link events, always recorded.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, Default, PartialEq, Eq)
)]
pub struct RecordWhat {
    /// Frames both ways, as the medium carries them.
    pub frames: bool,
    /// Link messages both ways.
    pub messages: bool,
}

/// How a capture names its links in track paths.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, Default, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum LinkIds {
    /// `link[{peer}]`: one row per device across reconnects
    #[default]
    ByPeer,
    /// `link[n]` in the order of connections: one row per connection
    ByIndex,
}

/// How a watch reads a capture faster than the client takes it.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Clone, Copy, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Pressure {
    /// Real time or nothing: when the watch is more than `behind_max` behind the newest record, it skips to the
    /// newest and sends a [GapCause::FellBehind] gap.
    RealTime { behind_max: Behind },
    /// Everything, in order, as fast as the client reads; skips only what the capture dropped at its RAM limit
    /// before the watch got to it ([GapCause::RamLimit]).
    Everything,
}

/// How far a [Pressure::RealTime] watch may fall behind.
#[derive_shrink_wrap(borrowed, owned(feature = "std"), derive(Clone, Copy, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum Behind {
    Records(Fixed<Record, One, u64>),
    /// In the capture's clock
    Time(Nanos<u64>),
}

/// See [Captures::save].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct SaveInfo<'i> {
    /// The file, as given.
    pub path: &'i str,
    /// Records written when `save` answered: what was in RAM.
    pub records: Fixed<Record, One, u64>,
    /// Records the capture dropped at its RAM limit before the save: the file lacks them at its start.
    pub dropped: Fixed<Record, One, u64>,
}

/// Captures from [Captures::captures].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct CapturePage<'i> {
    pub entries: MaxLen<RefVec<'i, CaptureEntry<'i>>, MAX_CAPTURES>,
    /// More captures follow the last entry.
    pub more: bool,
}

/// One capture, see [Captures::captures].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct CaptureEntry<'i> {
    pub id: CaptureId,
    /// The device, as in [DeviceEntry::key].
    pub key: &'i str,
    /// What it records, for all its clients together.
    pub options: CaptureOptions,
    /// The file it is saved to, `None` while unsaved.
    pub saved_to: Option<&'i str>,
    /// Client instances that started it and haven't stopped it: a connection of each that is open now, a
    /// [ClientEntry::id] (`Hub::clients` has the rest).
    pub clients: MaxLen<RefVec<'i, u32>, MAX_CAPTURE_CLIENTS>,
    /// Open watches of it, over every connection.
    pub watches: u32,
    pub stats: CaptureStats,
    /// A tap of the capture panicked (a capture host's bug) and was dropped: that link records no more.
    pub broken: bool,
}

/// Counters of a capture, kept by the capture host.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, Default, PartialEq, Eq)
)]
pub struct CaptureStats {
    /// Links seen.
    pub links: u32,
    /// Records kept.
    pub records: Fixed<Record, One, u64>,
    /// Their item bytes.
    pub bytes: Bytes<u64>,
    /// Held in RAM now.
    pub ram: Bytes<u64>,
    /// Records the producer couldn't keep (the store fell behind).
    pub dropped_producer: Fixed<Record, One, u64>,
    /// Records dropped unsaved at the RAM limit.
    pub dropped_ram: Fixed<Record, One, u64>,
}

/// One message of [Watch::records].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct RecordBatch<'i> {
    pub entries: MaxLen<RefVec<'i, WatchEntry<'i>>, MAX_BATCH_ENTRIES>,
}

/// One entry of a [RecordBatch].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum WatchEntry<'i> {
    /// A link the watch hasn't announced yet, before any of its records: its key (`ww_tap::LinkKey`'s bytes), empty
    /// when it is named by index
    Link {
        link: LinkNo,
        key: MaxLen<RefVec<'i, u8>, MAX_LINK_KEY_LEN>,
    },
    /// A record: the item's bytes (`ww_tap::Session`, `LinkEvent`, `Frame`, `Message` or `ClientMap`, as `stream`
    /// says), stamped in the capture's clock
    Record {
        link: LinkNo,
        stream: TapStream,
        tick: Nanos<u64>,
        item: MaxLen<RefVec<'i, u8>, MAX_ITEM_LEN>,
    },
    /// Records of a link's stream the watch skipped, stamped `from` to `to`
    Gap {
        link: LinkNo,
        stream: TapStream,
        records: Fixed<Record, One, u64>,
        from: Nanos<u64>,
        to: Nanos<u64>,
        cause: GapCause,
    },
}

/// A stream of a link (`ww_tap::LinkTap`, in its declaration order, `ww_tap::ids`).
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq, Hash),
    ww_repr = unib32
)]
pub enum TapStream {
    Session,
    Events,
    TxFrames,
    RxFrames,
    TxMessages,
    RxMessages,
    ClientMap,
}

/// Why a watch skipped records, see [WatchEntry::Gap].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum GapCause {
    /// A [Pressure::RealTime] watch was more than its limit behind
    FellBehind,
    /// The capture dropped them unsaved at its RAM limit before the watch read them
    RamLimit,
    /// The record is longer than [MAX_ITEM_LEN]
    TooLong,
}

/// Why a [Captures] call failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum CaptureError<'i> {
    /// The hub records nothing: its host gave it no capture host (a test host or an example). `hub` names it,
    /// `started_by` who started it ([HubStatus::started_by])
    NotAvailable {
        hub: HubInfo<'i>,
        started_by: &'i str,
    },
    /// No device with this key, or it can't be opened
    UnknownDevice,
    /// No capture with this id, or this client instance has no part in it (`stop`)
    UnknownCapture,
    /// This client may not do it: a relaying hub's request other than `start` and `stop`, or `discard` and
    /// `set_ram_max` of a capture it has no part in
    NotAllowed { why: &'i str },
    /// `save`'s path is refused: not absolute, `..` in it, no such directory, ...
    BadPath { why: &'i str },
    /// `save`'s path names a file that exists: nothing is overwritten
    Exists,
    /// The capture is saved already, to another path
    Saved { path: &'i str },
    /// More than [MAX_CAPTURES] captures, [MAX_CAPTURE_CLIENTS] clients of one, [MAX_RELAY_CAPTURES] of relaying
    /// hubs, or [MAX_WATCHES] watches on this connection
    TooMany,
    /// The capture host failed
    Host { why: &'i str },
    /// The hub is exiting: no new capture or save
    Closing,
}

ww_api::api_error!(CaptureError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(CaptureErrorOwned);

#[cfg(feature = "std")]
impl core::fmt::Display for CaptureErrorOwned {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CaptureErrorOwned::NotAvailable { hub, started_by } => {
                let by = match started_by.is_empty() {
                    true => String::new(),
                    false => format!(", started by {started_by}"),
                };
                write!(
                    f,
                    "recording is not available: the running ww hub {} ({}{by}) is built without it; stop it with \
                     `ww hub stop`, and the next program starts a hub that records",
                    hub.hub_version, hub.exe
                )
            }
            CaptureErrorOwned::UnknownDevice => write!(f, "no such device, or it can't be opened"),
            CaptureErrorOwned::UnknownCapture => write!(f, "no such capture"),
            CaptureErrorOwned::NotAllowed { why } => write!(f, "not allowed: {why}"),
            CaptureErrorOwned::BadPath { why } => write!(f, "path refused: {why}"),
            CaptureErrorOwned::Exists => write!(f, "the file exists: nothing is overwritten"),
            CaptureErrorOwned::Saved { path } => {
                write!(f, "the capture is saved already, to {path}")
            }
            CaptureErrorOwned::TooMany => write!(
                f,
                "too many: captures (at most {MAX_CAPTURES}), clients of one capture (at most {MAX_CAPTURE_CLIENTS}), \
                 captures of relaying hubs (at most {MAX_RELAY_CAPTURES}) or watches on this connection (at most \
                 {MAX_WATCHES})"
            ),
            CaptureErrorOwned::Host { why } => write!(f, "the capture host failed: {why}"),
            CaptureErrorOwned::Closing => write!(f, "the ww hub is exiting"),
            CaptureErrorOwned::Unknown(n) => write!(f, "capture error {n} of a newer hub"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for CaptureErrorOwned {}

/// Longest name of a bus, see [Buses::attach].
pub const MAX_BUS_NAME_LEN: usize = 256;
/// Longest message to a bus, see [Buses::send].
pub const MAX_BUS_MESSAGE_LEN: usize = 4096;

/// CAN buses the hub holds for several programs at once (CBUS-22, `docs/transport/can.md`). The hub alone owns the
/// interface and is the bus's one host: it follows the nodes, hands out node ids and gives the bus its time.
///
/// A connection attaches to one bus and then exchanges Chorus messages (`ww_chorus::ChorusMessage`) with its nodes. An
/// answer reaches only the program that asked, by the block of request ids it was given; what a node sends to all or
/// to a group reaches every attached program. Everything a program has here goes with its connection.
#[ww_trait]
pub trait Buses {
    /// The buses the hub holds for programs, each with the nodes heard on it.
    #[effect(read)]
    fn list() -> RefVec<'i, BusEntry<'i>>;

    /// Attaches this connection to the bus `name`, as `--can` takes it: opened when the hub doesn't hold it yet, and
    /// closed again a while after its last program left. What the bus carries from then on waits for
    /// [Buses::feed]. A connection has one bus at a time; closing its feed leaves the bus.
    #[effect(edit)]
    fn attach(name: MaxLen<&'i str, MAX_BUS_NAME_LEN>) -> Result<BusAttached, BusError<'i>>;

    /// What the program wants the hub to do on the bus. The hub does what any attached program wants, and only
    /// listens when none wants more.
    #[effect(edit)]
    fn take_part(part: BusPart) -> Result<(), BusError<'i>>;

    /// Sends a Chorus message from the hub's node id. The answer comes once the message waits for the bus in its
    /// place: messages of one priority leave in the order their answers were given, whichever program sent them. A
    /// request id is 0 or one of [BusAttached::request_ids]. The number of a sync is the hub's: it counts the syncs of
    /// all programs.
    #[effect(edit)]
    fn send(
        destination: BusAddress,
        priority: BusPriority,
        message: MaxLen<RefVec<'i, u8>, MAX_BUS_MESSAGE_LEN>,
    ) -> Result<(), BusError<'i>>;

    /// What happens on the bus: first what the hub knows of its nodes ([BusItem::Ready] ends it), then every message
    /// for this program and what the hub learns. Ends when the bus closes, after [BusItem::Closed].
    stream!(feed: BusItem<'i>);
}

/// A bus the hub holds, see [Buses::list].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct BusEntry<'i> {
    /// The registry's key of the bus, `can:<name>`.
    pub key: &'i str,
    /// Its name, as [Buses::attach] takes it.
    pub name: &'i str,
    /// Programs attached to it.
    pub programs: Fixed<Program, One, u32>,
    /// The hub's node id on it.
    pub own: NodeId,
    /// The nodes heard, by node id.
    pub nodes: RefVec<'i, BusNodeEntry<'i>>,
}

/// A node of a bus, see [BusEntry::nodes].
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq))]
pub struct BusNodeEntry<'i> {
    /// The registry's key of the node: `can:<bus>:<unique id>`, 32 hex digits, which stays when the node gets another
    /// node id. `can:<bus>:<node id>` until the node told its unique id.
    pub key: &'i str,
    /// Its node id now.
    pub node: NodeId,
    /// Whether its heartbeats come.
    pub online: bool,
    /// What it told about itself, `None` until it did.
    pub info: Option<NodeInfo<'i>>,
}

ww_si::unit! {
    /// A program attached to a bus, counted.
    pub struct Program = "program", base;
}

/// What a program gets from [Buses::attach].
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct BusAttached {
    /// The hub's node id on the bus: what the program sends comes from it, answers are addressed to it.
    pub own: NodeId,
    /// The bus's frames.
    pub format: BusFormat,
    /// The interface's bit rates, when it tells them.
    pub bit_rates: Option<BusBitRates>,
    /// The request ids of this program, as long as it is attached.
    pub request_ids: BusRequestIds,
}

/// The request ids `first..first + count` of a program on a bus.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct BusRequestIds {
    /// The first, a `seq` of `ww_chorus::ChorusMessage`.
    pub first: UNib32,
    /// How many.
    pub count: Fixed<Message, One, u16>,
}

/// The frames of a bus.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, PartialEq, Eq),
    ww_repr = unib32
)]
pub enum BusFormat {
    /// Classic CAN frames
    Classic,
    /// Packed CAN FD frames
    Fd {
        /// Their data is sent at the data phase bit rate
        rate_switch: bool,
    },
}

/// What a program wants the hub to do on a bus, see [Buses::take_part]. A program that said nothing only listens.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    derive(Clone, Copy, Debug, Default, PartialEq, Eq)
)]
pub struct BusPart {
    /// Be the bus's host: read each node's info when it joins, and give the bus its time where the interface can.
    pub host: bool,
    /// Hand out node ids to boards without one.
    pub allocator: bool,
}

/// A 7-bit address of a bus: a node id, a group, the allocator or all.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct BusAddress(pub u8);

/// A message's priority level, 0 to 7, the highest first.
#[derive_shrink_wrap(
    borrowed,
    owned(feature = "std"),
    transparent,
    derive(Clone, Copy, Debug, PartialEq, Eq)
)]
pub struct BusPriority(pub u8);

/// What [Buses::feed] sends.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum BusItem<'i> {
    /// A Chorus message from the bus
    Message {
        source: BusAddress,
        destination: BusAddress,
        priority: BusPriority,
        bytes: RefVec<'i, u8>,
    },
    /// Messages before this one were lost, the program reads too slowly
    Missed { count: Fixed<Message, One, u64> },
    /// The hub knows what this node tells about itself
    Info { node: NodeId, info: NodeInfo<'i> },
    /// Two boards answered as one node id
    Conflict {
        node: NodeId,
        first: UniqueId,
        second: UniqueId,
    },
    /// The hub's allocator holds this node id for this board
    Allocated { unique_id: UniqueId, node: NodeId },
    /// What the hub knew when the program attached is told
    Ready,
    /// The bus closed: nothing more comes
    Closed { why: &'i str },
}

/// Why a [Buses] call failed.
#[derive_shrink_wrap(owned(feature = "std"), derive(Clone, Debug, PartialEq, Eq), ww_repr = unib32)]
pub enum BusError<'i> {
    /// The bus can't be opened: no such bus, or another program has its interface
    Open { why: &'i str },
    /// This connection is attached to a bus already
    Attached,
    /// This connection isn't attached to a bus
    NotAttached,
    /// The bus has as many programs as it can tell apart
    TooManyPrograms,
    /// Not a Chorus message, a wrong address or priority, or a request id of another program
    BadMessage { why: &'i str },
    /// This program may not do it
    NotAllowed { why: &'i str },
    /// The bus is closed
    Closed { why: &'i str },
}

ww_api::api_error!(BusError<'i>);
#[cfg(feature = "std")]
ww_api::api_error!(BusErrorOwned);

#[cfg(feature = "std")]
impl core::fmt::Display for BusErrorOwned {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BusErrorOwned::Open { why } => write!(f, "{why}"),
            BusErrorOwned::Attached => write!(f, "the connection is attached to a bus already"),
            BusErrorOwned::NotAttached => write!(f, "the connection is attached to no bus"),
            BusErrorOwned::TooManyPrograms => write!(f, "too many programs use this bus"),
            BusErrorOwned::BadMessage { why } => write!(f, "message refused: {why}"),
            BusErrorOwned::NotAllowed { why } => write!(f, "not allowed: {why}"),
            BusErrorOwned::Closed { why } => write!(f, "{why}"),
            BusErrorOwned::Unknown(n) => write!(f, "bus error {n} of a newer hub"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for BusErrorOwned {}
