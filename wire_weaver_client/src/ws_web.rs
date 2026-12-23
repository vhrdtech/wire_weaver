//! WebSocket [Transport] of a browser page (CLT-56): the page's own `WebSocket`, the same messages as `ws.rs`, one
//! [ww_link] message per binary WebSocket message, `[kind: u8][payload ..]`.
//!
//! The page's socket can't leave its thread and calls back, while the event loop's halves are futures. So one task
//! per connection owns the socket: [WsTx] and [WsRx] are the ends of two bounded queues to it. It holds the sending
//! back while the page has much unsent, and closes the socket when the sending half goes.
//!
//! A page learns little about a failure: the browser hides why a connection was refused, so that a page can't scan a
//! network. A device that serves one client at a time shows up as refused too.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use anyhow::bail;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, trace};
use wasm_bindgen::prelude::{Closure, JsCast, JsValue};
use web_sys::{BinaryType, CloseEvent, Event, MessageEvent, WebSocket};

use crate::config::{ConfigPiece, ValidatedConfig};
use crate::event_loop::DeviceHandle;
use crate::event_loop::command::Command;
use crate::event_loop::transport::{
    Candidate, Candidates, MessageRx, MessageTx, Opened, Race, Selected, Transport,
};
use crate::rt;

/// Messages received and not read yet. The page can't slow the device down, so past this the connection ends.
const RECEIVED_MESSAGES_MAX: usize = 16_384;
/// Messages the event loop hands over before it waits.
const UNSENT_MESSAGES_MAX: usize = 64;
/// Bytes the page holds unsent before it is given no more.
const UNSENT_BYTES_MAX: u32 = 256 * 1024;
/// The page doesn't say when it sent something: looked at this often while it holds [UNSENT_BYTES_MAX].
const UNSENT_POLL: Duration = Duration::from_millis(4);
/// The closing handshake is not waited for longer than this, the other end might be gone already.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// WebSocket close code: done, no error.
const CLOSE_NORMAL: u16 = 1000;

pub(crate) fn try_connect(
    c: &ValidatedConfig,
    cmd_rx: &mut Option<mpsc::Receiver<Command>>,
) -> Result<Selected, anyhow::Error> {
    let urls = c
        .pieces
        .iter()
        .rev()
        .find_map(|p| match p {
            ConfigPiece::WebSocketUrl { urls } => Some(urls.clone()),
            _ => None,
        })
        .unwrap_or_default();
    if urls.is_empty() {
        // a page has no discovery, nothing to list
        return Ok(Selected::NotFound { unmatched: vec![] });
    }
    let Some(cmd_rx) = cmd_rx.take() else {
        bail!("Internal error: cmd_rx is None");
    };
    let race = Race {
        transport: WsTransport,
        open_timeout: c.open_timeout(WsTransport.link_setup_timeout()),
    };
    rt::spawn(async move {
        debug!("ws worker started");
        crate::event_loop::core::worker(cmd_rx, race).await;
        debug!("ws worker exited");
    });
    let candidates = urls
        .iter()
        .map(|url| Candidate {
            address: url.clone(),
            location: device_info(url).location,
            handle: Box::new(url.clone()),
        })
        .collect();
    Ok(Selected::Device {
        info: Box::new(device_info(&urls.join(", "))),
        handle: Box::new(Candidates::new(candidates)),
        via_hub: false,
    })
}

fn device_info(url: &str) -> crate::DeviceInfo {
    crate::DeviceInfo {
        location: format!("ws {url}"),
        manufacturer: String::new(),
        product: String::new(),
        serials: vec![],
        user_label: String::new(),
        api: None,
        usb: None,
    }
}

#[derive(Clone)]
pub(crate) struct WsTransport;

impl Transport for WsTransport {
    fn link_setup_timeout(&self) -> Duration {
        crate::event_loop::transport::link_setup_timeout::WEB_SOCKET
    }

    type Tx = WsTx;
    type Rx = WsRx;

    async fn connect(
        &mut self,
        handle: DeviceHandle,
        mut tap: crate::tap::ClientTap,
        max_message_len: usize,
    ) -> Result<Opened<WsTx, WsRx>, String> {
        let url = handle
            .downcast::<String>()
            .map_err(|_| "expected WebSocket URL".to_string())?;
        let halves = open(&url, max_message_len)
            .await
            .map_err(|e| format!("{url}: {e}"))?;
        // one message per WebSocket message, no frames of its own
        ww_tap::Tap::session(
            &mut tap,
            &crate::tap::host_session(ww_tap::Medium::WebSocket, ww_tap::Framer::None, 0, &url),
        );
        Ok(halves)
    }
}

