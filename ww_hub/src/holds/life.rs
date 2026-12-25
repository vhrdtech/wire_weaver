//! Whether a hold still lives, for the requests of its program that wait in the hub: one that waits while the hold runs
//! out would act on the level after its safe state.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use wire_weaver::shrink_wrap::{SerializeShrinkWrap, UVlq32};
use wire_weaver_client::internal::ForwardCheck;
use ww_client_server::{Error, ErrorKind, Event, err_seq};
use ww_device::ww_link::Kind;
use ww_error::{CommonError, Detail};

use crate::locked::Locked;
use crate::tunnel::TunnelQueue;

/// Shared by a hold and the requests that wait. It has no token.
#[derive(Default)]
pub(super) struct Life(Mutex<State>);

#[derive(Default)]
struct State {
    /// When the last sign of life that the device answered came through the hub
    heard: Option<Instant>,
    /// The hold time, `None` while the hub doesn't know it
    time: Option<Duration>,
    /// The device said that it ended
    lost: bool,
}

impl Life {
    pub(super) fn heard(&self, asked: Instant) {
        let mut state = self.0.locked();
        state.heard = state.heard.max(Some(asked));
    }

    pub(super) fn timed(&self, time: Duration) {
        self.0.locked().time = Some(time);
    }

    pub(super) fn lose(&self) {
        self.0.locked().lost = true;
    }

    /// Whether the hold is over: the device said so, or its time ran out since the last sign of life it answered.
    pub(super) fn is_over(&self, now: Instant) -> bool {
        let state = self.0.locked();
        let ran_out = |(heard, time)| now.saturating_duration_since(heard) >= time;
        state.lost || state.heard.zip(state.time).is_some_and(ran_out)
    }
}

/// Lets a request go out while all of `lives` go on. One that is refused is answered in `queue`, unless its `seq` is 0.
pub(super) fn check(lives: Vec<Arc<Life>>, queue: Arc<TunnelQueue>, seq: u32) -> ForwardCheck {
    Box::new(move || {
        let now = Instant::now();
        if !lives.iter().any(|life| life.is_over(now)) {
            return Ok(());
        }
        if seq != 0 {
            queue.push(Kind::Data2, refusal(seq));
        }
        let why = "the hold of its level ended while the request waited";
        Err(wire_weaver_client::Error::Other(why.into()))
    })
}

fn refusal(seq: u32) -> Vec<u8> {
    let reason = Detail::text("its hold ended");
    let kind = ErrorKind::Common(CommonError::WrongState { reason });
    let event = Event {
        seq: UVlq32(seq),
        result: Err(Error::new(err_seq::HOLD_REQUIRED, kind)),
    };
    let mut buf = [0; 64];
    let refusal = event.to_ww_bytes(&mut buf);
    refusal.map(<[u8]>::to_vec).unwrap_or_default()
}
