//! A request's payload as ww_json text (SRV-93, INT-14), cut at a length the hook names: what a person approving a
//! call reads ("vbus_cycle(off: 2 s)"), what an audit record keeps.

use std::boxed::Box;
use std::fmt;
use std::io;
use std::string::String;
use std::vec::Vec;

use ww_self::{
    ApiBundleOwned, ApiItemKindOwned, ApiItemOwned, NumericValue, TypeOwned, ValueOwned,
};

use super::{Payload, PayloadKind};

/// A payload as JSON text, see [Resource::payload_text](super::Resource::payload_text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PayloadText {
    /// Compact JSON, at most the bytes asked for: an object of the arguments by name, or the value written.
    pub text: String,
    /// The JSON was longer and [text](Self::text) is its start, cut at a character boundary: no longer JSON.
    pub cut: bool,
}

/// Why a payload has no [PayloadText].
#[derive(Debug)]
#[non_exhaustive]
pub enum PayloadTextError {
    /// The resource has no model to read the payload with ([Resource::item_model](super::Resource::item_model) is
    /// `None`), or the item it names takes no payload of this kind.
    NoModel,
    /// The values of a call in the same process don't serialize.
    Encode(shrink_wrap::Error),
    /// The bytes don't decode as the item's type: a request from a client of another version, or malformed.
    Decode(Box<dyn std::error::Error + Send + Sync>),
    /// The decoded value has no JSON form.
    Json(ww_json::JsonError),
}

impl fmt::Display for PayloadTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PayloadTextError::NoModel => {
                f.write_str("no model of the item to read the payload with")
            }
            PayloadTextError::Encode(_) => f.write_str("the call's values don't serialize"),
            PayloadTextError::Decode(_) => {
                f.write_str("the payload doesn't decode as the item's type")
            }
            PayloadTextError::Json(_) => f.write_str("the payload has no JSON form"),
        }
    }
}

impl std::error::Error for PayloadTextError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PayloadTextError::NoModel => None,
            PayloadTextError::Encode(e) => Some(e),
            PayloadTextError::Decode(e) => Some(e.as_ref()),
            PayloadTextError::Json(e) => Some(e),
        }
    }
}

/// `payload` of the item `item` of `bundle` as JSON text of at most `text_bytes_max` bytes.
pub(super) fn render(
    payload: &Payload<'_>,
    bundle: &ApiBundleOwned,
    item: &ApiItemOwned,
    text_bytes_max: usize,
) -> Result<PayloadText, PayloadTextError> {
    let bytes = payload.bytes().map_err(PayloadTextError::Encode)?;
    let json = match (payload.kind(), &item.kind) {
        (
            PayloadKind::Args,
            ApiItemKindOwned::Method { args, .. } | ApiItemKindOwned::StreamFn { args, .. },
        ) => {
            let values = ValueOwned::des_args_dyn(&bytes, args, bundle)
                .map_err(|e| PayloadTextError::Decode(e.into()))?;
            ww_json::args_to_json(&values, args, bundle)
        }
        (PayloadKind::Value | PayloadKind::Item, ApiItemKindOwned::Property { ty, .. }) => {
            let value = ValueOwned::des_shrink_wrap_dyn(&bytes, ty, bundle)
                .map_err(|e| PayloadTextError::Decode(e.into()))?;
            ww_json::to_json(&value, ty, bundle)
        }
        // a plain `Write` to a sink is a value as the request names it, an item by the model
        (PayloadKind::Value | PayloadKind::Item, kind) => match kind.as_stream() {
            Some((ty, false, _)) => {
                let value = sink_item(&bytes, ty, bundle)?;
                ww_json::to_json(&value, ty, bundle)
            }
            _ => return Err(PayloadTextError::NoModel),
        },
        _ => return Err(PayloadTextError::NoModel),
    }
    .map_err(PayloadTextError::Json)?;
    let mut out = Capped {
        out: Vec::new(),
        max: text_bytes_max,
        cut: false,
    };
    if let Err(e) = serde_json::to_writer(&mut out, &json)
        && !out.cut
    {
        return Err(PayloadTextError::Decode(e.into()));
    }
    Ok(out.into_text())
}

/// An item of a sink of `ty`: of a sink of bytes the bytes alone, without a length, as the sink's handler gets them.
fn sink_item(
    bytes: &[u8],
    ty: &TypeOwned,
    bundle: &ApiBundleOwned,
) -> Result<ValueOwned, PayloadTextError> {
    let is_bytes = ty
        .is_byte_slice(bundle)
        .map_err(|e| PayloadTextError::Decode(e.into()))?;
    if is_bytes {
        let item = bytes
            .iter()
            .map(|b| ValueOwned::Numeric(NumericValue::U8(*b)));
        return Ok(ValueOwned::Vec(item.collect()));
    }
    ValueOwned::des_shrink_wrap_dyn(bytes, ty, bundle)
        .map_err(|e| PayloadTextError::Decode(e.into()))
}

/// A writer that keeps the first `max` bytes and refuses the rest.
struct Capped {
    out: Vec<u8>,
    max: usize,
    cut: bool,
}

impl Capped {
    fn into_text(mut self) -> PayloadText {
        let text = match String::from_utf8(self.out) {
            Ok(text) => text,
            Err(e) => {
                // a cut through a character: keep what is before it
                let valid = e.utf8_error().valid_up_to();
                self.out = e.into_bytes();
                self.out.truncate(valid);
                String::from_utf8(self.out).expect("valid up to here")
            }
        };
        PayloadText {
            text,
            cut: self.cut,
        }
    }
}

impl io::Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.max.saturating_sub(self.out.len());
        if buf.len() > room {
            self.out.extend_from_slice(&buf[..room]);
            self.cut = true;
            return Err(io::Error::other("the text is longer than asked for"));
        }
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn a_cut_keeps_whole_characters() {
        let mut capped = Capped {
            out: Vec::new(),
            max: 4,
            cut: false,
        };
        assert!(capped.write_all("ab\u{e9}\u{e9}".as_bytes()).is_err());
        let text = capped.into_text();
        assert_eq!(text.text, "ab\u{e9}");
        assert!(text.cut);
        let mut whole = Capped {
            out: Vec::new(),
            max: 4,
            cut: false,
        };
        whole.write_all(b"abcd").expect("fits");
        assert_eq!(
            whole.into_text(),
            PayloadText {
                text: "abcd".to_owned(),
                cut: false
            }
        );
    }
}