/// Opens `url` and waits until it is up. Dropping this closes it again.
async fn open(url: &str, max_message_len: usize) -> Result<Opened<WsTx, WsRx>, String> {
    let (tx, to_send) = mpsc::channel(UNSENT_MESSAGES_MAX);
    let (received_tx, received) = mpsc::channel(RECEIVED_MESSAGES_MAX);
    let (up_tx, up) = oneshot::channel();
    let (closed_tx, closed) = oneshot::channel();
    // + kind byte, messages above what the host advertised in LinkSetup are an error anyway
    let message_len_max = max_message_len + 1;
    let url = url.to_owned();
    rt::spawn(async move {
        run(&url, message_len_max, to_send, received_tx, up_tx).await;
        _ = closed_tx.send(());
    });
    match up.await {
        Ok(Ok(())) => Ok(Opened {
            tx: WsTx { tx, closed },
            rx: WsRx {
                received,
                message: Vec::new(),
            },
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("the WebSocket task is gone".into()),
    }
}

/// One connection, from opening the socket to closing it.
async fn run(
    url: &str,
    message_len_max: usize,
    to_send: mpsc::Receiver<Vec<u8>>,
    received: mpsc::Sender<Result<Vec<u8>, String>>,
    up: oneshot::Sender<Result<(), String>>,
) {
    let socket = match Socket::open(url, message_len_max, received, up) {
        Ok(socket) => socket,
        Err(up) => return up,
    };
    socket.send_all(to_send).await;
    // the halves are gone, or the socket is
    if socket.ws.ready_state() != WebSocket::CLOSED {
        _ = socket.ws.close_with_code(CLOSE_NORMAL);
        let closed = socket.shared.closed.notified();
        if rt::timeout(CLOSE_TIMEOUT, closed).await.is_err() {
            trace!("ws close timed out");
        }
    }
}

/// What the socket's callbacks tell the connection.
struct Shared {
    up: RefCell<Option<oneshot::Sender<Result<(), String>>>>,
    /// Gone once the socket closed, so that the reading half sees the end
    received: RefCell<Option<mpsc::Sender<Result<Vec<u8>, String>>>>,
    closed: tokio::sync::Notify,
}

impl Shared {
    fn opened(&self) {
        if let Some(up) = self.up.take() {
            _ = up.send(Ok(()));
        }
    }

    fn message(&self, data: Result<Vec<u8>, String>) {
        let mut received = self.received.borrow_mut();
        let Some(queue) = received.as_ref() else {
            return;
        };
        let failed = data.is_err();
        if queue.try_send(data).is_err() {
            // read too slowly, or not read any more; the reader takes what is queued, then sees the end
            tracing::warn!("{RECEIVED_MESSAGES_MAX} WebSocket messages wait unread, closing");
            *received = None;
        } else if failed {
            *received = None;
        }
        if received.is_none() {
            self.closed.notify_one();
        }
    }

    /// The socket closed, or never opened.
    fn end(&self, why: String) {
        if let Some(up) = self.up.take() {
            _ = up.send(Err(why));
        } else if let Some(received) = self.received.take() {
            _ = received.try_send(Err(why));
        }
        self.closed.notify_one();
    }
}

/// The page's socket with its callbacks, which are taken off it when it is dropped.
struct Socket {
    ws: WebSocket,
    shared: Rc<Shared>,
    _on_open: Closure<dyn FnMut(Event)>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_close: Closure<dyn FnMut(CloseEvent)>,
}

impl Socket {
    /// Starts opening `url`; `up` hears how that went. An address the page may not open is answered at once.
    fn open(
        url: &str,
        message_len_max: usize,
        received: mpsc::Sender<Result<Vec<u8>, String>>,
        up: oneshot::Sender<Result<(), String>>,
    ) -> Result<Self, ()> {
        let ws = match WebSocket::new(url) {
            Ok(ws) => ws,
            Err(e) => {
                _ = up.send(Err(format!(
                    "the browser refused the address: {}",
                    text(&e)
                )));
                return Err(());
            }
        };
        ws.set_binary_type(BinaryType::Arraybuffer);
        let shared = Rc::new(Shared {
            up: RefCell::new(Some(up)),
            received: RefCell::new(Some(received)),
            closed: tokio::sync::Notify::new(),
        });
        let on_open = {
            let shared = Rc::clone(&shared);
            Closure::<dyn FnMut(Event)>::new(move |_| shared.opened())
        };
        let on_message = {
            let shared = Rc::clone(&shared);
            Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
                shared.message(bytes(&e.data(), message_len_max));
            })
        };
        // an error is always followed by a close, which says more
        let on_close = {
            let shared = Rc::clone(&shared);
            Closure::<dyn FnMut(CloseEvent)>::new(move |e: CloseEvent| {
                shared.end(close_reason(e.code(), &e.reason()));
            })
        };
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        Ok(Socket {
            ws,
            shared,
            _on_open: on_open,
            _on_message: on_message,
            _on_close: on_close,
        })
    }

    /// Sends what comes, until the sending half is dropped or the socket ends.
    async fn send_all(&self, mut to_send: mpsc::Receiver<Vec<u8>>) {
        loop {
            let message = tokio::select! {
                message = to_send.recv() => message,
                () = self.shared.closed.notified() => return,
            };
            let Some(message) = message else { return };
            while self.ws.buffered_amount() > UNSENT_BYTES_MAX {
                if self.ws.ready_state() != WebSocket::OPEN {
                    return;
                }
                rt::sleep(UNSENT_POLL).await;
            }
            if let Err(e) = self.ws.send_with_u8_array(&message) {
                self.shared
                    .end(format!("WebSocket send failed: {}", text(&e)));
                return;
            }
        }
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.ws.set_onopen(None);
        self.ws.set_onmessage(None);
        self.ws.set_onclose(None);
        // does nothing on a closed one
        _ = self.ws.close();
    }
}

