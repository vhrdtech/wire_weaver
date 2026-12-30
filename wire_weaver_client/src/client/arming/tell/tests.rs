use super::*;

fn target() -> TellTarget {
    let level = ww_client_server::resource_path([4, 1]);
    TellTarget::new(
        HubLink::Kept(Weak::new()),
        &level,
        UNib32(2),
        "bench".into(),
    )
}

/// A hub from before `Hub::armed` answers that it has no such item: the program goes on, with one warning.
#[test]
fn an_older_hub_is_warned_about_once() {
    let mut target = target();
    let older = || {
        Err(CallError::Unimplemented {
            resource: "armed.tell".into(),
        })
    };
    let warning = target.warning(older()).expect("a warning");
    assert!(warning.contains("/4/1"), "{warning}");
    assert!(warning.contains("older"), "{warning}");
    assert_eq!(target.warning(older()), None);
}

#[test]
fn a_hub_that_helps_is_no_warning() {
    assert_eq!(target().warning(Ok(())), None);
}

/// Without a connection to a hub nothing is told, and the program isn't kept waiting.
#[tokio::test]
async fn a_link_that_is_gone_keeps_nobody_waiting() {
    let starting = target().start();
    let Command::Run(run) = starting.start else {
        panic!("it runs on the event loop");
    };
    run();
    starting.told.await.expect_err("nothing was told");
}

/// A hub answers a path it doesn't have as any device does.
#[test]
fn no_such_path_is_an_older_hub() {
    let missing = |kind| {
        let e = ww_client_server::Error::new(1, kind).make_owned();
        CallError::Client(Error::RemoteError(e.expect("it has no typed value")))
    };
    assert!(is_older(&missing(ww_client_server::ErrorKind::BadPath)));
    assert!(!is_older(&CallError::Device(TellError::NotConnected)));
}
