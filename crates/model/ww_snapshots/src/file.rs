//! Snapshot files as `ww api save` writes them, and the checks every one passes before it is used, wherever it comes
//! from (a crate's `api_snapshots/`, the cache, Cargo's sources, an archive from the network).
//!
//! A snapshot is RON for people to read, headed by the SHA-256 of the shrink_wrap bytes it stands for
//! ([ww_self::snapshot::HASH_PREFIX]). Reading one encodes the bundle again and compares the hash with the header:
//! a file edited by hand, truncated, or written by a RON that doesn't round trip is refused. Then the bundle's own
//! crate (`ext_crates[0]`) must be the one the file name says. What a file holds is matched definition by definition
//! to the signature the device sent (see [crate::Resolver]), so these checks are about rejecting damaged files early
//! with a message that names them, not the line of trust.
//!
//! The cache keeps its snapshots in binary form instead ([render_binary], [parse_binary]): a header with the model
//! format, the length and SHA-256 of the shrink_wrap bytes, then the bytes, so reading one costs a decode instead of
//! a RON parse. A binary file of another model format is refused like a damaged one, and the cache replaces it.

use crate::limits::{RON_RECURSION_LIMIT, SNAPSHOT_FILE_BYTES_MAX};
use anyhow::{Context, Result, anyhow, bail, ensure};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::Path;
use ww_self::ApiBundleOwned;
use ww_self::snapshot;
use ww_version::{FullVersionOwned, VersionOwned, VersionTriplet, WireVersion};

/// Extension of a snapshot file.
pub const EXTENSION: &str = "ron";

/// Extension of a snapshot file in binary form, as the cache keeps them.
pub const BINARY_EXTENSION: &str = "sws";

/// First bytes of a snapshot in binary form.
const BINARY_MAGIC: [u8; 8] = *b"wwsnap\0\0";

/// Magic, model format (three `u32`), payload length (`u32`), [Snapshot::saved_hash] and the payload's SHA-256.
const BINARY_HEADER_LEN: usize = BINARY_MAGIC.len() + 12 + 4 + 32 + 32;

/// A snapshot read from its text, checked.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub bundle: ApiBundleOwned,
    /// The shrink_wrap bytes the file stands for, in this build's model format.
    pub bytes: Vec<u8>,
    /// The SHA-256 the RON file's header names: of the bundle's bytes in the model format it was saved in. The binary
    /// form keeps it, so a snapshot copied already is told by its header alone.
    pub saved_hash: [u8; 32],
}

impl Snapshot {
    /// The crate and version the snapshot is of: `ext_crates[0]`.
    pub fn version(&self) -> &FullVersionOwned {
        // checked by `parse`
        &self.bundle.ext_crates[0]
    }
}

/// `ww_adc_0_3_0.ron`: the file name of the snapshot of `version`.
pub fn file_name(version: &FullVersionOwned) -> String {
    format!("{}.{EXTENSION}", version.filename_friendly())
}

/// `ww_adc_0_3_0.sws`: the file name of the snapshot of `version` in binary form.
pub fn binary_file_name(version: &FullVersionOwned) -> String {
    format!("{}.{BINARY_EXTENSION}", version.filename_friendly())
}

/// The crate and version a snapshot file name names, `None` for any other name: a per-root snapshot
/// (`api_0_1_0.wire_v2.Thermo@w2.1.ron`, EVO-38), a stray file, a name with path pieces in it.
pub fn parse_file_name(name: &str) -> Option<FullVersionOwned> {
    parse_stem(name.strip_suffix(".ron")?)
}

/// As [parse_file_name], for the name of a snapshot in binary form ([binary_file_name]).
pub fn parse_binary_file_name(name: &str) -> Option<FullVersionOwned> {
    parse_stem(name.strip_suffix(".sws")?)
}

/// The crate and version of [parse_file_name] or [parse_binary_file_name], whichever form `name` is of.
fn parse_any_file_name(name: &str) -> Option<FullVersionOwned> {
    parse_file_name(name).or_else(|| parse_binary_file_name(name))
}

fn parse_stem(stem: &str) -> Option<FullVersionOwned> {
    let mut parts = stem.rsplitn(4, '_');
    let patch = parts.next()?;
    let minor = parts.next()?;
    let major = parts.next()?;
    let crate_id = parts.next()?;
    if !is_plain_crate_name(crate_id) {
        return None;
    }
    let number = |s: &str| -> Option<u32> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    Some(FullVersionOwned::new(
        crate_id.to_owned(),
        VersionOwned::new(number(major)?, number(minor)?, number(patch)?),
    ))
}

