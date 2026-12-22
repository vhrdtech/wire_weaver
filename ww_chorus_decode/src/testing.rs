//! What a sender puts on the bus, for the tests.

use ww_link::can::{CanFdFraming, CanForm, CanFraming, CanId, CanNodeId, CanTransmitter};
use ww_link::{FramingTx, Priority};

/// The node id of a host.
pub(crate) const HOST: u8 = 0x30;

/// One frame.
#[derive(Clone, Debug)]
pub(crate) struct Sent {
    pub(crate) id: CanId,
    pub(crate) data: Vec<u8>,
}

/// The frames of one sender.
pub(crate) struct Frames {
    classic: CanTransmitter<CanFraming>,
    fd: Option<CanTransmitter<CanFdFraming>>,
}

impl Frames {
    pub(crate) fn new(source: u8, fd: bool) -> Self {
        let source = CanNodeId::new(source).expect("a node id");
        Self {
            classic: CanTransmitter::new(source),
            fd: fd.then(|| CanTransmitter::new(source)),
        }
    }

    /// The frames of one message.
    pub(crate) fn message(&mut self, to: u8, kind: u8, message: &[u8]) -> Vec<Sent> {
        match &mut self.fd {
            Some(fd) => send::<CanFdFraming, 64>(fd, to, kind, message),
            None => send::<CanFraming, 8>(&mut self.classic, to, kind, message),
        }
    }
}

fn send<F: CanForm, const LEN: usize>(
    ids: &mut CanTransmitter<F>,
    to: u8,
    kind: u8,
    message: &[u8],
) -> Vec<Sent> {
    let mut buf = [0; LEN];
    let mut tx = FramingTx::<F>::new(&mut buf);
    let mut frames = Vec::new();
    let mut done = false;
    while !done {
        done = tx.write(kind, message).expect("the message is short");
        if let Some((len, bits)) = tx.flush_frame() {
            let data = tx.buf()[..len].to_vec();
            let id = ids.next_id(to, F::id_head(&data, bits), Priority::URGENT);
            frames.push(Sent { id, data });
        }
    }
    frames
}
