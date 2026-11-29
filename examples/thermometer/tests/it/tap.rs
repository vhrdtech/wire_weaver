//! A tap that writes what crosses the link as text: the book's chapter on capturing traffic shows what it records for
//! one read of `gain`.

use std::sync::{Arc, Mutex};

use thermometer::{SimBoard, Thermometer};
use tokio::sync::oneshot;
use wire_weaver_client::in_process;
use wire_weaver_client::tap::{Dir, LinkEvent, Session, Tap, TapSource};

// --8<-- [start:tap]
/// Writes a line per record into a shared text.
struct PrintTap {
    out: Arc<Mutex<String>>,
}

impl PrintTap {
    fn line(&self, line: String) {
        let mut out = self.out.lock().expect("no writer panicked");
        out.push_str(&line);
        out.push('\n');
    }
}

impl Tap for PrintTap {
    fn session(&mut self, s: &Session<'_>) {
        self.line(format!(
            "session: {:?} {:?}, peer {}",
            s.medium, s.framer, s.peer
        ));
    }

    fn frame(&mut self, dir: Dir, bytes: &[u8]) {
        self.line(format!("{dir:?} frame, {} bytes", bytes.len()));
    }

    fn message(&mut self, dir: Dir, kind: u8, bytes: &[u8]) {
        let kind =
            ww_link::Kind::from_repr(kind).map_or_else(|| kind.to_string(), |k| format!("{k:?}"));
        self.line(format!("{dir:?} {kind}, {} bytes", bytes.len()));
    }

    fn link_event(&mut self, event: &LinkEvent<'_>) {
        self.line(format!("event: {event:?}"));
    }
}

/// A [TapSource] that makes a [PrintTap] for each link the client opens.
fn print_tap(out: &Arc<Mutex<String>>) -> TapSource {
    let out = out.clone();
    TapSource::new(move || Box::new(PrintTap { out: out.clone() }))
}
// --8<-- [end:tap]

/// The records of one session: link setup, one read of `gain`, the disconnect.
#[tokio::test(start_paused = true)]
async fn book_output_tap() {
    let path = "thermometer/book_tap";
    let out = Arc::new(Mutex::new(String::new()));
    let local = tokio::task::LocalSet::new();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let incoming = in_process::ws_device(path);
    let device = local.spawn_local(thermometer::simulated(
        SimBoard::default(),
        incoming,
        async {
            _ = stop_rx.await;
        },
    ));
    local
        .run_until(async {
            // --8<-- [start:config]
            let host = Thermometer::config(|c| {
                c.in_process_path(path.to_owned())
                    .no_ww_usb()
                    .tap(print_tap(&out))
                    // --8<-- [end:config]
                    // The link setup then holds the same bytes on every PC: without it, it carries this PC's host
                    // and user names, the process id and a random instance id.
                    .no_client_meta()
                // --8<-- [start:config_rest]
            })
            .connect()
            .await
            .expect("connects");
            // --8<-- [end:config_rest]
            host.read_gain().read().await.expect("reads");
            host.disconnect().asynch().await.expect("disconnects");
            _ = stop_tx.send(());
            device.await.expect("the device runs to its stop");
        })
        .await;
    let text = out.lock().expect("no writer panicked").clone();
    book_outputs::check("thermometer/tap.txt", &text);
}
