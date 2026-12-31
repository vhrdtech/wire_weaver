//! A Windows security identifier (SRV-71): the account a named pipe's client runs as, what `Peer::Windows` carries
//! as `Peer::Unix` carries a uid.

use core::fmt;
use core::str::FromStr;

/// A Windows security identifier (SID): an account or a group, `S-1-5-21-…-1001` in text.
///
/// Held by value in its binary form ([MS-DTYP] 2.4.2.2): revision 1, the count of sub-authorities (at most 15), the
/// 48-bit identifier authority and the sub-authorities. `no_std` and `Copy`, so it fits a [Peer](crate::Peer) and a
/// policy compares two with `==`.
///
/// [MS-DTYP]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-dtyp/
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Sid {
    /// The binary form, zero past its length: equal SIDs are equal arrays.
    bytes: [u8; Sid::LEN_MAX],
}

/// Why bytes or text are not a [Sid].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SidError {
    /// The revision is not 1, the only one Windows defines.
    Revision(u8),
    /// More sub-authorities than [Sid::SUB_AUTHORITIES_MAX].
    SubAuthorities(usize),
    /// The bytes are not as long as their header says: `expected` from the count of sub-authorities.
    Length { expected: usize, got: usize },
    /// The identifier authority is wider than 48 bits.
    Authority(u64),
    /// The text is not `S-1-<authority>-<sub-authority>…` with decimal numbers (or a `0x` authority).
    Text,
}

impl fmt::Display for SidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SidError::Revision(r) => write!(f, "SID revision {r}, only 1 is defined"),
            SidError::SubAuthorities(n) => write!(
                f,
                "{n} sub-authorities, a SID has at most {}",
                Sid::SUB_AUTHORITIES_MAX
            ),
            SidError::Length { expected, got } => {
                write!(f, "a SID of {got} bytes, its header says {expected}")
            }
            SidError::Authority(a) => write!(f, "identifier authority {a} is wider than 48 bits"),
            SidError::Text => f.write_str("not a SID in text (S-1-<authority>-<sub-authority>...)"),
        }
    }
}

impl core::error::Error for SidError {}

impl Sid {
    /// Sub-authorities a SID has at most (`SID_MAX_SUB_AUTHORITIES`).
    pub const SUB_AUTHORITIES_MAX: usize = 15;
    /// Bytes of the longest SID (`SECURITY_MAX_SID_SIZE`).
    pub const LEN_MAX: usize = HEADER_LEN + 4 * Self::SUB_AUTHORITIES_MAX;
    /// The only revision Windows defines.
    const REVISION: u8 = 1;
    /// The largest identifier authority: 48 bits.
    const AUTHORITY_MAX: u64 = (1 << 48) - 1;

    /// The SID of identifier authority `authority` and `sub_authorities`: `Sid::new(5, &[18])` is `S-1-5-18`.
    ///
    /// # Errors
    ///
    /// [SidError::Authority] past 48 bits, [SidError::SubAuthorities] past 15.
    pub fn new(authority: u64, sub_authorities: &[u32]) -> Result<Sid, SidError> {
        if authority > Self::AUTHORITY_MAX {
            return Err(SidError::Authority(authority));
        }
        let count = sub_authorities.len();
        if count > Self::SUB_AUTHORITIES_MAX {
            return Err(SidError::SubAuthorities(count));
        }
        let mut bytes = [0u8; Self::LEN_MAX];
        bytes[0] = Self::REVISION;
        bytes[1] = u8::try_from(count).expect("at most SUB_AUTHORITIES_MAX");
        bytes[2..HEADER_LEN].copy_from_slice(&authority.to_be_bytes()[2..]);
        for (chunk, sub) in bytes[HEADER_LEN..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(sub_authorities)
        {
            chunk.copy_from_slice(&sub.to_le_bytes());
        }
        Ok(Sid { bytes })
    }

    /// A SID in its binary form, exactly as long as its header says: what `GetTokenInformation` and `GetLengthSid`
    /// give.
    ///
    /// # Errors
    ///
    /// [SidError::Revision], [SidError::SubAuthorities] or [SidError::Length].
    pub fn from_bytes(bytes: &[u8]) -> Result<Sid, SidError> {
        let (Some(&revision), Some(&count)) = (bytes.first(), bytes.get(1)) else {
            return Err(SidError::Length {
                expected: HEADER_LEN,
                got: bytes.len(),
            });
        };
        if revision != Self::REVISION {
            return Err(SidError::Revision(revision));
        }
        let count = usize::from(count);
        if count > Self::SUB_AUTHORITIES_MAX {
            return Err(SidError::SubAuthorities(count));
        }
        let expected = HEADER_LEN + 4 * count;
        if bytes.len() != expected {
            return Err(SidError::Length {
                expected,
                got: bytes.len(),
            });
        }
        let mut sid = Sid {
            bytes: [0; Self::LEN_MAX],
        };
        sid.bytes[..expected].copy_from_slice(bytes);
        Ok(sid)
    }

    /// The binary form, [Sid::from_bytes]'s input.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..HEADER_LEN + 4 * usize::from(self.bytes[1])]
    }