/// Whether `name` is a crate name as Cargo allows them (letters, digits, `_` and `-`), so that it is one path
/// component and nothing else as a file name. Nothing from a device or the network names a file otherwise.
pub fn is_plain_crate_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Reads and checks the snapshot file at `path`, `Ok(None)` when there is no such file.
pub fn read_if_exists(path: &Path) -> Result<Option<Snapshot>> {
    read_bytes_if_exists(path)?
        .map(|bytes| from_bytes(path, &bytes))
        .transpose()
}

/// The bytes of the snapshot file at `path`, unchecked, `Ok(None)` when there is no such file; a file over
/// [SNAPSHOT_FILE_BYTES_MAX] is refused.
pub(crate) fn read_bytes_if_exists(path: &Path) -> Result<Option<Vec<u8>>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(anyhow!("{}: {e}", path.display())),
    };
    let too_big = |len: u64| {
        anyhow!(
            "{}: {len} bytes, more than a snapshot can be ({SNAPSHOT_FILE_BYTES_MAX}), refused",
            path.display()
        )
    };
    if meta.len() > SNAPSHOT_FILE_BYTES_MAX {
        return Err(too_big(meta.len()));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .and_then(|f| f.take(SNAPSHOT_FILE_BYTES_MAX + 1).read_to_end(&mut bytes))
        .with_context(|| path.display().to_string())?;
    if bytes.len() as u64 > SNAPSHOT_FILE_BYTES_MAX {
        return Err(too_big(bytes.len() as u64));
    }
    Ok(Some(bytes))
}

/// Checks the bytes of the snapshot file at `path` ([read_bytes_if_exists]): in the form its extension names, of the
/// crate and version its name names.
pub(crate) fn from_bytes(path: &Path, bytes: &[u8]) -> Result<Snapshot> {
    let binary = path.extension().is_some_and(|e| e == BINARY_EXTENSION);
    let snapshot = if binary {
        parse_binary(bytes)
    } else {
        std::str::from_utf8(bytes)
            .map_err(anyhow::Error::from)
            .and_then(parse)
    }
    .with_context(|| path.display().to_string())?;
    let named = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(parse_any_file_name);
    if let Some(named) = named
        && named != *snapshot.version()
    {
        bail!(
            "{}: the file is named for {} {} but holds {} {}",
            path.display(),
            named.crate_id,
            triplet(&named.version),
            snapshot.version().crate_id,
            triplet(&snapshot.version().version)
        );
    }
    Ok(snapshot)
}

/// Reads and checks the snapshot file at `path`.
pub fn read(path: &Path) -> Result<Snapshot> {
    read_if_exists(path)?.ok_or_else(|| anyhow!("{}: no such file", path.display()))
}

/// Checks a snapshot's text: it parses, encodes to the bytes its header hashes, and names its own crate.
pub fn parse(text: &str) -> Result<Snapshot> {
    if text.len() as u64 > SNAPSHOT_FILE_BYTES_MAX {
        bail!(
            "{} bytes, more than a snapshot can be ({SNAPSHOT_FILE_BYTES_MAX}), refused",
            text.len()
        );
    }
    let Some(saved) = snapshot::saved_hash(text) else {
        bail!(
            "no `{}` header line: not a snapshot `ww api save` wrote",
            snapshot::HASH_PREFIX.trim_end()
        );
    };
    let format = check_format(text)?;
    let options = ron::Options::default().with_recursion_limit(RON_RECURSION_LIMIT);
    let bundle: ApiBundleOwned = options
        .from_str(text)
        .map_err(|e| anyhow!("parsing RON: {e}"))?;
    let bytes = snapshot::encode(&bundle)?;
    let hash = if format == ww_self::VERSION {
        snapshot::sha256_hex(&bytes)
    } else {
        snapshot::sha256_hex(&snapshot::encode_in_format(&bundle, &format)?)
    };
    if hash != saved && format != ww_self::VERSION {
        bail!(
            "saved in model format {}, which this tool reads only where the fields added since (an item's \
             `effects`, `staged`, `lifecycle` and `safe`, a stream's `track`, a crate's settings groups, its moved types, a bus's `liveliness`) don't change the bytes, and here they do: re-save it (`ww api save` in \
             the crate at the commit of that version)",
            format_triplet(&format)
        );
    }
    if hash != saved {
        bail!(
            "the RON encodes to shrink_wrap bytes with sha256 {hash}, the header says {saved}: the file was \
             changed after `ww api save` wrote it, or RON does not round trip"
        );
    }
    if bundle.ext_crates.is_empty() {
        bail!("no ext_crates[0], the snapshot's own crate");
    }
    let saved_hash = hex::decode(saved)
        .ok()
        .and_then(|h| <[u8; 32]>::try_from(h).ok())
        .ok_or_else(|| anyhow!("the header's hash `{saved}` is not a SHA-256"))?;
    Ok(Snapshot {
        bundle,
        bytes,
        saved_hash,
    })
}

