//! WebSocket [Transport]: one [ww_link] message per binary WebSocket message, `[kind: u8][payload ..]`. The hello is
//! frozen in that form (`ww_link::hello::ws`, EVO-23): WebSocket frames the stream, there is no framer to go around.
//!
//! WebSocket has its own framing and runs over a reliable stream, so [ww_framer] is not used: messages are never
//! split, and there is nothing to re-synchronize on. Messages are buffered until [MessageTx::flush], so the ones
//! accumulated by the event loop go out in as few TCP segments as possible.
//!
//! Link setup, version checks, pings and timeouts are the same as over USB or RTT, see [ww_link].

use std::time::Duration;

use anyhow::bail;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tracing::{debug, trace};

use crate::config::{ConfigPiece, ValidatedConfig};
use crate::event_loop::DeviceHandle;
use crate::event_loop::command::Command;
use crate::event_loop::transport::{
    Candidate, Candidates, MessageRx, MessageTx, Opened, Race, Selected, Transport,
};

/// Closing handshake is not waited for longer than this, the other end might be gone already.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// The stream a WebSocket runs over: TCP here, an in-memory pipe for [in_process::ws_device](crate::in_process::ws_device)
type TcpWs = MaybeTlsStream<TcpStream>;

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
        // no discovery yet, nothing to list
        return Ok(Selected::NotFound { unmatched: vec![] });
    }
    let Some(cmd_rx) = cmd_rx.take() else {
        bail!("Internal error: cmd_rx is None");
    };
    // every URL opens at once, the first to answer goes on to link setup (CLT-80): an address that doesn't answer
    // (a host gone from the LAN) would otherwise hold the others for the OS's TCP connect timeout, minutes
    let race = Race {
        transport: WsTransport,
        open_timeout: c.open_timeout(WsTransport.link_setup_timeout()),
    };
    tokio::spawn(async move {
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
    fn link_setup_timeout(&self) -> std::time::Duration {
        crate::event_loop::transport::link_setup_timeout::WEB_SOCKET
    }

    type Tx = WsTx;
    type Rx = WsRx;

    async fn connect(
        &mut self,
        handle: DeviceHandle,
        tap: crate::tap::ClientTap,
        max_message_len: usize,
    ) -> Result<Opened<WsTx, WsRx>, String> {
        let url = handle
            .downcast::<String>()
            .map_err(|_| "expected WebSocket URL".to_string())?;
        // a race of the config's URLs limits how long this may take (CLT-80)
        let (ws, _response) = connect(&url, max_message_len)
            .await
            .map_err(|e| format!("{url}: {e}"))?;
        // one message per WebSocket message, no frames of its own
        let mut tap = tap;
        ww_tap::Tap::session(
            &mut tap,
            &crate::tap::host_session(ww_tap::Medium::WebSocket, ww_tap::Framer::None, 0, &url),
        );
        Ok(halves(ws))
    }
}

fn config(max_message_len: usize) -> WebSocketConfig {
    // + kind byte, messages above what the host advertised in LinkSetup are an error anyway
    let max = max_message_len + 1;
    WebSocketConfig::default()
        .max_message_size(Some(max))
        .max_frame_size(Some(max))
}

fn halves<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    ws: WebSocketStream<S>,
) -> Opened<WsTx<S>, WsRx<S>> {
    let (tx, rx) = ws.split();
    Opened {
        tx: WsTx(tx),
        rx: WsRx {
            rx,
            message: Bytes::new(),
        },
    }
}

/// The client handshake over `stream`, for a WebSocket that doesn't run over TCP (`in_process::ws_device`).
#[cfg(feature = "in_process")]
pub(crate) async fn handshake<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    url: &str,
    stream: S,
    max_message_len: usize,
) -> Result<Opened<WsTx<S>, WsRx<S>>, String> {
    let (ws, _response) =
        tokio_tungstenite::client_async_with_config(url, stream, Some(config(max_message_len)))
            .await
            .map_err(|e| format!("{url}: {e}"))?;
    Ok(halves(ws))
}

async fn connect(
    url: &str,
    max_message_len: usize,
) -> Result<
    (
        WebSocketStream<TcpWs>,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    // disable_nagle = true sets TCP_NODELAY. tungstenite keeps frames in its own write buffer until flush (or
    // write_buffer_size, 128 KiB), then writes them in one go, so batching is already done. With Nagle on, the
    // kernel would also hold back each flush while an earlier segment is unacknowledged, adding up to a
    // delayed-ACK timeout (~40 ms) of latency to requests.
    tokio_tungstenite::connect_async_with_config(url, Some(config(max_message_len)), true).await
}

