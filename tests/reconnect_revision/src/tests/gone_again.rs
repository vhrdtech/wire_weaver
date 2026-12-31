//! The link goes again while a reconnect is under way (CLT-23): what has a reopen on its way waits for the next one,
//! and ends when no reconnect comes any more.

use super::*;
use crate::designs::{is_back, is_gone, unknowing, until};
use std::sync::Arc;
use tests_common::TestDevice;
use tokio::sync::Notify;
use wire_weaver_client::{ConnectionState, StreamError};
use ww_client_server::{Request, RequestKind};

/// The device of `rev` once more, with the streams' session it had: it came back without a reboot.
fn start_again(path: &str, rev: Rev) -> TestDevice {
    match rev {
        Rev::Base => tests_common::start_device_async_ws(
            path,
            base::Server::new(1),
            FullVersion::new("reconnect_revision_api", Version::new(0, 1, 0)),
            reconnect_revision_api::REVISION_WIRE_VERSION,
            tests_common::api!(base::api_impl),
        ),
        rev => start(path, rev),
    }
}

/// The device never answers the open of a stream; tells when one came.
fn ignore_opens(device: &TestDevice) -> Arc<Notify> {
    let came = Arc::new(Notify::new());
    let tell = came.clone();
    device.filter_requests(move |bytes| {
        let request = Request::from_ww_bytes(bytes).expect("a request");
        let is_open = matches!(request.kind, RequestKind::StreamOpen { .. });
        if is_open {
            tell.notify_one();
        }
        is_open
    });
    came
}

/// The device went and came back, and the reopen of the first stream is on its way.
async fn reopening(
    path: &str,
    device: TestDevice,
    events: &mut broadcast::Receiver<ConnectionEvent>,
) -> TestDevice {
    drop(device);
    is_gone(events).await;
    let device = start_again(path, Rev::Base);
    ignore_opens(&device).notified().await;
    device
}

/// Ends without another item.
async fn ends<T: DeserializeShrinkWrapOwned + std::fmt::Debug>(stream: &mut PositionedStream<T>) {
    let end = next_item(stream).await;
    assert!(matches!(end, Err(StreamError::Closed)), "{end:?}");
}

/// The reopen is on its way as the link goes again: every stream and the observer go on after the next reconnect.
#[tokio::test(start_paused = true)]
async fn a_reopen_waits_for_the_next_reconnect() {
    run(async {
        const PATH: &str = "reconnect_revision/reopen_waits";
        let device = start(PATH, Rev::Base);
        let (client, mut events) = keep_trying(PATH).await;
        let mut open = Open::new(&client).await;
        let device = reopening(PATH, device, &mut events).await;
        drop(device);

        let _device = start_again(PATH, Rev::Base);
        is_back(&mut events).await;
        open.delivers(&client).await;
    })
    .await
}

/// A disconnect asked for while the reopen is on its way ends the streams.
#[tokio::test(start_paused = true)]
async fn a_disconnect_ends_what_reopens() {
    run(async {
        const PATH: &str = "reconnect_revision/reopen_disconnect";
        let device = start(PATH, Rev::Base);
        let (client, mut events) = keep_trying(PATH).await;
        let mut open = Open::new(&client).await;
        let _device = reopening(PATH, device, &mut events).await;
        client.cmd.disconnect().asynch().await.expect("disconnect");
        ends(&mut open.kept).await;
        ends(&mut open.readings).await;
        let state = client.cmd.connection_state().expect("keeps trying");
        let state = state.borrow().clone();
        assert!(matches!(state, ConnectionState::Disconnected), "{state:?}");
    })
    .await
}

/// The device doesn't come back after that: the streams end as the client gives up.
#[tokio::test(start_paused = true)]
async fn giving_up_ends_what_reopened() {
    run(async {
        const PATH: &str = "reconnect_revision/reopen_gives_up";
        let device = start(PATH, Rev::Base);
        let client = Client::config(|c| {
            c.in_process_path(PATH.to_owned())
                .resolver(tests_common::resolver())
                .keep_trying(KeepTrying {
                    give_up: Some(Duration::from_secs(2)),
                    ..KeepTrying::default()
                })
        })
        .connect_keep_trying()
        .expect("the handle is made at once");
        let mut events = client.cmd.connection_events();
        until(&mut events, |e| {
            matches!(e, ConnectionEvent::Connected { .. })
        })
        .await;
        let mut open = Open::new(&client).await;
        let device = reopening(PATH, device, &mut events).await;
        drop(device);
        until(&mut events, |e| matches!(e, ConnectionEvent::GaveUp { .. })).await;
        ends(&mut open.kept).await;
        ends(&mut open.readings).await;
    })
    .await
}

/// The link goes while the client asks for the device's new API: it asks again after the next reconnect, and every
/// stream goes on.
#[tokio::test(start_paused = true)]
async fn learning_waits_for_the_next_reconnect() {
    run(async {
        const PATH: &str = "reconnect_revision/learning_waits";
        let device = start(PATH, Rev::Base);
        let client = Client::config(|c| {
            c.in_process_path(PATH.to_owned())
                .resolver(unknowing("learning_waits"))
                .keep_trying(KeepTrying::default())
        })
        .connect_keep_trying()
        .expect("the handle is made at once");
        let mut events = client.cmd.connection_events();
        until(&mut events, |e| {
            matches!(e, ConnectionEvent::Connected { .. })
        })
        .await;
        let mut open = Open::new(&client).await;
        drop(device);
        is_gone(&mut events).await;

        let device = start_again(PATH, Rev::Added);
        device.hold_requests(true);
        device.request_held().await;
        drop(device);
        let _device = start_again(PATH, Rev::Added);
        is_back(&mut events).await;
        assert!(client.cmd.device_introspect().is_some(), "asked again");
        open.delivers(&client).await;
    })
    .await
}