    /// The identifier authority: 5 for `NT AUTHORITY`, 1 for `Everyone`'s `WORLD`.
    pub fn authority(&self) -> u64 {
        let mut be = [0u8; 8];
        be[2..].copy_from_slice(&self.bytes[2..HEADER_LEN]);
        u64::from_be_bytes(be)
    }

    /// The sub-authorities in order; the last is the relative id of an account in its domain (500 Administrator,
    /// 1000 and up a local user).
    pub fn sub_authorities(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.as_bytes()[HEADER_LEN..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
    }
}

/// Revision, count of sub-authorities and the 6 bytes of the identifier authority.
const HEADER_LEN: usize = 8;

impl fmt::Display for Sid {
    /// `S-1-5-21-1406507663-30412237-2324297848-1000`; an authority of 2^32 or more in hex (`S-1-0x1F0000000000-…`), as
    /// Windows writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let authority = self.authority();
        if authority >> 32 == 0 {
            write!(f, "S-1-{authority}")?;
        } else {
            write!(f, "S-1-0x{authority:012X}")?;
        }
        for sub in self.sub_authorities() {
            write!(f, "-{sub}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Sid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sid({self})")
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Sid {
    fn format(&self, f: defmt::Formatter<'_>) {
        defmt::write!(f, "Sid({=[u8]})", self.as_bytes());
    }
}

impl FromStr for Sid {
    type Err = SidError;

    /// The text [Display](fmt::Display) writes: `S-1-`, the authority in decimal or as `0x` and hex, then each
    /// sub-authority in decimal.
    fn from_str(s: &str) -> Result<Sid, SidError> {
        let mut parts = s.strip_prefix("S-1-").ok_or(SidError::Text)?.split('-');
        let authority = parts.next().ok_or(SidError::Text)?;
        let authority = match authority.strip_prefix("0x") {
            Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                u64::from_str_radix(hex, 16).map_err(|_| SidError::Text)?
            }
            Some(_) => return Err(SidError::Text),
            None => parse_decimal(authority)?,
        };
        let mut subs = [0u32; Sid::SUB_AUTHORITIES_MAX];
        let mut count = 0;
        for part in parts {
            let slot = subs
                .get_mut(count)
                .ok_or(SidError::SubAuthorities(count + 1))?;
            *slot = parse_decimal(part)?;
            count += 1;
        }
        Sid::new(authority, &subs[..count])
    }
}

/// Digits only: `u32::from_str` also takes a leading `+`, which no SID has.
fn parse_decimal<T: FromStr>(part: &str) -> Result<T, SidError> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SidError::Text);
    }
    part.parse().map_err(|_| SidError::Text)
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate std;
    use std::format;
    use std::string::ToString;

    /// `S-1-5-21-1406507663-30412237-2324297848-1000` as `GetTokenInformation(TokenUser)` gives it.
    const USER: [u8; 28] = [
        1, 5, 0, 0, 0, 0, 0, 5, // revision, count, authority 5
        21, 0, 0, 0, // 21
        0x8f, 0x9a, 0xd5, 0x53, // 1406507663
        0xcd, 0x0d, 0xd0, 0x01, // 30412237
        0x78, 0xf8, 0x89, 0x8a, // 2324297848
        0xe8, 0x03, 0, 0, // 1000
    ];

    #[test]
    fn binary_and_text_agree() {
        let sid = Sid::from_bytes(&USER).unwrap();
        let text = "S-1-5-21-1406507663-30412237-2324297848-1000";
        assert_eq!(sid.to_string(), text);
        assert_eq!(text.parse::<Sid>(), Ok(sid));
        assert_eq!(sid.as_bytes(), &USER);
        assert_eq!(sid.authority(), 5);
        assert_eq!(sid.sub_authorities().last(), Some(1000));
        assert_eq!(format!("{sid:?}"), format!("Sid({text})"));
        assert_eq!(
            Sid::new(5, &[21, 1406507663, 30412237, 2324297848, 1000]),
            Ok(sid)
        );
    }

    #[test]
    fn well_known_and_extreme_sids() {
        let system = Sid::new(5, &[18]).unwrap();
        assert_eq!(system.to_string(), "S-1-5-18");
        assert_eq!(system.as_bytes(), &[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]);
        let none = Sid::new(0, &[]).unwrap();
        assert_eq!(none.to_string(), "S-1-0");
        assert_eq!("S-1-0".parse(), Ok(none));
        let longest = Sid::new(Sid::AUTHORITY_MAX, &[u32::MAX; 15]).unwrap();
        assert_eq!(longest.as_bytes().len(), Sid::LEN_MAX);
        let text = longest.to_string();
        assert!(text.starts_with("S-1-0xFFFFFFFFFFFF-4294967295-"), "{text}");
        assert_eq!(text.parse(), Ok(longest));
        assert_eq!(Sid::from_bytes(longest.as_bytes()), Ok(longest));
    }

    #[test]
    fn equal_sids_are_equal_whatever_they_were_made_from() {
        let a = Sid::new(5, &[32, 544]).unwrap();
        let b: Sid = "S-1-5-32-544".parse().unwrap();
        let c = Sid::from_bytes(a.as_bytes()).unwrap();
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_ne!(a, Sid::new(5, &[32, 545]).unwrap());
        // a prefix is another SID
        assert_ne!(a, Sid::new(5, &[32]).unwrap());
    }

    #[test]
    fn bad_bytes_are_refused() {
        assert_eq!(
            Sid::from_bytes(&[]),
            Err(SidError::Length {
                expected: 8,
                got: 0
            })
        );
        assert_eq!(
            Sid::from_bytes(&[2, 0, 0, 0, 0, 0, 0, 5]),
            Err(SidError::Revision(2))
        );
        assert_eq!(
            Sid::from_bytes(&[1, 16, 0, 0, 0, 0, 0, 5]),
            Err(SidError::SubAuthorities(16))
        );
        assert_eq!(
            Sid::from_bytes(&USER[..27]),
            Err(SidError::Length {
                expected: 28,
                got: 27
            })
        );
        let mut longer = [0u8; 29];
        longer[..28].copy_from_slice(&USER);
        assert_eq!(
            Sid::from_bytes(&longer),
            Err(SidError::Length {
                expected: 28,
                got: 29
            })
        );
    }

    #[test]
    fn bad_text_is_refused() {
        for text in [
            "",
            "S-1",
            "S-1-",
            "S-2-5-18",
            "s-1-5-18",
            "S-1-5--18",
            "S-1-5-18-",
            "S-1-5-+18",
            "S-1-5-4294967296",
            "S-1-x-18",
            "S-1-0x-18",
        ] {
            assert!(text.parse::<Sid>().is_err(), "{text:?}");
        }
        assert_eq!(
            "S-1-281474976710656".parse::<Sid>(),
            Err(SidError::Authority(1 << 48))
        );
        let sixteen = format!("S-1-5{}", "-1".repeat(16));
        assert_eq!(sixteen.parse::<Sid>(), Err(SidError::SubAuthorities(16)));
    }
}
