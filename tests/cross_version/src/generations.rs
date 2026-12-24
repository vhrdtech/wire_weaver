//! CLT-122: a device whose hello names another generation of a layer is refused with the typed error, not with its
//! text in a `ConnectFailed`, so a program can say which side to update.

use wire_weaver_client::in_process::{self, DeviceRx, DeviceTx};
use wire_weaver_client::{ClientConfig, DynClient, Error};
use ww_device::{MessageRx, MessageTx, Priority};
use ww_link::{Generations, Hello, Kind, Role};

const MAX_MESSAGE_LEN: usize = 256;

/// Answers every host's hello with `generations`, as firmware of another release does.
async fn answer_hellos(mut tx: DeviceTx, mut rx: DeviceRx, generations: Generations) {
    loop {
        rx.wait_connected().await;
        while rx.wait_message().await.is_ok() {
            let hello = rx
                .message()
                .filter(|(_, kind, _)| *kind == Kind::Hello as u8)
                .and_then(|(_, _, payload)| Hello::from_bytes(payload).ok());
            rx.consume();
            let Some(host) = hello else { continue };
            let answer = Hello {
                role: Role::Device,
                generations,
                token: host.token,
            };
            // the host may be gone already
            let _ = tx
                .write_message(Kind::Hello as u8, Priority::NORMAL, &answer.to_bytes())
                .await;
        }
    }
}

async fn refusal(path: &str, generations: Generations) -> Error {
    let (tx, rx) = in_process::device(path, MAX_MESSAGE_LEN);
    let device = tokio::spawn(answer_hellos(tx, rx, generations));
    let refused = DynClient::from_config(
        ClientConfig::default()
            .in_process_path(path.into())
            .resolver(tests_common::resolver()),
    )
    .connect()
    .await
    .err()
    .expect("a device of another generation is refused");
    device.abort();
    refused.downcast().expect("the client's own error")
}

#[tokio::test(start_paused = true)]
async fn a_device_of_another_link_generation_is_refused_typed() {
    let ours = Generations::this_build(ww_client_server::GENERATION);
    for theirs in [ours.link - 1, ours.link + 1] {
        let e = refusal(
            &format!("cross_version/link_{theirs}"),
            Generations {
                link: theirs,
                ..ours
            },
        )
        .await;
        assert!(e.is_incompatible(), "{e:?}");
        assert!(
            matches!(e, Error::IncompatibleGeneration { layer: "link", device, host }
                if device == theirs && host == ours.link),
            "{e:?}"
        );
    }
}
