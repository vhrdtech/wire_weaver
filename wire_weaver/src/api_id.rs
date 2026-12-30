//! API identity string: which API a device implements, readable without opening the device.
//!
//! Format: `ww:<crate>@<version> h=<hash>[ n=<short name>][ b=<board>][ l=<label>]`, for example:
//! `ww:blinky_api@0.1.0 h=042c28cc0c9da99b n=blinky b=b135b l=Kitchen lamp`.
//!
//! * `<crate>@<version>` - API crate name and SemVer version (`FullVersion` of the API root).
//! * `h=` - first 8 bytes of the API hash without docs (`ApiHashPair::no_docs`), lower-case hex.
//! * `n=` - optional short product name of the API root (`#[ww_api_root(short_name = "pw")]`, API-81), lower-case
//!   letters and digits ([ww_self::short_name::check]); [parse] drops one that breaks these rules.
//! * `b=` - optional board the API runs on (SRV-112), its number and revision `b135b` ([Board]): up to
//!   [BOARD_LEN_MAX] lower-case letters and digits, a letter first; [parse] drops one that breaks these rules.
//! * `l=` - optional user label, always the last field, extends to the end of the string and may contain anything.
//!
//! Fields are separated by a single space, unknown `key=value` fields are ignored by [parse], so that more of them
//! can be added later (before `l=`).
//!
//! On USB this string is used as the WireWeaver interface string (iInterface), which operating systems read during
//! enumeration and expose alongside manufacturer, product and serial strings. Server codegen emits it as the
//! `API_ID` constant, see [api_id_string!](crate::api_id_string) to make one by hand, [with_board] to append the board
//! and a label, and [with_label] for a label alone.

use ww_version::{FullVersion, Version};

/// Maximum USB string descriptor length in UTF-16 code units (bLength is u8: 2 + 2 * 126 = 254).
pub const USB_STRING_MAX_CHARS: usize = 126;
/// Number of API hash bytes included into the string.
pub const HASH_LEN: usize = 8;

const PREFIX: &[u8] = b"ww:";
const HASH_KEY: &[u8] = b" h=";
const SHORT_NAME_KEY: &[u8] = b" n=";
const BOARD_KEY: &str = " b=";
const LABEL_KEY: &str = " l=";

/// Parsed API identity string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiId<'i> {
    pub crate_id: &'i str,
    pub version: Version<'i>,
    /// First [HASH_LEN] bytes of the API hash without docs.
    pub hash: Option<[u8; HASH_LEN]>,
    /// The device's short product name (API-81), checked with [ww_self::short_name::check].
    pub short_name: Option<&'i str>,
    /// Number and revision of the device's board, `b135b` (SRV-112), checked as [Board] is.
    pub board: Option<&'i str>,
    pub label: Option<&'i str>,
}

/// Creates API identity string in const context, evaluates to `&'static str`. A third argument is the short name.
///
/// ```
/// use wire_weaver::ww_version::{FullVersion, Version};
/// const API: FullVersion = FullVersion::new("blinky_api", Version::new(0, 1, 0));
/// const HASH: [u8; 8] = [0x04, 0x2c, 0x28, 0xcc, 0x0c, 0x9d, 0xa9, 0x9b];
/// const ID: &str = wire_weaver::api_id_string!(API, HASH);
/// assert_eq!(ID, "ww:blinky_api@0.1.0 h=042c28cc0c9da99b");
/// const NAMED: &str = wire_weaver::api_id_string!(API, HASH, "blinky");
/// assert_eq!(NAMED, "ww:blinky_api@0.1.0 h=042c28cc0c9da99b n=blinky");
/// ```
///
/// Fails to compile if the result is longer than [USB_STRING_MAX_CHARS] or the short name breaks
/// [ww_self::short_name::check].
#[macro_export]
macro_rules! api_id_string {
    ($full_version:expr, $hash:expr) => {
        $crate::api_id_string!(@ $full_version, $hash, None)
    };
    ($full_version:expr, $hash:expr, $short_name:expr) => {
        $crate::api_id_string!(@ $full_version, $hash, Some($short_name))
    };
    (@ $full_version:expr, $hash:expr, $short_name:expr) => {{
        const LEN: usize = $crate::api_id::encoded_len(&$full_version, &$hash, $short_name);
        const BYTES: [u8; LEN] = $crate::api_id::encode::<LEN>(&$full_version, &$hash, $short_name);
        const ID: &str = match core::str::from_utf8(&BYTES) {
            Ok(s) => s,
            Err(_) => panic!("API id string is not UTF-8"),
        };
        ID
    }};
}