/// A checked snapshot in binary form: the header (the magic `wwsnap`, this build's model format, the length of the
/// shrink_wrap bytes, [Snapshot::saved_hash], and the SHA-256 of all of it and the bytes) and the bytes.
pub fn render_binary(snapshot: &Snapshot) -> Vec<u8> {
    let payload = &snapshot.bytes;
    let mut out = Vec::with_capacity(BINARY_HEADER_LEN + payload.len());
    out.extend_from_slice(&BINARY_MAGIC);
    let format = ww_self::VERSION;
    for n in [format.major.0, format.minor.0, format.patch.0] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    let len =
        u32::try_from(payload.len()).expect("a checked snapshot is under SNAPSHOT_FILE_BYTES_MAX");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&snapshot.saved_hash);
    let sha = checksum(&out, payload);
    out.extend_from_slice(&sha);
    out.extend_from_slice(payload);
    out
}

/// The SHA-256 of a binary snapshot's header up to it and of the bytes.
fn checksum(header: &[u8], payload: &[u8]) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(header);
    sha.update(payload);
    sha.finalize().into()
}

/// Whether the binary file at `binary` is whole and was made from a RON file with the header of the one at `ron`: a
/// snapshot copied into the cache already. Checked by length and SHA-256, neither file parsed.
pub fn same_snapshot(ron: &Path, binary: &Path) -> bool {
    let read = |path: &Path| -> Option<Vec<u8>> {
        if fs::metadata(path).ok()?.len() > SNAPSHOT_FILE_BYTES_MAX {
            return None;
        }
        fs::read(path).ok()
    };
    let Some(bytes) = read(binary) else {
        return false;
    };
    let Ok(header) = binary_header(&bytes) else {
        return false;
    };
    // read, not parsed: the RON parse is what the binary form saves
    let Some(text) = read(ron).and_then(|t| String::from_utf8(t).ok()) else {
        return false;
    };
    snapshot::saved_hash(&text).is_some_and(|saved| saved == hex::encode(header.saved_hash))
}

/// Checks a snapshot in binary form ([render_binary]): its header, then that the bytes decode to a bundle with its
/// own crate. Another model format is refused: the bytes of a model this build doesn't have can't be read as its own.
pub fn parse_binary(bytes: &[u8]) -> Result<Snapshot> {
    let header = binary_header(bytes)?;
    let payload = &bytes[BINARY_HEADER_LEN..];
    let bundle = snapshot::decode(payload)?;
    if bundle.ext_crates.is_empty() {
        bail!("no ext_crates[0], the snapshot's own crate");
    }
    Ok(Snapshot {
        bundle,
        bytes: payload.to_vec(),
        saved_hash: header.saved_hash,
    })
}

/// What the header of a snapshot in binary form says, past the checks.
struct BinaryHeader {
    saved_hash: [u8; 32],
}