/// The bytes of a received message.
fn bytes(data: &JsValue, message_len_max: usize) -> Result<Vec<u8>, String> {
    let Some(buffer) = data.dyn_ref::<js_sys::ArrayBuffer>() else {
        return Err("unexpected WebSocket text message".into());
    };
    let len = usize::try_from(buffer.byte_length()).unwrap_or(usize::MAX);
    if len == 0 {
        return Err("empty WebSocket message, expected at least a kind byte".into());
    }
    if len > message_len_max {
        return Err(format!(
            "a WebSocket message of {len} bytes, more than the {message_len_max} asked for"
        ));
    }
    Ok(js_sys::Uint8Array::new(buffer).to_vec())
}

/// Why the socket closed, as far as the browser says.
fn close_reason(code: u16, reason: &str) -> String {
    match (code, reason) {
        // the browser's own code for a connection that ended without a closing handshake, or never came up
        (1006, _) => "the WebSocket was refused or its connection was lost".into(),
        (_, "") => format!("WebSocket closed by device: {code}"),
        _ => format!("WebSocket closed by device: {code} {reason}"),
    }
}

/// An exception's text.
fn text(e: &JsValue) -> String {
    e.dyn_ref::<js_sys::Error>()
        .map_or_else(|| format!("{e:?}"), |e| String::from(e.message()))
}

pub(crate) struct WsTx {
    tx: mpsc::Sender<Vec<u8>>,
    /// Told when the socket is closed
    closed: oneshot::Receiver<()>,
}

impl MessageTx for WsTx {
    async fn write_message(
        &mut self,
        kind: u8,
        _priority: wire_weaver::Priority,
        message: &[u8],
    ) -> Result<(), String> {
        let mut bytes = Vec::with_capacity(1 + message.len());
        bytes.push(kind);
        bytes.extend_from_slice(message);
        self.tx
            .send(bytes)
            .await
            .map_err(|_| "WebSocket closed".to_string())
    }

    /// The page sends by itself, as soon as it can.
    async fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn close(self) {
        // what is queued goes out first; a device with one place for a client is free for the next one after this
        drop(self.tx);
        _ = self.closed.await;
    }
}

pub(crate) struct WsRx {
    received: mpsc::Receiver<Result<Vec<u8>, String>>,
    /// Last received message, returned borrowed
    message: Vec<u8>,
}

impl MessageRx for WsRx {
    async fn read_message(&mut self) -> Result<(u8, &[u8]), String> {
        // cancel-safe: a message stays in the queue until this returns
        self.message = match self.received.recv().await {
            Some(message) => message?,
            None => return Err("WebSocket closed".into()),
        };
        match self.message.split_first() {
            Some((kind, message)) => Ok((*kind, message)),
            None => Err("empty WebSocket message".into()),
        }
    }
}