/// Length of the string produced by [encode].
///
/// # Panics
///
/// If the string is longer than [USB_STRING_MAX_CHARS] or `short_name` breaks [ww_self::short_name::check]: a
/// compile error in const context.
pub const fn encoded_len(api: &FullVersion<'_>, hash: &[u8], short_name: Option<&str>) -> usize {
    if let Some(short_name) = short_name {
        assert!(
            ww_self::short_name::check(short_name).is_ok(),
            "a short name has 1 to 16 lower-case letters and digits, a letter first"
        );
    }
    let len = id_len(api, hash, short_name);
    assert!(
        len <= USB_STRING_MAX_CHARS,
        "API id string does not fit into USB string descriptor"
    );
    len
}

const fn id_len(api: &FullVersion<'_>, hash: &[u8], short_name: Option<&str>) -> usize {
    let mut len = PREFIX.len() + api.crate_id.len() + 1 + version_len(&api.version);
    if !hash.is_empty() {
        len += HASH_KEY.len() + 2 * min(hash.len(), HASH_LEN);
    }
    if let Some(short_name) = short_name {
        len += SHORT_NAME_KEY.len() + short_name.len();
    }
    len
}

/// Writes API identity string in const context, `N` must be equal to [encoded_len], prefer to use
/// [api_id_string!](crate::api_id_string) instead.
pub const fn encode<const N: usize>(
    api: &FullVersion<'_>,
    hash: &[u8],
    short_name: Option<&str>,
) -> [u8; N] {
    let mut buf = [0u8; N];
    let len = write(&mut buf, api, hash, short_name);
    assert!(len == N, "wrong API id string length");
    buf
}

/// Why [encode_into] wrote no string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    /// The string has `len` bytes, more than the buffer or than [USB_STRING_MAX_CHARS].
    TooLong { len: usize },
    /// The short name breaks a rule.
    ShortName(ww_self::short_name::ShortNameError),
}

impl core::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooLong { len } => write!(
                f,
                "the API id string has {len} bytes, more than there is room for"
            ),
            Self::ShortName(_) => write!(
                f,
                "a short name has 1 to 16 lower-case letters and digits, a letter first"
            ),
        }
    }
}

impl core::error::Error for EncodeError {}

/// Writes API identity string at run time, for an API that isn't known before: the bytes are those of [encode]. A
/// buffer of [USB_STRING_MAX_CHARS] bytes has room for any.
///
/// ```
/// use wire_weaver::api_id::{USB_STRING_MAX_CHARS, encode_into};
/// use wire_weaver::ww_version::{FullVersion, Version};
///
/// let api = FullVersion::new("oven", Version::new(0, 1, 0));
/// let mut buf = [0; USB_STRING_MAX_CHARS];
/// assert_eq!(encode_into(&api, &[], None, &mut buf), Ok("ww:oven@0.1.0"));
/// ```
///
/// # Errors
///
/// When the string doesn't fit, or `short_name` is none. Nothing is written then.
pub fn encode_into<'b>(
    api: &FullVersion<'_>,
    hash: &[u8],
    short_name: Option<&str>,
    buf: &'b mut [u8],
) -> Result<&'b str, EncodeError> {
    if let Some(short_name) = short_name {
        ww_self::short_name::check(short_name).map_err(EncodeError::ShortName)?;
    }
    let len = id_len(api, hash, short_name);
    let too_long = EncodeError::TooLong { len };
    if len > USB_STRING_MAX_CHARS {
        return Err(too_long);
    }
    let buf = buf.get_mut(..len).ok_or(too_long)?;
    write(buf, api, hash, short_name);
    Ok(core::str::from_utf8(buf).expect("whole strings and ASCII digits were written"))
}