/// Checks the header of a snapshot in binary form and the bytes after it.
fn binary_header(bytes: &[u8]) -> Result<BinaryHeader> {
    ensure!(
        bytes.len() as u64 <= SNAPSHOT_FILE_BYTES_MAX,
        "{} bytes, more than a snapshot can be ({SNAPSHOT_FILE_BYTES_MAX}), refused",
        bytes.len()
    );
    let Some((header, payload)) = bytes.split_at_checked(BINARY_HEADER_LEN) else {
        bail!("shorter than the header of a snapshot in binary form");
    };
    let (magic, rest) = header.split_at(BINARY_MAGIC.len());
    ensure!(magic == BINARY_MAGIC, "not a snapshot in binary form");
    let word = |at: usize| u32::from_le_bytes(rest[at..at + 4].try_into().expect("four bytes"));
    let format = VersionTriplet::new(word(0), word(4), word(8));
    ensure!(
        format == ww_self::VERSION,
        "in binary form of model format {}, this build reads {}: replaced on the next store",
        format_triplet(&format),
        format_triplet(&ww_self::VERSION)
    );
    ensure!(
        word(12) as usize == payload.len(),
        "the header says {} bytes, {} follow it: truncated or changed",
        word(12),
        payload.len()
    );
    let (saved_hash, sha) = rest[16..].split_at(32);
    ensure!(
        checksum(&header[..BINARY_HEADER_LEN - 32], payload) == sha,
        "the bytes don't match the SHA-256 in the header: changed after they were written"
    );
    Ok(BinaryHeader {
        saved_hash: saved_hash.try_into().expect("32 bytes"),
    })
}