pub(crate) struct WsTx<S = TcpWs>(SplitSink<WebSocketStream<S>, Message>);

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> MessageTx for WsTx<S> {
    async fn write_message(
        &mut self,
        kind: u8,
        _priority: wire_weaver::Priority,
        message: &[u8],
    ) -> Result<(), String> {
        let mut bytes = Vec::with_capacity(1 + message.len());
        bytes.push(kind);
        bytes.extend_from_slice(message);
        // feed: buffered, written out on flush (or when the write buffer is full)
        self.0
            .feed(Message::Binary(bytes.into()))
            .await
            .map_err(|e| e.to_string())
    }

    async fn flush(&mut self) -> Result<(), String> {
        self.0.flush().await.map_err(|e| e.to_string())
    }

    async fn close(mut self) {
        // sends Close and flushes, the reply is read (and dropped) by the rx half if it is still running
        match tokio::time::timeout(CLOSE_TIMEOUT, self.0.close()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => trace!("ws close: {e}"),
            Err(_) => trace!("ws close timed out"),
        }
    }
}

pub(crate) struct WsRx<S = TcpWs> {
    rx: SplitStream<WebSocketStream<S>>,
    /// Last received message, returned borrowed
    message: Bytes,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> MessageRx for WsRx<S> {
    async fn read_message(&mut self) -> Result<(u8, &[u8]), String> {
        loop {
            // cancel-safe: a partially received message is kept in the WebSocketStream, not in the future
            let message = match self.rx.next().await {
                Some(Ok(message)) => message,
                Some(Err(e)) => return Err(e.to_string()),
                None => return Err("WebSocket closed".into()),
            };
            match message {
                Message::Binary(bytes) => {
                    if bytes.is_empty() {
                        return Err("empty WebSocket message, expected at least a kind byte".into());
                    }
                    self.message = bytes;
                    return Ok((self.message[0], &self.message[1..]));
                }
                Message::Close(frame) => {
                    return Err(match frame {
                        Some(f) => format!("WebSocket closed by device: {} {}", f.code, f.reason),
                        None => "WebSocket closed by device".into(),
                    });
                }
                // replied to by tungstenite itself
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Text(text) => {
                    return Err(format!("unexpected WebSocket text message: {text}"));
                }
                Message::Frame(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! Host event loop against [ww_device::Server] with its WebSocket medium, over a real WebSocket on localhost.
    use super::*;
    use crate::event_loop::device_e2e_tests::{DEV_MAX_MESSAGE, serve, talk};
    use tokio::net::TcpListener;
    use ww_device::LinkEvent;
    use ww_device::ws::{IoSocket, WS_OVERHEAD, WsConnection, WsRx as DevRx, WsTx as DevTx};

    /// Tests send `()` as a handle
    struct To(String);

    impl Transport for To {
        fn link_setup_timeout(&self) -> std::time::Duration {
            crate::event_loop::transport::link_setup_timeout::IN_PROCESS
        }

        type Tx = WsTx;
        type Rx = WsRx;
        async fn connect(
            &mut self,
            _: DeviceHandle,
            tap: crate::tap::ClientTap,
            max_message_len: usize,
        ) -> Result<Opened<WsTx, WsRx>, String> {
            WsTransport
                .connect(Box::new(self.0.clone()), tap, max_message_len)
                .await
        }
    }

    // Device side: ww_device's WebSocket medium on a tokio listener

    /// The connections of `listener`, with Nagle off as a device's.
    fn incoming(
        listener: TcpListener,
    ) -> impl futures_util::Stream<Item = tokio_util::compat::Compat<TcpStream>> + Unpin {
        use tokio_util::compat::TokioAsyncReadCompatExt;
        Box::pin(futures_util::stream::unfold(
            listener,
            |listener| async move {
                let (stream, _) = listener.accept().await.ok()?;
                stream.set_nodelay(true).ok()?;
                Some((stream.compat(), listener))
            },
        ))
    }

    async fn start_ws() -> (
        mpsc::Sender<Command>,
        mpsc::UnboundedReceiver<LinkEvent>,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ww", listener.local_addr().unwrap());
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        // the medium is not Send (NoopRawMutex, as on embassy), run it on the test's LocalSet
        let dev = tokio::task::spawn_local(async move {
            let conn = WsConnection::new(IoSocket::new(incoming(listener)));
            let mut tx_buf = [0u8; DEV_MAX_MESSAGE + WS_OVERHEAD];
            let mut rx_buf = [0u8; DEV_MAX_MESSAGE + WS_OVERHEAD];
            let tx = DevTx::new(&conn, &mut tx_buf);
            let rx = DevRx::new(&conn, &mut rx_buf);
            serve(tx, rx, events_tx).await
        });
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(64);
        let host = tokio::spawn(crate::event_loop::core::worker(cmd_rx, To(url)));
        (cmd_tx, events_rx, dev, host)
    }

    #[tokio::test]
    async fn host_and_device_talk_over_ws() {
        tokio::task::LocalSet::new()
            .run_until(async { talk(start_ws().await).await })
            .await
    }

    #[tokio::test]
    async fn connection_refused_fails_connect() {
        // bound and dropped: nothing listens there
        let addr = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let mut transport = WsTransport;
        let r = transport
            .connect(
                Box::new(format!("ws://{addr}/ww")),
                crate::tap::ClientTap::default(),
                crate::DEFAULT_MAX_MESSAGE_LEN,
            )
            .await;
        let Err(e) = r else {
            panic!("connected to nothing")
        };
        assert!(e.contains(&addr.to_string()), "{e}");
    }
}