/// Writes the string to the front of `buf`, which has room for it, and gives its length.
const fn write(
    buf: &mut [u8],
    api: &FullVersion<'_>,
    hash: &[u8],
    short_name: Option<&str>,
) -> usize {
    let mut pos = copy(buf, 0, PREFIX);
    pos = copy(buf, pos, api.crate_id.as_bytes());
    pos = copy(buf, pos, b"@");
    let v = &api.version;
    pos = write_u32(buf, pos, v.major.0);
    pos = copy(buf, pos, b".");
    pos = write_u32(buf, pos, v.minor.0);
    pos = copy(buf, pos, b".");
    pos = write_u32(buf, pos, v.patch.0);
    if let Some(pre) = v.pre {
        pos = copy(buf, pos, b"-");
        pos = copy(buf, pos, pre.as_bytes());
    }
    if let Some(build) = v.build {
        pos = copy(buf, pos, b"+");
        pos = copy(buf, pos, build.as_bytes());
    }
    if !hash.is_empty() {
        pos = copy(buf, pos, HASH_KEY);
        let mut i = 0;
        while i < min(hash.len(), HASH_LEN) {
            buf[pos] = hex_digit(hash[i] >> 4);
            buf[pos + 1] = hex_digit(hash[i] & 0xf);
            pos += 2;
            i += 1;
        }
    }
    if let Some(short_name) = short_name {
        pos = copy(buf, pos, SHORT_NAME_KEY);
        pos = copy(buf, pos, short_name.as_bytes());
    }
    pos
}

/// Longest board text (number and revision), in bytes (one byte per character).
pub const BOARD_LEN_MAX: usize = 16;

/// A board's number and revision, `b135b`: which hardware an API runs on, for the string's `b=` field.
///
/// Built from the two parts at run time (a revision read from resistor straps) or in const context:
///
/// ```
/// use wire_weaver::api_id::Board;
/// let read_from_straps = "B";
/// assert_eq!(Board::new("B135", read_from_straps).unwrap().as_str(), "b135b");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Board {
    text: [u8; BOARD_LEN_MAX],
    len: usize,
}

/// Why a number and a revision, or a `b=` field, are not a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardError {
    /// No board number.
    NoNumber,
    /// No revision: straps that fit none, for example.
    NoRevision,
    /// Longer than [BOARD_LEN_MAX] bytes together.
    TooLong,
    /// Starts with a digit.
    LeadingDigit,
    /// A character other than an ASCII letter or digit at this byte offset of number and revision together.
    Character { at: usize },
}

impl core::fmt::Display for BoardError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoNumber => write!(f, "a board has a number"),
            Self::NoRevision => write!(f, "a board has a revision"),
            Self::TooLong => write!(
                f,
                "a board's number and revision are at most {BOARD_LEN_MAX} characters"
            ),
            Self::LeadingDigit => write!(f, "a board's number starts with a letter"),
            Self::Character { at } => write!(
                f,
                "a board's number and revision have letters and digits only: byte {at} is not one"
            ),
        }
    }
}

impl core::error::Error for BoardError {}

impl Board {
    /// The board `number` (`B135`) of `revision` (`B`), upper-case letters turned into lower-case ones.
    pub const fn new(number: &str, revision: &str) -> Result<Self, BoardError> {
        if number.is_empty() {
            return Err(BoardError::NoNumber);
        }
        if revision.is_empty() {
            return Err(BoardError::NoRevision);
        }
        let len = number.len() + revision.len();
        if len > BOARD_LEN_MAX {
            return Err(BoardError::TooLong);
        }
        let mut text = [0u8; BOARD_LEN_MAX];
        let pos = copy(&mut text, 0, number.as_bytes());
        copy(&mut text, pos, revision.as_bytes());
        text.make_ascii_lowercase();
        match check_board(text.split_at(len).0) {
            Ok(()) => Ok(Self { text, len }),
            Err(e) => Err(e),
        }
    }

