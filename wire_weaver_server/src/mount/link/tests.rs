use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};

use super::*;

/// A backend's stream that hands out `0` once and then says nothing more.
struct Halfway(Vec<u8>);

impl AsyncRead for Halfway {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        if self.0.is_empty() {
            return Poll::Pending;
        }
        let bytes = std::mem::take(&mut self.0);
        buf[..bytes.len()].copy_from_slice(&bytes);
        Poll::Ready(Ok(bytes.len()))
    }
}

impl AsyncWrite for Halfway {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct Opener;

impl Connect for Opener {
    type Stream = Halfway;
    type Opening = std::future::Ready<io::Result<Halfway>>;

    fn connect(&self) -> Self::Opening {
        std::future::ready(Ok(Halfway(Vec::new())))
    }
}

/// Bytes of an answer still coming in put the peer timeout off, and only once: silence after them ends the link.
#[test]
fn bytes_of_an_answer_put_the_peer_timeout_off() {
    let t0 = Instant::from_millis(100);
    let params = LinkParams {
        target: Target::Device(String::new()),
        message_len_max: 4096,
        model_wire: None,
        api: None,
    };
    let mut link = BackendLink::open(&Opener, params, t0);
    // the first 7 bytes of a message of 1000
    let (r, w) = Halfway(vec![0xE8, 3, 0, 0, 1, 2, 3]).split();
    link.io = Io::Framed {
        reader: MessageReader::new(r, 4096),
        writer: MessageWriter::new(w),
        dirty: false,
    };
    link.phase = Phase::Up;
    let mut cx = Context::from_waker(Waker::noop());
    assert!(
        pin!(link.ready()).poll(&mut cx).is_pending(),
        "the message is not complete"
    );
    let t1 = t0 + PEER_TIMEOUT / 2;
    assert!(link.next_event(t1).is_none(), "nothing to say yet");
    assert!(
        link.next_event(t0 + PEER_TIMEOUT).is_none(),
        "the backend sent bytes since"
    );
    assert!(matches!(
        link.next_event(t1 + PEER_TIMEOUT),
        Some(LinkEvent::Down(LinkDown::PeerTimeout))
    ));
}
