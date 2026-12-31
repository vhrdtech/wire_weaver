//! Both halves of a link, joined as a caller joins them, and the device's messages.

use ww_client_core::{LinkRx, LinkTx, Received, Refused, SetupTimeout, Timed, Transmit, same_line};
use ww_client_server::ww_si::Micros;
use ww_link::payload::DeviceBrief;
use ww_link::{DeviceInfo, FullVersion, Kind, Message, Role, WireVersion};
use ww_version::{ApiHashPair, Version};

/// Milliseconds, as the time of the tests counts them.
pub const MS: u32 = 1000;
pub const TOKEN: u64 = 0x1122_3344_5566_7788;
pub const SETUP_TIMEOUT: u32 = 1000 * MS;
/// The device's accumulation window.
pub const WINDOW: u32 = 500;

pub struct Pair {
    pub now: u64,
    pub tx: LinkTx<u64>,
    pub rx: LinkRx<u64>,
}

impl Pair {
    pub fn new() -> Self {
        Self {
            now: 5_000_000,
            tx: LinkTx::new(),
            rx: LinkRx::new(),
        }
    }

    /// A link the device has set up.
    pub fn connected() -> Self {
        let mut pair = Self::new();
        pair.start();
        pair.sent();
        pair.receive(&hello());
        pair.receive(&device_info());
        pair.sent();
        pair.receive(&Message::LinkReady { token: TOKEN });
        assert!(pair.rx.is_up());
        assert_eq!(pair.sent(), []);
        pair
    }

    pub fn start(&mut self) {
        self.rx.start(self.now, TOKEN);
        self.tx.start(self.now, TOKEN, SETUP_TIMEOUT);
    }

    pub fn wait(&mut self, micros: u32) {
        self.now += u64::from(micros);
    }

    /// What the sending half wants written.
    pub fn sent(&mut self) -> Vec<Transmit> {
        std::iter::from_fn(|| self.tx.poll_transmit()).collect()
    }

    pub fn timeout(&mut self) -> Result<Timed<u32>, SetupTimeout> {
        self.tx.handle_timeout(self.now)
    }

    /// How long until the sending half wants to be called.
    pub fn next_timeout_in(&self) -> Option<u32> {
        let at = self.tx.poll_timeout()?;
        Some(u32::try_from(at - self.now).expect("a timeout of this test is short"))
    }

    /// One message from the device, its text as the receiving half reports it.
    pub fn receive(&mut self, message: &Message<'_>) -> String {
        let mut scratch = [0; 256];
        let (kind, payload) = message.encode(&mut scratch).expect("the message fits");
        self.receive_bytes(kind, payload)
    }

    pub fn receive_bytes(&mut self, kind: u8, payload: &[u8]) -> String {
        let host = FullVersion::new("test", Version::new(0, 1, 0));
        let wire = WireVersion::new(1, 0);
        let mut brief = self.rx.clone();
        let received =
            self.rx.handle(
                self.now,
                kind,
                payload,
                |info: &DeviceInfo<'_>| match same_line(
                    &host,
                    wire,
                    &info.user_api_version,
                    info.user_api_wire,
                ) {
                    true => Ok(Micros::new(info.packet_accumulation_time_us)),
                    false => Err(info.user_api_wire),
                },
            );
        // firmware reads less of it and comes to the same
        let received_brief =
            brief.handle(
                self.now,
                kind,
                payload,
                |info: &DeviceBrief<'_>| match same_line(
                    &host,
                    wire,
                    &info.user_api_version,
                    info.user_api_wire,
                ) {
                    true => Ok(Micros::new(info.packet_accumulation_time_us)),
                    false => Err(info.user_api_wire),
                },
            );
        assert_eq!(format!("{received_brief:?}"), format!("{received:?}"));
        assert_eq!(format!("{brief:?}"), format!("{:?}", self.rx));
        match received {
            Ok(Received::DeviceInfo(window)) => {
                assert!(self.tx.device_info(window), "a hello waited for it");
                "DeviceInfo".into()
            }
            Ok(Received::LinkReady) => {
                assert!(self.tx.link_ready(self.now), "link setup waited for it");
                "LinkReady".into()
            }
            Ok(Received::SessionRestarted) => {
                assert!(self.tx.greet_again(self.now), "link setup was under way");
                "SessionRestarted".into()
            }
            Ok(Received::Dropped(dropped)) => format!("dropped {dropped}"),
            Ok(received) => format!("{received:?}"),
            Err(Refused::Incompatible(wire)) => format!("Incompatible {wire:?}"),
            Err(refused) => format!("{refused:?}"),
        }
    }
}

pub fn hello() -> Message<'static> {
    Message::Hello(device_hello(TOKEN))
}

pub fn device_hello(token: u64) -> ww_link::Hello {
    ww_link::Hello {
        role: Role::Device,
        ..ww_client_core::host_hello(token)
    }
}

pub fn device_info() -> Message<'static> {
    device_info_of(TOKEN, "test", Some(WireVersion::new(1, 7)))
}

pub fn device_info_of(
    token: u64,
    api: &'static str,
    wire: Option<WireVersion>,
) -> Message<'static> {
    Message::DeviceInfo(DeviceInfo {
        dev_link_version: ww_link::LINK_VERSION,
        api_model_version: ww_link::LINK_VERSION,
        user_api_version: FullVersion::new(api, Version::new(0, 1, 3)),
        hash: ApiHashPair::empty(),
        dev_max_message_len: 512,
        packet_accumulation_time_us: u16::try_from(WINDOW).expect("a short window"),
        token,
        image_facts: Default::default(),
        user_api_wire: wire,
        request_context: false,
        rx_frames: 0,
    })
}

/// An event with these bytes.
pub fn data(bytes: &[u8]) -> Message<'_> {
    Message::Data {
        channel: Kind::Data2 as u8,
        bytes,
    }
}
