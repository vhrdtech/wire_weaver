//! Counted and reliable streams served from a local trait (CLT-77): the trait gives
//! [Positioned] items, the first saying the [Session] the stream is in; the
//! connection sends each item with the [StreamHead] its position makes. Positions and runs are the trait's: a
//! device's drop ([Cause::Device]) is the next head's `lost`, any other gap a jump of the position.
//!
//! [Pumps::add_positioned](crate::Pumps::add_positioned) adds such a pump and keeps its [Position], which the
//! stream's status and a `Resend` read.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures_util::stream::{Stream, StreamExt};
use wire_weaver::call::Error;
use wire_weaver::shrink_wrap::{UVlq32, UVlq64};
use wire_weaver::stream::{Cause, Cursor, Positioned, Second, Session};
use ww_client_server::stream::{HeadExt, StreamHead, StreamStatus};
use ww_client_server::ww_si::{Bytes, Index};

use crate::sync::locked;

/// Where a counted or reliable stream served from a local trait is: its session, the oldest position the trait
/// said it keeps and the position of the next unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// Session of the positions.
    pub session: u32,
    /// Oldest position the implementation keeps, as its last [Session] said.
    pub oldest: u64,
    /// Position of the next unit: after the last item sent, or where the session's runs start.
    pub next: u64,
}

impl Position {
    /// Where a stream is right after `session` started or resumed.
    pub fn of_session(session: &Session) -> Self {
        Position {
            session: session.session,
            oldest: session.oldest,
            next: session.resume_from.unwrap_or(session.live_from),
        }
    }

    /// Where a `Resend` from `from` continues: this session at `from`.
    pub fn resend_from(&self, from: u64) -> Cursor {
        Cursor {
            session: self.session,
            pos: from,
        }
    }
}

/// The status of a positioned stream at `position`, closed when None: no store of the server's own, nothing in
/// flight.
pub fn status(position: Option<Position>) -> StreamStatus {
    StreamStatus {
        open: position.is_some(),
        session: position.map(|p| UVlq32(p.session)),
        next: UVlq64(position.map_or(0, |p| p.next)),
        oldest: position.map(|p| UVlq64(p.oldest)),
        newest: None,
        in_flight: Bytes::new(UVlq64(0)),
        store: None,
    }
}

/// The [Session] a local trait's positioned stream starts with, and the stream from its next item on: the first
/// item when it is a session, else a session without backfill at the first item's position (0 when the stream
/// ends right away), the item kept. An error as the first item is the open's error.
pub async fn first_session<T, Tf, S>(mut items: S) -> Result<(Session, Rest<S, T, Tf>), Error>
where
    S: Stream<Item = Result<Positioned<T, Tf>, Error>> + Unpin,
{
    match items.next().await {
        Some(Ok(Positioned::Session(session))) => Ok((session, Rest { first: None, items })),
        Some(Ok(first)) => {
            let at = match &first {
                Positioned::Item { pos, .. } => *pos,
                Positioned::Gap { at, .. } => *at,
                _ => 0,
            };
            Ok((
                Session::new(0, at),
                Rest {
                    first: Some(first),
                    items,
                },
            ))
        }
        Some(Err(e)) => Err(e),
        None => Ok((Session::new(0, 0), Rest { first: None, items })),
    }
}

/// The items after a [first_session]: the item it looked at when that wasn't a session, then the rest.
pub struct Rest<S, T, Tf> {
    first: Option<Positioned<T, Tf>>,
    items: S,
}

impl<S, T, Tf> Stream for Rest<S, T, Tf>
where
    S: Stream<Item = Result<Positioned<T, Tf>, Error>> + Unpin,
    T: Unpin,
    Tf: Unpin,
{
    type Item = Result<Positioned<T, Tf>, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(first) = self.first.take() {
            return Poll::Ready(Some(Ok(first)));
        }
        self.items.poll_next_unpin(cx)
    }
}

