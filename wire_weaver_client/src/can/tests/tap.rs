//! The frames of a CAN connection on the link tap (TR-36).

use ww_can_sim::{BitRate, Bus, BusConfig, NodeConfig};
use ww_link::{CanFdFraming, CanForm, CanFraming};
use ww_tap::{Framer, LinkEvent, Medium, Session, split_can_frame};

use super::*;
use crate::tap::TapSource;

/// What a tap was told of a link.
#[derive(Default)]
struct Records {
    session: Option<(Medium, Framer, u32, String)>,
    tx: Vec<Vec<u8>>,
    rx: Vec<Vec<u8>>,
}

#[derive(Clone, Default)]
struct RecordTap(Arc<Mutex<Records>>);

impl Tap for RecordTap {
    fn session(&mut self, session: &Session<'_>) {
        self.0.lock().unwrap().session = Some((
            session.medium,
            session.framer,
            session.frame_size.0,
            session.peer.to_owned(),
        ));
    }

    fn frame(&mut self, dir: Dir, bytes: &[u8]) {
        let mut records = self.0.lock().unwrap();
        assert!(records.session.is_some(), "the session comes first");
        match dir {
            Dir::Tx => records.tx.push(bytes.to_vec()),
            Dir::Rx => records.rx.push(bytes.to_vec()),
        }
    }

    fn message(&mut self, _dir: Dir, _kind: u8, _bytes: &[u8]) {}

    fn link_event(&mut self, _event: &LinkEvent<'_>) {}
}

/// A program on a bus as node `own`.
fn attach(name: &str, bus: &Bus, own: u8, format: CanFormat) -> CanBus {
    let node = bus.attach(NodeConfig::default());
    let interface = SimInterface::new(node, format != CanFormat::Classic);
    let config = CanBusConfig::new().own(node_id(own)).format(format);
    CanBus::attach(name, interface, config).unwrap()
}

/// Connects through `bus` to `node`, with what the tap records.
async fn try_open(bus: &CanBus, node: u8) -> (Result<Opened<CanTx, CanRx>, String>, RecordTap) {
    let log = RecordTap::default();
    let source = {
        let log = log.clone();
        TapSource::new(move || Box::new(log.clone()))
    };
    let handle = Box::new(NodeHandle {
        bus: bus.clone(),
        node: node_id(node),
    });
    let opened = CanTransport
        .connect(handle, ClientTap::new(Some(&source)), DEV_MAX_MESSAGE)
        .await;
    (opened, log)
}

/// `bus`'s connection to `node`, and what its tap records.
async fn open(bus: &CanBus, node: u8) -> (CanTx, CanRx, RecordTap) {
    let (opened, log) = try_open(bus, node).await;
    let Ok(Opened { tx, rx }) = opened else {
        panic!("the bus is open and the node free")
    };
    (tx, rx, log)
}

/// Both ends of a link record the same frames, and the records alone give the messages back.
async fn a_connection_records_its_frames<F: CanForm>(
    name: &str,
    sim: BusConfig,
    format: CanFormat,
) {
    let bus = Bus::new(sim);
    let fd = format != CanFormat::Classic;
    let (one, two, other) = (
        attach(&format!("{name}:1"), &bus, 1, format),
        attach(&format!("{name}:2"), &bus, 2, format),
        attach(&format!("{name}:3"), &bus, 3, format),
    );
    let (mut one_tx, mut one_rx, one_log) = open(&one, 2).await;
    let (mut two_tx, mut two_rx, two_log) = open(&two, 1).await;
    // a node that `one` isn't connected to
    let (mut other_tx, _other_rx, other_log) = open(&other, 1).await;

    // what a device sends: both ends are clients, which take nothing else
    let kind = Kind::Data2 as u8;
    let request: Vec<u8> = (0..200).collect();
    let reply = [7u8; 3];
    let priority = Priority::NORMAL;
    other_tx
        .write_message(kind, priority, &[1, 2])
        .await
        .unwrap();
    one_tx
        .write_message(kind, priority, &request)
        .await
        .unwrap();
    assert_eq!(two_rx.read_message().await.unwrap(), (kind, &request[..]));
    two_tx.write_message(kind, priority, &reply).await.unwrap();
    assert_eq!(one_rx.read_message().await.unwrap(), (kind, &reply[..]));

    let one = one_log.0.lock().unwrap();
    let two = two_log.0.lock().unwrap();
    let frame_size = u32::try_from(ww_tap::CAN_ID_LEN + F::FRAME_LEN).unwrap();
    let peer = format!("can:{name}:1:2");
    assert_eq!(
        one.session,
        Some((Medium::Can, Framer::Can { fd }, frame_size, peer))
    );
    assert!(one.tx.len() > 1, "the request is split");
    assert_eq!(one.tx, two.rx);
    assert_eq!(one.rx, two.tx);
    assert_eq!(one.rx.len(), 1, "the other node's frame is not the link's");
    assert_eq!(other_log.0.lock().unwrap().tx.len(), 1);

    let mut receiver = CanReceiver::<SOURCES, PRIORITY_LEVELS, F>::new(node_id(2));
    let mut assembly = Assembly::new(format, DEV_MAX_MESSAGE);
    let mut messages = Vec::new();
    for bytes in &one.tx {
        let (id, data) = split_can_frame(bytes).unwrap();
        let frame = CanFrame::with_format(id, true, format, data).unwrap();
        let delivery = receiver
            .receive(id, true, data.len(), Heard::Unknown)
            .unwrap();
        assert_eq!(delivery.sender.source.get(), 1);
        assembly.take(delivery, &frame, |kind, message| {
            messages.push((kind, message.to_vec()));
        });
    }
    assert_eq!(messages, [(kind, request)]);
}

#[tokio::test(start_paused = true)]
async fn a_connection_records_its_frames_on_classic_can() {
    let sim = BusConfig::classic(BitRate::M1);
    a_connection_records_its_frames::<CanFraming>("tap", sim, CanFormat::Classic).await;
}

#[tokio::test(start_paused = true)]
async fn a_connection_records_its_frames_on_can_fd() {
    let sim = BusConfig::fd(BitRate::M1, BitRate::M5);
    let format = CanFormat::Fd { rate_switch: true };
    a_connection_records_its_frames::<CanFdFraming>("tap_fd", sim, format).await;
}

#[tokio::test(start_paused = true)]
async fn a_refused_connection_records_no_session() {
    let sim = Bus::new(BusConfig::classic(BitRate::M1));
    let bus = attach("tap-refused", &sim, 1, CanFormat::Classic);
    let refused = async |node| {
        let (opened, log) = try_open(&bus, node).await;
        assert!(log.0.lock().unwrap().session.is_none(), "node {node}");
        opened.err().expect("refused")
    };
    let (_tx, _rx, log) = open(&bus, 2).await;
    assert!(log.0.lock().unwrap().session.is_some());
    assert!(refused(2).await.contains("connected to already"));
    assert!(refused(1).await.contains("the host itself"));
    bus.close().await.unwrap();
    assert!(refused(3).await.contains("closed by the host"));
}
