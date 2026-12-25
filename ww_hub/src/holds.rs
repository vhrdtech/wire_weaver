//! Holds of the programs behind the hub (SRV-118): the hub passes their signs of life on and never makes one. When a
//! program is gone, the hub tells the device at once instead of letting the hold time run out.

use wire_weaver::shrink_wrap::DeserializeShrinkWrap;
use wire_weaver_client::ww_client_server::hold::{HoldEnd, HoldOp, HoldOpOwned, HoldToken};
use wire_weaver_client::ww_client_server::{
    PathKind, Priority, Request, RequestKind, RequestKindOwned,
};

use crate::envelope;

/// Holds remembered for one program; the oldest is forgotten for a new one, and ends by its time then.
const HOLDS_PER_TUNNEL_MAX: usize = 64;

/// The holds taken through the hub on one device.
#[derive(Default)]
pub(crate) struct Holds(Vec<Taken>);

struct Taken {
    tunnel: u32,
    path: Vec<u32>,
    token: HoldToken,
}

impl Holds {
    /// Notes what a request of `tunnel` takes or ends. Whether the device grants it is not awaited: ending a hold it
    /// refused changes nothing there.
    pub(crate) fn sent(&mut self, tunnel: u32, request: &[u8]) {
        let Ok(request) = Request::from_ww_bytes(request) else {
            return;
        };
        let (RequestKind::Hold { op }, PathKind::Absolute { path }) =
            (&request.kind, &request.path_kind)
        else {
            return;
        };
        match op.read() {
            Ok(HoldOp::Take { token, .. }) => {
                let Ok(path) = path.iter().map(|id| id.map(|id| id.get().0)).collect() else {
                    return;
                };
                self.0.retain(|held| held.token != token);
                if self.of(tunnel).count() >= HOLDS_PER_TUNNEL_MAX
                    && let Some(oldest) = self.0.iter().position(|held| held.tunnel == tunnel)
                {
                    self.0.remove(oldest);
                }
                self.0.push(Taken {
                    tunnel,
                    path,
                    token,
                });
            }
            Ok(HoldOp::End { token, .. }) => self.0.retain(|held| held.token != token),
            _ => {}
        }
    }

    fn of(&self, tunnel: u32) -> impl Iterator<Item = &Taken> {
        self.0.iter().filter(move |held| held.tunnel == tunnel)
    }

    /// `tunnel` is gone: the requests that tell the device its holds are lost.
    pub(crate) fn left(&mut self, tunnel: u32) -> Vec<Vec<u8>> {
        let ends = self.of(tunnel).filter_map(|held| {
            let op = HoldOpOwned::End {
                token: held.token,
                how: HoldEnd::Lost,
            };
            let kind = RequestKindOwned::Hold { op: Box::new(op) };
            envelope::request(&held.path, Priority::NORMAL, kind)
        });
        let ends = ends.collect();
        self.0.retain(|held| held.tunnel != tunnel);
        ends
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(level: u32, token: u64) -> Vec<u8> {
        let op = HoldOpOwned::Take {
            token: HoldToken::from_random(token),
            time: None,
            who: "bench".into(),
        };
        let kind = RequestKindOwned::Hold { op: Box::new(op) };
        envelope::request(&[level], Priority::NORMAL, kind).unwrap()
    }

    #[test]
    fn a_program_that_left_loses_its_own_holds() {
        let mut holds = Holds::default();
        holds.sent(1, &take(4, 40));
        holds.sent(1, &take(4, 40));
        holds.sent(2, &take(5, 50));
        let ends = holds.left(1);
        assert_eq!(ends.len(), 1, "a take sent again is one hold");
        let end = Request::from_ww_bytes(&ends[0]).unwrap();
        let RequestKind::Hold { op } = &end.kind else {
            panic!("{end:?}");
        };
        assert!(matches!(
            op.read().unwrap(),
            HoldOp::End { token, how: HoldEnd::Lost } if token == HoldToken::from_random(40)
        ));
        // the program ends a hold itself: nothing left to say
        let end = envelope::with_seq(1, envelope::split_seq(&holds.left(2)[0]).unwrap().1);
        holds.sent(3, &take(5, 50));
        holds.sent(3, &end);
        assert!(holds.left(3).is_empty());
    }

    #[test]
    fn a_program_can_not_fill_the_hub() {
        let mut holds = Holds::default();
        for token in 0..100 {
            holds.sent(1, &take(4, token));
        }
        assert_eq!(holds.left(1).len(), HOLDS_PER_TUNNEL_MAX);
    }
}
