//! A device's short product name (API-81): `pw` for Portwright, declared by its API root
//! (`#[ww_api_root(short_name = "pw")]`). Apps name devices from it with a number, `pw0`, `pw1`, so it is short and
//! plain: lower-case ASCII letters and digits, starting with a letter.

/// Longest short name, in bytes (one byte per character).
pub const SHORT_NAME_LEN_MAX: usize = 16;

/// Why a text is not a short name, [check].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortNameError {
    /// No characters.
    Empty,
    /// Longer than [SHORT_NAME_LEN_MAX] bytes.
    TooLong,
    /// Starts with a digit: `pw0` must read as a name and a number.
    LeadingDigit,
    /// A character other than `a-z` and `0-9` at this byte offset.
    Character { at: usize },
}

impl core::fmt::Display for ShortNameError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Empty => write!(f, "a short name is not empty"),
            Self::TooLong => write!(f, "a short name is at most {SHORT_NAME_LEN_MAX} characters"),
            Self::LeadingDigit => write!(f, "a short name starts with a letter"),
            Self::Character { at } => write!(
                f,
                "a short name has lower-case letters and digits only (`a-z`, `0-9`, no `-` or `_`): byte {at} is not one"
            ),
        }
    }
}

impl core::error::Error for ShortNameError {}

/// Checks that `name` is a short name: 1 to [SHORT_NAME_LEN_MAX] of `a-z` and `0-9`, a letter first.
pub const fn check(name: &str) -> Result<(), ShortNameError> {
    let bytes = name.as_bytes();
    if bytes.is_empty() {
        return Err(ShortNameError::Empty);
    }
    if bytes.len() > SHORT_NAME_LEN_MAX {
        return Err(ShortNameError::TooLong);
    }
    if bytes[0].is_ascii_digit() {
        return Err(ShortNameError::LeadingDigit);
    }
    let mut at = 0;
    while at < bytes.len() {
        if !matches!(bytes[at], b'a'..=b'z' | b'0'..=b'9') {
            return Err(ShortNameError::Character { at });
        }
        at += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names() {
        assert_eq!(check("pw"), Ok(()));
        assert_eq!(check("s3"), Ok(()));
        assert_eq!(check("abcdefghijklmnop"), Ok(()));
        assert_eq!(check(""), Err(ShortNameError::Empty));
        assert_eq!(check("abcdefghijklmnopq"), Err(ShortNameError::TooLong));
        assert_eq!(check("3d"), Err(ShortNameError::LeadingDigit));
        assert_eq!(check("p-w"), Err(ShortNameError::Character { at: 1 }));
        assert_eq!(check("p_w"), Err(ShortNameError::Character { at: 1 }));
        assert_eq!(check("Pw"), Err(ShortNameError::Character { at: 0 }));
        assert_eq!(check("pé"), Err(ShortNameError::Character { at: 1 }));
    }
}
