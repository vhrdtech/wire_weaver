//! Captures of a device: whose taps are on, which client maps wait.

use super::*;

struct Cap;

impl crate::HostCapture for Cap {
    fn source(&self) -> wire_weaver_client::tap::TapSource {
        wire_weaver_client::tap::TapSource::new(|| Box::new(ww_tap::NoTap))
    }
    fn set_options(&self, _: &ww_hub_api::CaptureOptions) {}
    fn client_map(&self, _: ww_tap::ClientMap) {}
    fn save(&self, _: &crate::SavePath) -> Result<crate::Saved, String> {
        Ok(Default::default())
    }
    fn watch(&self, _: ww_hub_api::Pressure) -> Result<Box<dyn crate::HostWatch>, String> {
        Err("none".into())
    }
    fn stats(&self) -> ww_hub_api::CaptureStats {
        Default::default()
    }
    fn tap_lost(&self, _: &str) {}
    fn end(&self) {}
    fn discard(&self) {}
}

pub(super) fn state() -> State {
    State {
        tunnels: BTreeMap::new(),
        next_tag: 1,
        pending: HashMap::new(),
        streams: HashMap::new(),
        holds: crate::holds::Holds::default(),
        observed: HashMap::new(),
        introspect: Introspect::None,
        api: Arc::default(),
        bundle_waiters: vec![],
        key: "dev".into(),
        resolver: wire_weaver_client::snapshots::Resolver::global(),
        keep: false,
        stamp: 0,
        routes: Default::default(),
        out: vec![],
        capture: None,
    }
}

fn set_taps(state: &State) -> usize {
    state
        .out
        .iter()
        .filter(|c| matches!(c, Command::SetTap { .. }))
        .count()
}

/// The end of capture A reaches the device after capture B of it began (the order two tasks of the hub happen to
/// run in): B keeps its taps.
#[test]
fn a_late_untap_leaves_the_new_capture_tapped() {
    let a: Arc<dyn crate::HostCapture> = Arc::new(Cap);
    let b: Arc<dyn crate::HostCapture> = Arc::new(Cap);
    let mut state = state();
    state
        .on_message(ToDevice::Capture(a.clone(), None))
        .unwrap();
    state
        .on_message(ToDevice::Capture(b.clone(), None))
        .unwrap();
    state.on_message(ToDevice::Untap(a)).unwrap();
    assert!(state.capture.as_ref().is_some_and(|c| Arc::ptr_eq(c, &b)));
    assert_eq!(
        set_taps(&state),
        2,
        "tapped for A, then for B; never untapped"
    );
    state.on_message(ToDevice::Untap(b)).unwrap();
    assert!(state.capture.is_none());
    assert_eq!(set_taps(&state), 3);
}

/// A counted-tag request that fails before it goes out leaves no client map waiting for it.
#[test]
fn a_failed_request_leaves_no_map() {
    let mut state = state();
    state.routes.tagged().insert(7, (1, 2));
    state
        .on_forwarded(Forwarded::Failed {
            tag: 7,
            error: wire_weaver_client::Error::Timeout,
        })
        .unwrap();
    assert!(state.routes.tagged().is_empty());
}