    /// Number and revision, `b135b`.
    pub const fn as_str(&self) -> &str {
        match core::str::from_utf8(self.text.split_at(self.len).0) {
            Ok(s) => s,
            Err(_) => unreachable!(),
        }
    }
}

/// The rules of a `b=` field: 1 to [BOARD_LEN_MAX] of `a-z` and `0-9`, a letter first.
const fn check_board(text: &[u8]) -> Result<(), BoardError> {
    if text.is_empty() {
        return Err(BoardError::NoNumber);
    }
    if text.len() > BOARD_LEN_MAX {
        return Err(BoardError::TooLong);
    }
    if text[0].is_ascii_digit() {
        return Err(BoardError::LeadingDigit);
    }
    let mut at = 0;
    while at < text.len() {
        if !matches!(text[at], b'a'..=b'z' | b'0'..=b'9') {
            return Err(BoardError::Character { at });
        }
        at += 1;
    }
    Ok(())
}

/// Copies `api_id` and appends `label` to it (if not empty) into `buf`: [with_board] without a board.
pub fn with_label<'b>(api_id: &str, label: &str, buf: &'b mut [u8]) -> &'b str {
    with_board(api_id, None, label, buf)
}

/// Copies `api_id` and appends `board` and `label` (if not empty) to it into `buf`.
///
/// Both may be known at run time only: one firmware image runs on several revisions of a board. A firmware that can't
/// tell its revision passes `None` ([Board::new]`(..).ok()`), and hosts see a device that doesn't name its board.
///
/// Control characters in the label are replaced with spaces. The label is truncated if the result does not fit into
/// `buf` or is longer than [USB_STRING_MAX_CHARS] UTF-16 code units; the board never is: one without room after
/// `api_id` is left out whole. The result is empty if `buf` is too short for `api_id`.
pub fn with_board<'b>(
    api_id: &str,
    board: Option<Board>,
    label: &str,
    buf: &'b mut [u8],
) -> &'b str {
    let mut out = Appender {
        buf,
        len: 0,
        utf16_left: usize::MAX,
    };
    if out.push(&[api_id]) {
        out.utf16_left = USB_STRING_MAX_CHARS.saturating_sub(api_id.encode_utf16().count());
        if let Some(board) = &board {
            out.push(&[BOARD_KEY, board.as_str()]);
        }
        let mut chars = label
            .trim()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c });
        // the key goes with the first character: no empty label
        if let Some(first) = chars.next()
            && out.push(&[LABEL_KEY, first.encode_utf8(&mut [0; 4])])
        {
            for c in chars {
                if !out.push(&[c.encode_utf8(&mut [0; 4])]) {
                    break;
                }
            }
        }
    }
    let Appender { buf, len, .. } = out;
    // only whole strings were written
    core::str::from_utf8(&buf[..len]).unwrap_or_default()
}

/// Writes strings one after another into `buf`, as long as they fit.
struct Appender<'b> {
    buf: &'b mut [u8],
    len: usize,
    /// UTF-16 code units that may still be written.
    utf16_left: usize,
}

impl Appender<'_> {
    /// Appends all `parts`, or nothing and returns `false` when they don't fit together.
    fn push(&mut self, parts: &[&str]) -> bool {
        let bytes: usize = parts.iter().map(|p| p.len()).sum();
        let utf16: usize = parts.iter().map(|p| p.encode_utf16().count()).sum();
        if bytes > self.buf.len() - self.len || utf16 > self.utf16_left {
            return false;
        }
        for part in parts {
            self.buf[self.len..self.len + part.len()].copy_from_slice(part.as_bytes());
            self.len += part.len();
        }
        self.utf16_left -= utf16;
        true
    }
}

