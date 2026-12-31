//! The host side of a link (`ww_client_core`): arbitrary messages never panic its receiving half, and nothing but a
//! whole link setup of this session brings the link up.

use ww_client_core::{LinkRx, Received};
use ww_link::{DeviceInfo, FullVersion, Kind, Message, Role};
use ww_version::{ApiHashPair, Version};

const TOKEN: u64 = 0x0102_0304_0506_0708;

/// What a run saw, so that a replay can tell it reached the interesting parts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// Events handed out.
    pub data: usize,
    /// Messages dropped.
    pub dropped: usize,
}

/// `data` is a row of messages: kind, length, payload, and for kinds above the known ones a step of a real link setup.
pub fn receive(data: &[u8]) -> Seen {
    let mut link = LinkRx::<u64>::new();
    let mut now = 0;
    link.start(now, TOKEN);
    let (mut has_info, mut seen) = (false, Seen::default());
    let mut rest = data;
    while let [kind, len, tail @ ..] = rest {
        let (payload, next) = tail.split_at(tail.len().min(usize::from(*len)));
        rest = next;
        now += u64::from(*len) * 1000;
        let mut scratch = [0; 128];
        let (kind, payload) = match kind {
            0x80..=0x9F => encoded(
                &Message::Hello(ww_link::Hello {
                    role: Role::Device,
                    ..ww_client_core::host_hello(TOKEN)
                }),
                &mut scratch,
            ),
            0xA0..=0xBF => encoded(&device_info(), &mut scratch),
            0xC0..=0xFF => encoded(&Message::LinkReady { token: TOKEN }, &mut scratch),
            kind => (*kind, payload),
        };
        let was_up = link.is_up();
        match link.handle(now, kind, payload, |info: &DeviceInfo<'_>| Ok::<_, ()>(info.token)) {
            Ok(Received::DeviceInfo(token)) => {
                assert_eq!(token, TOKEN, "DeviceInfo of another session");
                has_info = true;
            }
            Ok(Received::SessionRestarted) => {
                assert!(has_info && !was_up, "restarted out of order");
                has_info = false;
            }
            Ok(Received::LinkReady) => {
                assert!(has_info && !was_up, "LinkReady out of order");
                assert!(link.is_up());
            }
            Ok(Received::Data(bytes)) => {
                assert!(was_up && !bytes.is_empty() && kind == Kind::Data2 as u8);
                seen.data += 1;
            }
            Ok(Received::Loopback { .. }) => assert!(was_up),
            Ok(Received::Dropped(dropped)) => {
                // its text is for people: it has to exist for every reason
                assert!(!dropped.to_string().is_empty());
                seen.dropped += 1;
            }
            Ok(Received::Alive) => {}
            Ok(Received::Disconnected(_)) | Err(_) => {
                link.stop();
                assert_eq!(link.poll_timeout(), None);
                (link, has_info) = (LinkRx::new(), false);
                link.start(now, TOKEN);
            }
        }
        assert_eq!(link.poll_timeout().is_some(), link.is_up());
    }
    seen
}

fn device_info() -> Message<'static> {
    Message::DeviceInfo(DeviceInfo {
        dev_link_version: ww_link::LINK_VERSION,
        api_model_version: ww_link::LINK_VERSION,
        user_api_version: FullVersion::new("test", Version::new(0, 1, 0)),
        hash: ApiHashPair::empty(),
        dev_max_message_len: 512,
        packet_accumulation_time_us: 500,
        token: TOKEN,
        image_facts: Default::default(),
        user_api_wire: None,
        request_context: false,
        rx_frames: 0,
    })
}

fn encoded<'s>(message: &Message<'_>, scratch: &'s mut [u8]) -> (u8, &'s [u8]) {
    let kind = message.kind() as u8;
    let len = message
        .encode(scratch)
        .map(|(_, payload)| payload.len())
        .expect("a setup message fits");
    (kind, &scratch[..len])
}
