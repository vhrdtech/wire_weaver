//! Recordings and logs without the tokens of holds (SRV-118): who has one can feed and end the hold.

use std::borrow::Cow;
use std::ops::Range;

use wire_weaver::prelude::DeserializeShrinkWrap;
use wire_weaver::shrink_wrap::RefBox;
use ww_client_server::extended::ExtendedKind;
use ww_client_server::hold::{HoldOp, HoldToken};
use ww_client_server::{Request, RequestKind};

const TOKEN_LEN: usize = size_of::<u64>();

/// The message `bytes` of `kind` as a recording or a log may have it: the token of a hold is zeros,
/// the rest is as it was. Only such a request is copied.
pub(crate) fn without_token(kind: u8, bytes: &[u8]) -> Cow<'_, [u8]> {
    if kind != ww_link::Kind::Data0 as u8 {
        return Cow::Borrowed(bytes);
    }
    let Some(secret) = secret(bytes) else {
        return Cow::Borrowed(bytes);
    };
    let mut blanked = bytes.to_vec();
    if let Some(secret) = blanked.get_mut(secret) {
        secret.fill(0);
    }
    Cow::Owned(blanked)
}

/// Where the token is in `request`. For a kind or an operation this client can't read, a newer one or a damaged one,
/// everything it says: a token may be anywhere in it.
fn secret(request: &[u8]) -> Option<Range<usize>> {
    let mut kind = Request::from_ww_bytes(request).ok()?.kind;
    // the multi requests carry calls, reads and writes only
    while let RequestKind::At { kind: later, .. } = &kind {
        let later = later.read().ok()?;
        kind = later;
    }
    // a hold may be in the API of a mount slot; wrappers that can't be opened count as unreadable themselves
    let kind = match kind.innermost() {
        Ok(RequestKind::At { .. }) | Err(_) => kind,
        Ok(inner) => inner,
    };
    let RequestKind::Extended { op } = kind else {
        return None;
    };
    let token = match op.read() {
        Ok(ExtendedKind::Hold { op }) => match op {
            HoldOp::Take { token, .. }
            | HoldOp::Feed { token }
            | HoldOp::Values { token, .. }
            | HoldOp::End { token, .. } => Some(token),
            HoldOp::Describe => return None,
            HoldOp::Unknown(_) => None,
        },
        Ok(ExtendedKind::InMount { .. } | ExtendedKind::Unknown(_)) | Err(_) => None,
    };
    let RefBox::Buf { buf } = op else {
        return None;
    };
    let cursors = buf.cursors_in(request)?;
    // it starts with two nibbles, the numbers of the kind and the operation; the lengths of the path are behind it
    let (first, end) = (cursors.front_bit / 8, cursors.back_nibble / 2);
    let all = (cursors.front_bit + 8).div_ceil(8).min(end)..end;
    let Some(token) = token else {
        return Some(all);
    };
    let is_token = |at: &[u8]| {
        let bits = at.try_into().map(u64::from_le_bytes);
        bits.is_ok_and(|bits| HoldToken::from_random(bits) == token)
    };
    let at = request
        .get(first..end)?
        .windows(TOKEN_LEN)
        .position(is_token);
    // it was read from there, so it is there
    Some(at.map_or(all, |at| first + at..first + at + TOKEN_LEN))
}