/// Parses API identity string, returns None if it is not one.
pub fn parse(s: &str) -> Option<ApiId<'_>> {
    let rest = s.strip_prefix("ww:")?;
    let (head, mut fields) = rest.split_once(' ').unwrap_or((rest, ""));
    let (crate_id, version) = head.split_once('@')?;
    if crate_id.is_empty() {
        return None;
    }
    let version = parse_version(version)?;
    let mut hash = None;
    let mut short_name = None;
    let mut board = None;
    let mut label = None;
    while !fields.is_empty() {
        if let Some(l) = fields.strip_prefix("l=") {
            label = Some(l);
            break;
        }
        let (field, rest) = fields.split_once(' ').unwrap_or((fields, ""));
        if let Some(h) = field.strip_prefix("h=") {
            hash = parse_hash(h);
        } else if let Some(n) = field.strip_prefix("n=") {
            short_name = ww_self::short_name::check(n).is_ok().then_some(n);
        } else if let Some(b) = field.strip_prefix("b=") {
            board = check_board(b.as_bytes()).is_ok().then_some(b);
        }
        fields = rest;
    }
    Some(ApiId {
        crate_id,
        version,
        hash,
        short_name,
        board,
        label,
    })
}

fn parse_version(s: &str) -> Option<Version<'_>> {
    let (s, build) = match s.split_once('+') {
        Some((s, build)) => (s, Some(build)),
        None => (s, None),
    };
    let (s, pre) = match s.split_once('-') {
        Some((s, pre)) => (s, Some(pre)),
        None => (s, None),
    };
    let mut parts = s.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version::full(major, minor, patch, pre, build))
}

fn parse_hash(s: &str) -> Option<[u8; HASH_LEN]> {
    let s = s.as_bytes();
    if s.len() != 2 * HASH_LEN {
        return None;
    }
    let mut hash = [0u8; HASH_LEN];
    for (i, byte) in hash.iter_mut().enumerate() {
        *byte = (hex_value(s[2 * i])? << 4) | hex_value(s[2 * i + 1])?;
    }
    Some(hash)
}

const fn version_len(v: &Version<'_>) -> usize {
    let mut len = u32_len(v.major.0) + 1 + u32_len(v.minor.0) + 1 + u32_len(v.patch.0);
    if let Some(pre) = v.pre {
        len += 1 + pre.len();
    }
    if let Some(build) = v.build {
        len += 1 + build.len();
    }
    len
}

const fn u32_len(mut x: u32) -> usize {
    let mut len = 1;
    while x >= 10 {
        x /= 10;
        len += 1;
    }
    len
}

const fn write_u32(buf: &mut [u8], pos: usize, mut x: u32) -> usize {
    let len = u32_len(x);
    let mut i = len;
    while i > 0 {
        i -= 1;
        buf[pos + i] = b'0' + (x % 10) as u8;
        x /= 10;
    }
    pos + len
}

const fn copy(buf: &mut [u8], pos: usize, bytes: &[u8]) -> usize {
    let mut i = 0;
    while i < bytes.len() {
        buf[pos + i] = bytes[i];
        i += 1;
    }
    pos + bytes.len()
}

