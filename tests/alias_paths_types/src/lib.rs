//! Type aliases whose right-hand sides name crates `tests/alias_paths_api` doesn't depend on: `exact_units` behind
//! `ww_si`'s aliases, and `standalone_units`, which nothing re-exports. Code generated for that API names these
//! types by the aliases, the paths its source writes, not by the crates the aliases expand to.

/// When a session started, in microseconds since the Unix epoch: `exact_units::Point<UnixEpoch, Micros<u64>>`.
pub type SessionTime = ww_si::origins::UnixMicros<u64>;

/// A point in microseconds since the Unix epoch, stored as `T`.
pub type Stamp<T> = ww_si::origins::UnixMicros<T>;

/// The supply voltage, in millivolts: a type of a crate nothing re-exports.
pub type Supply = standalone_units::Milli<standalone_units::units::Volt>;

/// Limits of a session.
pub mod limits {
    /// How long a session waits for its peer.
    pub type Timeout = ww_si::Millis<u16>;
}
