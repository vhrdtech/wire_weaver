//! Recordings and logs without the secrets of programs: the token of a hold (SRV-118) and the id of a program that arms a
//! level (SRV-122). Who has one can sign for the program and end what it has.

use std::borrow::Cow;
use std::ops::Range;

use crate::client::arming::paths::{ArmingPaths, Calls};
use wire_weaver::prelude::DeserializeShrinkWrap;
use wire_weaver::shrink_wrap::RefBox;
use ww_client_server::extended::ExtendedKind;
use ww_client_server::hold::{HoldOp, HoldToken};
use ww_client_server::{MultiArgs, PathKind, Request, RequestKind};

/// Of a token, and of an id.
const SECRET_LEN: usize = size_of::<u64>();

/// The message `bytes` of `kind` as a recording or a log may have it: the token of a hold is zeros, and so is the
/// id in a call of a trait at `armings`; the rest is as it was. Only such a request is copied.
pub(crate) fn without_secret<'b>(
    kind: u8,
    bytes: &'b [u8],
    armings: &ArmingPaths,
) -> Cow<'b, [u8]> {
    if kind != ww_link::Kind::Data0 as u8 {
        return Cow::Borrowed(bytes);
    }
    let Some(secret) = secret(bytes, armings) else {
        return Cow::Borrowed(bytes);
    };
    let mut blanked = bytes.to_vec();
    if let Some(secret) = blanked.get_mut(secret) {
        secret.fill(0);
    }
    Cow::Owned(blanked)
}

/// Where the token or the id is in `request`. For a kind or an operation this client can't read, a newer one or a
/// damaged one, everything it says: a token may be anywhere in it.
fn secret(request: &[u8], armings: &ArmingPaths) -> Option<Range<usize>> {
    let read = Request::from_ww_bytes(request).ok()?;
    let mut kind = read.kind;
    // a multi request has no hold in it, only calls, reads and writes
    while let RequestKind::At { kind: later, .. } = &kind {
        let later = later.read().ok()?;
        kind = later;
    }
    // a hold or a call of the trait `Arming` may be in the API of a mount slot; wrappers that can't be opened count as
    // unreadable themselves
    let kind = match kind.innermost() {
        Ok(RequestKind::At { .. }) | Err(_) => kind,
        Ok(inner) => inner,
    };
    let RequestKind::Extended { op } = &kind else {
        return arming_id(request, &read.path_kind, &kind, armings);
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
        Ok(
            ExtendedKind::InMount { .. } | ExtendedKind::InLoad { .. } | ExtendedKind::Unknown(_),
        )
        | Err(_) => None,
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
        .windows(SECRET_LEN)
        .position(is_token);
    // it was read from there, so it is there
    Some(at.map_or(all, |at| first + at..first + at + SECRET_LEN))
}

/// Where the id is in the arguments of a call of the trait `Arming`: in front. All arguments of a multi request, which no
/// device runs, and of a call that this client doesn't know: the id may be anywhere in them. So it is with every call once
/// `armings` no longer has all mounts.
fn arming_id(
    request: &[u8],
    path_kind: &PathKind<'_>,
    kind: &RequestKind<'_>,
    armings: &ArmingPaths,
) -> Option<Range<usize>> {
    let (args, is_alone) = match kind {
        RequestKind::Call { args } => (args.0, true),
        RequestKind::MultiCall {
            multi_args: MultiArgs::Same(args) | MultiArgs::Different(args),
            ..
        } => (args.as_slice(), false),
        _ => return None,
    };
    if armings.is_empty() && matches!(path_kind, PathKind::Absolute { .. }) {
        return None;
    }
    let (path_kind, kind) = (path_kind.make_owned().ok()?, kind.make_owned().ok()?);
    if !armings.may_be_called(&path_kind, &kind, Calls::Any) && !armings.is_cut() {
        return None;
    }
    // the arguments were read from the request, they are a part of it
    let start = args.as_ptr().addr().checked_sub(request.as_ptr().addr())?;
    let is_known = is_alone && armings.may_be_called(&path_kind, &kind, Calls::Known);
    let len = match is_known && args.len() >= SECRET_LEN {
        true => SECRET_LEN,
        false => args.len(),
    };
    Some(start..start + len)
}