const fn hex_digit(nibble: u8) -> u8 {
    if nibble < 10 {
        b'0' + nibble
    } else {
        b'a' + nibble - 10
    }
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

const fn min(a: usize, b: usize) -> usize {
    if a < b { a } else { b }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: [u8; 8] = [0x04, 0x2c, 0x28, 0xcc, 0x0c, 0x9d, 0xa9, 0x9b];

    #[test]
    fn encode_simple() {
        const API: FullVersion = FullVersion::new("blinky_api", Version::new(0, 1, 0));
        const ID: &str = crate::api_id_string!(API, HASH);
        assert_eq!(ID, "ww:blinky_api@0.1.0 h=042c28cc0c9da99b");
        let parsed = parse(ID).unwrap();
        assert_eq!(
            parsed,
            ApiId {
                crate_id: "blinky_api",
                version: Version::new(0, 1, 0),
                hash: Some(HASH),
                short_name: None,
                board: None,
                label: None
            }
        );
    }

    #[test]
    fn encode_pre_build_no_hash() {
        const API: FullVersion = FullVersion::new(
            "my-api",
            Version::full(12, 345, 6789, Some("alpha.1"), Some("zstd.1.5")),
        );
        const ID: &str = crate::api_id_string!(API, []);
        assert_eq!(ID, "ww:my-api@12.345.6789-alpha.1+zstd.1.5");
        let parsed = parse(ID).unwrap();
        assert_eq!(parsed.crate_id, "my-api");
        assert_eq!(parsed.version, API.version);
        assert_eq!(parsed.hash, None);
    }

    /// At run time the string has the bytes of the one made at build time. One that doesn't fit is an error, and
    /// nothing of it is written.
    #[test]
    fn encode_at_run_time() {
        const API: FullVersion = FullVersion::new(
            "my-api",
            Version::full(12, 345, 6789, Some("alpha.1"), Some("zstd.1.5")),
        );
        const LEN: usize = encoded_len(&API, &HASH, Some("oven"));
        const ID: [u8; LEN] = encode(&API, &HASH, Some("oven"));
        let mut buf = [0u8; USB_STRING_MAX_CHARS];
        let id = encode_into(&API, &HASH, Some("oven"), &mut buf).unwrap();
        assert_eq!(id.as_bytes(), ID);
        let mut exact = [0u8; LEN];
        assert_eq!(
            encode_into(&API, &HASH, Some("oven"), &mut exact)
                .unwrap()
                .as_bytes(),
            ID
        );

        let mut short = [0u8; LEN - 1];
        assert_eq!(
            encode_into(&API, &HASH, Some("oven"), &mut short),
            Err(EncodeError::TooLong { len: LEN })
        );
        assert_eq!(short, [0; LEN - 1]);
        assert!(matches!(
            encode_into(&API, &HASH, Some("Oven"), &mut buf),
            Err(EncodeError::ShortName(_))
        ));
        let name = "a".repeat(USB_STRING_MAX_CHARS);
        let long = FullVersion::new(&name, Version::new(0, 1, 0));
        assert!(matches!(
            encode_into(&long, &[], None, &mut [0; 256]),
            Err(EncodeError::TooLong { .. })
        ));
    }

    #[test]
    fn label() {
        const API: FullVersion = FullVersion::new("blinky_api", Version::new(1, 0, 0));
        const ID: &str = crate::api_id_string!(API, HASH);
        let mut buf = [0u8; 256];
        let s = with_label(ID, " Kitchen\tlamp h=00 l=x ", &mut buf);
        assert_eq!(
            s,
            "ww:blinky_api@1.0.0 h=042c28cc0c9da99b l=Kitchen lamp h=00 l=x"
        );
        let parsed = parse(s).unwrap();
        assert_eq!(parsed.hash, Some(HASH));
        assert_eq!(parsed.label, Some("Kitchen lamp h=00 l=x"));

        let s = with_label(ID, "", &mut buf);
        assert_eq!(s, ID);
    }

    #[test]
    fn label_truncated() {
        const API: FullVersion = FullVersion::new("blinky_api", Version::new(1, 0, 0));
        const ID: &str = crate::api_id_string!(API, HASH);
        let mut buf = [0u8; 512];
        let label = "ы".repeat(200);
        let s = with_label(ID, &label, &mut buf);
        assert_eq!(s.encode_utf16().count(), USB_STRING_MAX_CHARS);

        let mut buf = [0u8; 50];
        let s = with_label(ID, &label, &mut buf);
        // 9 bytes left after "<ID> l=", fits 4 two-byte chars
        assert_eq!(s.len(), 49);
        assert!(s.starts_with(ID));

        let mut buf = [0u8; 10];
        assert_eq!(with_label(ID, &label, &mut buf), "");
    }

    #[test]
    fn short_name() {
        const API: FullVersion = FullVersion::new("portwright_api", Version::new(0, 2, 0));
        const ID: &str = crate::api_id_string!(API, HASH, "pw");
        assert_eq!(ID, "ww:portwright_api@0.2.0 h=042c28cc0c9da99b n=pw");
        let parsed = parse(ID).unwrap();
        assert_eq!(parsed.short_name, Some("pw"));
        assert_eq!(parsed.hash, Some(HASH));

        let mut buf = [0u8; 128];
        let labelled = with_label(ID, "bench n=xx", &mut buf);
        let parsed = parse(labelled).unwrap();
        assert_eq!(parsed.short_name, Some("pw"));
        assert_eq!(parsed.label, Some("bench n=xx"));

        // a device's string is untrusted: a name breaking the rules is dropped, the rest still reads
        for bad in ["P-W", "p_w", "0pw", "", "abcdefghijklmnopq"] {
            let id = format!("ww:a@1.2.3 h=042c28cc0c9da99b n={bad}");
            let parsed = parse(&id).unwrap();
            assert_eq!(parsed.short_name, None, "{bad}");
            assert_eq!(parsed.hash, Some(HASH));
        }
    }

    #[test]
    fn board_from_number_and_revision() {
        const B135B: Board = match Board::new("B135", "B") {
            Ok(board) => board,
            Err(_) => panic!("a board"),
        };
        assert_eq!(B135B.as_str(), "b135b");
        assert_eq!(Board::new("b135", "a").unwrap().as_str(), "b135a");
        assert_eq!(Board::new("B2401", "C2").unwrap().as_str(), "b2401c2");
        let longest = "b".repeat(BOARD_LEN_MAX - 1);
        assert_eq!(
            Board::new(&longest, "a").unwrap().as_str().len(),
            BOARD_LEN_MAX
        );
        assert_eq!(Board::new(&longest, "a1"), Err(BoardError::TooLong));
        assert_eq!(Board::new("", "b"), Err(BoardError::NoNumber));
        assert_eq!(Board::new("B135", ""), Err(BoardError::NoRevision));
        assert_eq!(Board::new("135", "b"), Err(BoardError::LeadingDigit));
        assert_eq!(
            Board::new("B135", "-b"),
            Err(BoardError::Character { at: 4 })
        );
        assert_eq!(
            Board::new("B135", "é"),
            Err(BoardError::Character { at: 4 })
        );
    }

    #[test]
    fn board_and_label() {
        const API: FullVersion = FullVersion::new("portwright_api", Version::new(0, 2, 0));
        const ID: &str = crate::api_id_string!(API, HASH, "pw");
        let board = Board::new("B135", "B").ok();
        let mut buf = [0u8; 128];
        let s = with_board(ID, board, "bench b=b1a", &mut buf);
        assert_eq!(
            s,
            "ww:portwright_api@0.2.0 h=042c28cc0c9da99b n=pw b=b135b l=bench b=b1a"
        );
        let parsed = parse(s).unwrap();
        assert_eq!(parsed.short_name, Some("pw"));
        assert_eq!(parsed.board, Some("b135b"));
        assert_eq!(parsed.label, Some("bench b=b1a"));

        let s = with_board(ID, board, " ", &mut buf);
        assert_eq!(parse(s).unwrap().board, Some("b135b"));
        assert_eq!(parse(s).unwrap().label, None);
        assert_eq!(with_board(ID, None, "", &mut buf), ID);

        // a device's string is untrusted: a board breaking the rules is dropped, the rest still reads
        for bad in ["B135B", "b135-b", "135b", "", "abcdefghijklmnopq"] {
            let id = format!("ww:a@1.2.3 n=pw b={bad} l=lbl");
            let parsed = parse(&id).unwrap();
            assert_eq!(parsed.board, None, "{bad}");
            assert_eq!(parsed.short_name, Some("pw"));
            assert_eq!(parsed.label, Some("lbl"));
        }
    }

    /// What a firmware does that reads its revision from straps, the code of `docs/advanced/usb_inside.md`.
    #[test]
    fn revision_known_at_run_time() {
        const API: FullVersion = FullVersion::new("portwright_api", Version::new(0, 2, 0));
        const API_ID: &str = crate::api_id_string!(API, HASH, "pw");
        fn interface_string<'b>(revision: &str, label: &str, buf: &'b mut [u8; 126]) -> &'b str {
            // --8<-- [start:with_board]
            // `None` when the straps fit no revision: hosts then see no board
            let board = crate::api_id::Board::new("B135", revision).ok();
            let api_id = crate::api_id::with_board(API_ID, board, label, buf);
            // --8<-- [end:with_board]
            api_id
        }
        let mut buf = [0; 126];
        assert!(interface_string("B", "left", &mut buf).ends_with(" n=pw b=b135b l=left"));
        assert!(interface_string("", "left", &mut buf).ends_with(" n=pw l=left"));
    }

    /// A full string cuts the label, never the board.
    #[test]
    fn board_is_never_cut() {
        const API: FullVersion = FullVersion::new("blinky_api", Version::new(1, 0, 0));
        const ID: &str = crate::api_id_string!(API, HASH);
        let board = Board::new("B135", "B").ok();
        let label = "ы".repeat(200);
        let mut buf = [0u8; 512];
        let s = with_board(ID, board, &label, &mut buf);
        assert_eq!(s.encode_utf16().count(), USB_STRING_MAX_CHARS);
        assert_eq!(parse(s).unwrap().board, Some("b135b"));

        // an id that leaves room for the board and " l=" but no character, then for nothing
        let with_board_len = " b=b135b".len();
        for (room, has_board) in [
            (with_board_len + LABEL_KEY.len(), true),
            (with_board_len, true),
            (with_board_len - 1, false),
            (0, false),
        ] {
            let version = "@1.0.0";
            let name = "a".repeat(USB_STRING_MAX_CHARS - room - "ww:".len() - version.len());
            let id = format!("ww:{name}{version}");
            let s = with_board(&id, board, "я", &mut buf);
            assert!(s.encode_utf16().count() <= USB_STRING_MAX_CHARS, "{room}");
            let parsed = parse(s).unwrap();
            assert_eq!(parsed.crate_id, name);
            assert_eq!(parsed.board.is_some(), has_board, "{room}");
        }

        // the same with a short buffer
        let mut buf = [0u8; ID.len() + 8];
        let s = with_board(ID, board, "lamp", &mut buf);
        assert_eq!(s, format!("{ID} b=b135b"));
        assert_eq!(with_board(ID, board, "lamp", &mut [0; 10]), "");
    }

    /// Hosts of 0.20 and before read a string with a board as they read one without: the field loop is their
    /// `parse`'s, which skips what it doesn't know.
    #[test]
    fn older_hosts_skip_the_board() {
        fn fields_0_20(mut fields: &str) -> (Option<&str>, Option<&str>, Option<&str>) {
            let (mut hash, mut short_name, mut label) = (None, None, None);
            while !fields.is_empty() {
                if let Some(l) = fields.strip_prefix("l=") {
                    label = Some(l);
                    break;
                }
                let (field, rest) = fields.split_once(' ').unwrap_or((fields, ""));
                if let Some(h) = field.strip_prefix("h=") {
                    hash = Some(h);
                } else if let Some(n) = field.strip_prefix("n=") {
                    short_name = Some(n);
                }
                fields = rest;
            }
            (hash, short_name, label)
        }
        const API: FullVersion = FullVersion::new("portwright_api", Version::new(0, 2, 0));
        const ID: &str = crate::api_id_string!(API, HASH, "pw");
        let mut buf = [0u8; USB_STRING_MAX_CHARS];
        let s = with_board(ID, Board::new("B135", "B").ok(), "Left bench", &mut buf);
        let (_, fields) = s.split_once(' ').unwrap();
        assert_eq!(
            fields_0_20(fields),
            (Some("042c28cc0c9da99b"), Some("pw"), Some("Left bench"))
        );
    }

    #[test]
    fn unknown_fields_ignored() {
        let parsed = parse("ww:a@1.2.3 x=future h=042c28cc0c9da99b y l=lbl").unwrap();
        assert_eq!(parsed.hash, Some(HASH));
        assert_eq!(parsed.label, Some("lbl"));
    }

    #[test]
    fn not_an_id() {
        assert!(parse("WireWeaver Generic").is_none());
        assert!(parse("ww:").is_none());
        assert!(parse("ww:a").is_none());
        assert!(parse("ww:@1.0.0").is_none());
        assert!(parse("ww:a@1.0").is_none());
        assert!(parse("ww:a@1.0.0.0").is_none());
        assert_eq!(parse("ww:a@1.0.0 h=zz").unwrap().hash, None);
    }
}