/// Older model formats this build reads, each with the fields of the model it doesn't have, as (serde name of the
/// struct, field). Since each of them the model only gained fields with a `#[default]`, which RON fills in. Such a
/// file's hash still has to match its re-encoded bytes, which holds while the new fields are at their default where
/// the old format had nothing for them.
const READABLE_OLDER_FORMATS: [(VersionTriplet, &[(&str, &str)]); 15] = [
    (
        VersionTriplet::new(0, 4, 0),
        // API-58, API-71, EVO-87, EVO-97, STD-138, API-81, CBUS-1, API-66, API-85
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("MetaOwned", "effects"),
            ("MetaOwned", "track"),
            ("ApiBundleOwned", "settings"),
            ("ApiBundleOwned", "moved_types"),
            ("ApiBundleOwned", "detail"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    (
        VersionTriplet::new(0, 5, 0),
        // API-71, EVO-87, EVO-97, STD-138, API-81, CBUS-1, API-66, API-85
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("MetaOwned", "track"),
            ("ApiBundleOwned", "settings"),
            ("ApiBundleOwned", "moved_types"),
            ("ApiBundleOwned", "detail"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // SRV-76 added a variant, `ApiItemKind::Mount`; API-66, API-85
    (
        VersionTriplet::new(0, 6, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "settings"),
            ("ApiBundleOwned", "moved_types"),
            ("ApiBundleOwned", "detail"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // EVO-87, EVO-97, STD-138, API-81, CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 7, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "settings"),
            ("ApiBundleOwned", "moved_types"),
            ("ApiBundleOwned", "detail"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // API-74 added a variant, `TrackLayout::State`; EVO-97, STD-138, API-81, CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 8, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "moved_types"),
            ("ApiBundleOwned", "detail"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // EVO-97, STD-138, API-81, CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 9, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "moved_types"),
            ("ApiBundleOwned", "detail"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // SRV-98 added a variant, `Type::RawUnsized` (with `Value::Raw`); STD-138, API-81, CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 10, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "detail"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // INT-26 added a variant, `Type::Char` (with `Value::Char`); API-81, CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 11, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // INT-27 added a variant, `Type::EnumSet` (with `Value::EnumSet`); API-81, CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 12, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // API-81, CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 13, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "short_name"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // CBUS-1, API-66, API-85
    (
        VersionTriplet::new(0, 14, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("ApiBundleOwned", "bus"),
        ],
    ),
    // API-66, CBUS-10, API-85, CBUS-23
    (
        VersionTriplet::new(0, 15, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("MetaOwned", "staged"),
            ("BusApiOwned", "liveliness"),
            ("BusApiOwned", "schedule"),
        ],
    ),
    // CBUS-10, API-85, CBUS-23
    (
        VersionTriplet::new(0, 16, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("BusApiOwned", "liveliness"),
            ("BusApiOwned", "schedule"),
        ],
    ),
    // API-85, CBUS-23
    (
        VersionTriplet::new(0, 17, 0),
        &[
            ("MetaOwned", "lifecycle"),
            ("MetaOwned", "safe"),
            ("BusApiOwned", "schedule"),
        ],
    ),
    // CBUS-23
    (
        VersionTriplet::new(0, 18, 0),
        &[("BusApiOwned", "schedule")],
    ),
];

/// Fields of the model, as (serde name of the struct, field), that a file of model `format` doesn't have: added in a
/// later format. None for the current format and for one this build doesn't read.
pub fn fields_missing_from(format: &VersionTriplet) -> &'static [(&'static str, &'static str)] {
    READABLE_OLDER_FORMATS
        .iter()
        .find(|(older, _)| older == format)
        .map_or(&[], |(_, missing)| missing)
}

/// Checks that a snapshot's text is in a model format this build reads ([ww_self::VERSION], or one of
/// `READABLE_OLDER_FORMATS`), before the rest of it is read, and returns it: a file of another format is refused
/// with the step that re-saves it.
pub fn check_format(text: &str) -> Result<VersionTriplet> {
    // the field is at the top of the file: reading it alone spares a second parse of the whole bundle
    let Some((_, rest)) = text.split_once(FORMAT_FIELD) else {
        bail!("no `{FORMAT_FIELD}` field: not a snapshot `ww api save` wrote");
    };
    let end = rest.find(')').map_or(rest.len(), |i| i + 1);
    let format: VersionTriplet =
        ron::from_str(&rest[..end]).map_err(|e| anyhow!("parsing `{FORMAT_FIELD}`: {e}"))?;
    if format != ww_self::VERSION
        && !READABLE_OLDER_FORMATS
            .iter()
            .any(|(older, _)| *older == format)
    {
        bail!(
            "saved in model format {}, this tool reads {}: re-save it (`ww api save` in the crate at the commit of \
             that version)",
            format_triplet(&format),
            format_triplet(&ww_self::VERSION)
        );
    }
    Ok(format)
}

/// The field of a bundle that names its model format, [ww_self::ApiBundle::ww_self_version].
const FORMAT_FIELD: &str = "ww_self_version:";

fn format_triplet(v: &VersionTriplet) -> String {
    format!("{}.{}.{}", v.major.0, v.minor.0, v.patch.0)
}

/// `0.3.0` of a version.
pub fn triplet(v: &VersionOwned) -> String {
    format!("{}.{}.{}", v.major.0, v.minor.0, v.patch.0)
}

/// File name of the snapshot of the API root `root` (`wire_v2::Thermo`) of crate version `version` at wire version
/// `wire`: `multi_root_api_0_1_0.wire_v2.Thermo@w2.1.ron`. A crate version saves a root's file only when the root
/// changed since its previous one, and a saved file of an older crate version is never written again.
pub fn root_file_name(version: &FullVersionOwned, root: &str, wire: WireVersion) -> String {
    format!(
        "{}.{}@{wire}.ron",
        version.filename_friendly(),
        root.replace("::", ".")
    )
}

/// What a per-root snapshot file is named after ([root_file_name]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootFileName {
    pub crate_id: String,
    /// The crate version, `(major, minor, patch)`.
    pub version: (u32, u32, u32),
    /// `wire_v2::Thermo`.
    pub root: String,
    pub wire: WireVersion,
}

/// The crate version, root and wire version a per-root snapshot file is named after ([root_file_name]); `None` for
/// any other file, a whole-crate one too.
pub fn root_of_file_name(file_name: &str) -> Option<RootFileName> {
    let stem = file_name.strip_suffix(".ron")?;
    let (path, wire) = stem.rsplit_once('@')?;
    let wire = wire.parse().ok()?;
    let (crate_version, root) = path.split_once('.')?;
    let mut parts = crate_version.rsplitn(4, '_');
    let patch = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let major = parts.next()?.parse().ok()?;
    let crate_id = parts.next()?;
    if crate_id.is_empty() || root.is_empty() {
        return None;
    }
    Some(RootFileName {
        crate_id: crate_id.to_string(),
        version: (major, minor, patch),
        root: root.replace('.', "::"),
        wire,
    })
}

/// The text of a snapshot file as `ww api save` writes it: two comment lines naming the crate and version, the
/// [ww_self::snapshot::HASH_PREFIX] line with the SHA-256 of the bundle's shrink_wrap bytes, then the bundle as
/// pretty RON.
pub fn render_ron(bundle: &ApiBundleOwned) -> Result<String, String> {
    let version = bundle.crate_version(0).map_err(|e| e.to_string())?;
    let header = format!(
        "// {} {} traits and types, saved by `ww api save`.\n// Do not edit, bump the crate version and save a new snapshot instead.\n",
        version.crate_id,
        triplet(&version.version)
    );
    render_with_header(bundle, header)
}

/// [render_ron] for the snapshot of one API root of a crate with several (EVO-38), naming the root and its wire
/// version in the header.
pub fn render_root_ron(bundle: &ApiBundleOwned, root: &str) -> Result<String, String> {
    let version = bundle.crate_version(0).map_err(|e| e.to_string())?;
    let wire = bundle
        .wire
        .ok_or_else(|| format!("API root {root} has no wire version"))?;
    let header = format!(
        "// {} {}: API root {root} at wire {wire} and what it reaches, saved by `ww api save`.\n// Do not edit, \
         bump the crate version and save a new snapshot instead.\n",
        version.crate_id,
        triplet(&version.version)
    );
    render_with_header(bundle, header)
}

fn render_with_header(bundle: &ApiBundleOwned, header: String) -> Result<String, String> {
    let bytes = snapshot::encode(bundle).map_err(|e| e.to_string())?;
    let ron =
        ron::ser::to_string_pretty(bundle, ron::ser::PrettyConfig::new().compact_structs(true))
            .map_err(|e| e.to_string())?;
    Ok(header + &snapshot::hash_line(&bytes) + &ron)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_round_trip() {
        let version = FullVersionOwned::new("ww_board_info".into(), VersionOwned::new(0, 12, 3));
        assert_eq!(file_name(&version), "ww_board_info_0_12_3.ron");
        assert_eq!(parse_file_name("ww_board_info_0_12_3.ron"), Some(version));
        assert_eq!(
            parse_file_name("my-api_1_0_0.ron"),
            Some(FullVersionOwned::new(
                "my-api".into(),
                VersionOwned::new(1, 0, 0)
            ))
        );
        // a per-root snapshot, a stray file, path pieces, a plus sign
        assert_eq!(parse_file_name("api_0_1_0.wire_v2.Thermo@w2.1.ron"), None);
        assert_eq!(parse_file_name("notes.txt"), None);
        assert_eq!(parse_file_name("../x_0_1_0.ron"), None);
        assert_eq!(parse_file_name("x_0_+1_0.ron"), None);
        assert_eq!(parse_file_name("_0_1_0.ron"), None);
    }

    #[test]
    fn only_a_crate_name_names_a_file() {
        assert!(is_plain_crate_name("ww_gpio"));
        assert!(is_plain_crate_name("my-api2"));
        assert!(!is_plain_crate_name(""));
        assert!(!is_plain_crate_name("../.bashrc"));
        assert!(!is_plain_crate_name("/tmp/x"));
        assert!(!is_plain_crate_name("a/b"));
        assert!(!is_plain_crate_name("a\\b"));
        assert!(!is_plain_crate_name("ünïcode"));
    }

    #[test]
    fn a_rendered_snapshot_reads_back_and_a_changed_one_is_refused() {
        let bundle = dep();
        let text = render_ron(&bundle).unwrap();
        let read = parse(&text).unwrap();
        assert_eq!(read.bytes, snapshot::encode(&bundle).unwrap());
        assert_eq!(read.version().crate_id, "dep");
        assert_eq!(
            snapshot::sha256_hex(&read.bytes),
            snapshot::saved_hash(&text).unwrap()
        );

        let edited = text.replace("\"dep\"", "\"dap\"");
        let e = parse(&edited).unwrap_err().to_string();
        assert!(e.contains("the header says"), "{e}");
        let e = parse("(magic: 1)").unwrap_err().to_string();
        assert!(e.contains("header line"), "{e}");
    }

    #[test]
    fn a_binary_snapshot_reads_back_and_a_damaged_one_is_refused() {
        let snapshot = parse(&render_ron(&dep()).unwrap()).unwrap();
        let good = render_binary(&snapshot);
        let read = parse_binary(&good).unwrap();
        assert_eq!(read.bytes, snapshot.bytes);
        assert_eq!(read.version(), snapshot.version());

        let changed = |at: usize| {
            let mut bytes = good.clone();
            bytes[at] ^= 1;
            bytes
        };
        let mut longer = good.clone();
        longer.push(0);
        for (bytes, why) in [
            (changed(good.len() - 1), "SHA-256"),
            (changed(0), "not a snapshot in binary form"),
            (changed(BINARY_MAGIC.len() + 4), "model format"),
            (changed(BINARY_MAGIC.len() + 12), "truncated"),
            (changed(BINARY_MAGIC.len() + 16), "SHA-256"),
            (good[..good.len() - 1].to_vec(), "truncated"),
            (longer, "truncated"),
            (
                good[..BINARY_HEADER_LEN - 1].to_vec(),
                "shorter than the header",
            ),
            (vec![], "shorter than the header"),
        ] {
            let e = parse_binary(&bytes).unwrap_err().to_string();
            assert!(e.contains(why), "{why}: {e}");
        }
    }

    #[test]
    fn a_binary_file_is_read_by_its_name() {
        let dir = std::env::temp_dir().join(format!("ww_snapshots_binary_{}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        let snapshot = parse(&render_ron(&dep()).unwrap()).unwrap();
        let path = dir.join(binary_file_name(snapshot.version()));
        assert_eq!(path.file_name().unwrap(), "dep_0_1_0.sws");
        fs::write(&path, render_binary(&snapshot)).unwrap();
        assert_eq!(read(&path).unwrap().bytes, snapshot.bytes);
        let other = dir.join("dep_0_2_0.sws");
        fs::rename(&path, &other).unwrap();
        let e = read(&other).unwrap_err().to_string();
        assert!(e.contains("named for dep 0.2.0"), "{e}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A RON snapshot and a binary one stand for the same bytes when their headers say so.
    #[test]
    fn same_snapshot_compares_headers() {
        let dir = std::env::temp_dir().join(format!("ww_snapshots_same_{}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        let mut other = dep();
        other.root.docs = vec!["other".into()];
        let (ron, other_ron, binary) = (dir.join("a.ron"), dir.join("b.ron"), dir.join("a.sws"));
        let text = render_ron(&dep()).unwrap();
        fs::write(&ron, &text).unwrap();
        fs::write(&other_ron, render_ron(&other).unwrap()).unwrap();
        fs::write(&binary, render_binary(&parse(&text).unwrap())).unwrap();
        assert!(same_snapshot(&ron, &binary));
        assert!(!same_snapshot(&other_ron, &binary));
        assert!(!same_snapshot(&ron, &dir.join("none.sws")));
        fs::remove_dir_all(&dir).unwrap();
    }

    fn dep() -> ApiBundleOwned {
        ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: ww_self::VERSION,
            root: ww_self::ApiLevelOwned {
                docs: vec![],
                crate_idx: 0.into(),
                compact_id: None,
                meta: None,
                trait_name: "dep".into(),
                items: vec![],
            },
            types: vec![],
            traits: vec![],
            ext_crates: vec![FullVersionOwned::new(
                "dep".into(),
                VersionOwned::new(0, 1, 0),
            )],
            root_omitted: None,
            wire: None,
            ext_wire: None,
            settings: None,
            moved_types: None,
            detail: None,
            short_name: None,
            bus: None,
        }
    }

    #[test]
    fn an_older_readable_format_reads_and_an_unknown_one_is_refused() {
        let bundle = ApiBundleOwned {
            magic: ww_self::MAGIC,
            ww_self_version: VersionTriplet::new(0, 4, 0),
            root: ww_self::ApiLevelOwned {
                docs: vec![],
                crate_idx: 0.into(),
                compact_id: None,
                meta: None,
                trait_name: "dep".into(),
                items: vec![],
            },
            types: vec![],
            traits: vec![],
            ext_crates: vec![FullVersionOwned::new(
                "dep".into(),
                VersionOwned::new(0, 1, 0),
            )],
            root_omitted: None,
            wire: None,
            ext_wire: None,
            settings: None,
            moved_types: None,
            detail: None,
            short_name: None,
            bus: None,
        };
        let text = render_ron(&bundle).unwrap();
        assert_eq!(check_format(&text).unwrap(), VersionTriplet::new(0, 4, 0));
        assert_eq!(parse(&text).unwrap().version().crate_id, "dep");
        let format_5 = render_ron(&ApiBundleOwned {
            ww_self_version: VersionTriplet::new(0, 5, 0),
            ..bundle.clone()
        })
        .unwrap();
        assert_eq!(
            check_format(&format_5).unwrap(),
            VersionTriplet::new(0, 5, 0)
        );
        parse(&format_5).unwrap();
        let older = text.replace("minor: 4", "minor: 3");
        let e = parse(&older).unwrap_err().to_string();
        assert!(e.contains("saved in model format 0.3.0"), "{e}");
    }
}