/// The events of a positioned stream: each item with its head, until the first error; `position` follows them.
pub(crate) struct Heads<S> {
    items: Option<S>,
    position: Arc<Mutex<Position>>,
    /// Units the device dropped since the last item: the next head's `lost`.
    lost: u64,
}

impl<S> Heads<S> {
    pub(crate) fn new(items: S, position: Arc<Mutex<Position>>) -> Self {
        Heads {
            items: Some(items),
            position,
            lost: 0,
        }
    }
}

impl<S, T> Stream for Heads<S>
where
    S: Stream<Item = Result<Positioned<T, Second>, Error>> + Unpin,
{
    type Item = (StreamHead, T);

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            let Some(items) = this.items.as_mut() else {
                return Poll::Ready(None);
            };
            let item = match items.poll_next_unpin(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(item))) => item,
                // an error is the stream's last item
                Poll::Ready(Some(Err(_)) | None) => {
                    this.items = None;
                    return Poll::Ready(None);
                }
            };
            match item {
                Positioned::Item {
                    pos,
                    units,
                    t,
                    clock_epoch,
                    value,
                    ..
                } => {
                    let lost = std::mem::take(&mut this.lost);
                    let head = StreamHead {
                        pos,
                        units,
                        lost: (lost > 0).then_some(lost),
                        t,
                        ext: clock_epoch.map(|epoch| HeadExt {
                            clock_epoch: Some(Index::new(UVlq32(epoch))),
                            codec_restart: false,
                        }),
                    };
                    locked(&this.position).next = pos + units;
                    return Poll::Ready(Some((head, value)));
                }
                Positioned::Gap {
                    units,
                    cause: Cause::Device,
                    ..
                } => this.lost += units,
                Positioned::Session(session) => {
                    *locked(&this.position) = Position::of_session(&session);
                    this.lost = 0;
                }
                // the positions say it: a jump, a run's start
                Positioned::Gap { .. } | Positioned::BackfillDone | Positioned::Disconnected => {}
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use wire_weaver::stream::Run;

    fn block_on<F: Future>(f: F) -> F::Output {
        futures_util::FutureExt::now_or_never(f).expect("ready")
    }

    #[test]
    fn first_session_takes_the_session_item() {
        let items = stream::iter(vec![
            Ok(Positioned::<u8>::Session(Session::new(7, 10))),
            Ok(Positioned::item(10, 1)),
        ]);
        let (session, rest) = block_on(first_session(items)).expect("opens");
        assert_eq!(session.session, 7);
        let rest: Vec<_> = block_on(rest.collect::<Vec<_>>());
        assert_eq!(rest.len(), 1);
    }

    #[test]
    fn first_session_keeps_an_item() {
        let items = stream::iter(vec![Ok(Positioned::<u8>::item(5, 1))]);
        let (session, rest) = block_on(first_session(items)).expect("opens");
        assert_eq!((session.session, session.live_from), (0, 5));
        assert_eq!(block_on(rest.collect::<Vec<_>>()).len(), 1);
    }

    #[test]
    fn heads_carry_device_drops_and_follow_the_position() {
        let position = Arc::new(Mutex::new(Position::of_session(&Session::new(1, 0))));
        let items = stream::iter(vec![
            Ok(Positioned::<u8>::item(0, 10)),
            Ok(Positioned::Gap {
                run: Run::Live,
                at: 1,
                units: 2,
                cause: Cause::Device,
            }),
            Ok(Positioned::item(3, 11)),
            Ok(Positioned::Gap {
                run: Run::Live,
                at: 4,
                units: 3,
                cause: Cause::Store,
            }),
            Ok(Positioned::item(7, 12)),
            Err(Error::internal("gone")),
            Ok(Positioned::item(8, 13)),
        ]);
        let heads: Vec<_> = block_on(Heads::new(items, position.clone()).collect::<Vec<_>>());
        let got: Vec<_> = heads.iter().map(|(h, v)| (h.pos, h.lost, *v)).collect();
        assert_eq!(got, [(0, None, 10), (3, Some(2), 11), (7, None, 12)]);
        assert_eq!(locked(&position).next, 8);
    }
}
