//! Recordings and logs without the secrets of programs: the id of a program that arms a level (SRV-122). Who has one can
//! ping for the program and end what it has armed.

use std::borrow::Cow;
use std::ops::Range;

use crate::client::arming::paths::{ArmingPaths, Calls};
use wire_weaver::prelude::DeserializeShrinkWrap;
use wire_weaver::shrink_wrap::RefBox;
use ww_client_server::{MultiArgs, PathKind, Request, RequestKind};

/// Of an id.
const SECRET_LEN: usize = size_of::<u64>();

/// The message `bytes` of `kind` as a recording or a log may have it: the id in a call of a trait at `armings` is zeros,
/// the rest is as it was. Only such a request is copied.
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

/// Where the id is in `request`. For a kind this client can't read, a newer one, a damaged one or the hold of an older
/// client (SRV-118), everything it says: a secret may be anywhere in it.
fn secret(request: &[u8], armings: &ArmingPaths) -> Option<Range<usize>> {
    let read = Request::from_ww_bytes(request).ok()?;
    let mut kind = read.kind;
    // a multi request has no other kind in it, only calls, reads and writes
    while let RequestKind::At { kind: later, .. } = &kind {
        let later = later.read().ok()?;
        kind = later;
    }
    // a call of the trait `Arming` may be in the API of a mount slot; wrappers that can't be opened count as
    // unreadable themselves
    let kind = match kind.innermost() {
        Ok(RequestKind::At { .. }) | Err(_) => kind,
        Ok(inner) => inner,
    };
    let RequestKind::Extended { op } = &kind else {
        return arming_id(request, &read.path_kind, &kind, armings);
    };
    let RefBox::Buf { buf } = op else {
        return None;
    };
    let cursors = buf.cursors_in(request)?;
    // it starts with two nibbles, the number of the kind and the first one of what it says; the lengths of the path are
    // behind it
    let end = cursors.back_nibble / 2;
    Some((cursors.front_bit + 8).div_ceil(8).min(end)..end)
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
