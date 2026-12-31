//! The payload of each kind of message by itself, read and written.
//!
//! [Message::decode](crate::Message::decode) reads every kind. A side that has a branch for each kind anyway reads the
//! payload there: it links nothing of the kinds it is never sent, and moves no [Message](crate::Message) around.

use shrink_wrap::prelude::*;
use wire_weaver::version_bytes::FullVersionBytes;

use crate::{
    ApiHashPair, CompactVersion, DeviceInfo, DisconnectReason, Error, FullVersion, Hello, Kind,
    LinkSetup, Role, WireVersion,
};

/// What a client generated from its API needs of a [DeviceInfo]; each field is the one of that name.
///
/// The rest is for people, tools and dynamic clients. A client in firmware is smaller without it.
#[derive(Clone, Debug)]
pub struct DeviceBrief<'i> {
    /// [DeviceInfo::dev_link_version].
    pub dev_link_version: CompactVersion,
    /// [DeviceInfo::user_api_version].
    pub user_api_version: FullVersion<'i>,
    /// [DeviceInfo::dev_max_message_len].
    pub dev_max_message_len: u32,
    /// [DeviceInfo::packet_accumulation_time_us].
    pub packet_accumulation_time_us: u16,
    /// [DeviceInfo::token].
    pub token: u64,
    /// [DeviceInfo::user_api_wire].
    pub user_api_wire: Option<WireVersion>,
    /// [DeviceInfo::request_context].
    pub request_context: bool,
    /// [DeviceInfo::rx_frames].
    pub rx_frames: u8,
}

/// A field that is stepped over: its length is on the wire, what is in it doesn't matter.
#[derive(Default)]
struct Unread;

impl<'i> DeserializeShrinkWrap<'i> for Unread {
    const ELEMENT_SIZE: ElementSize = ElementSize::Unsized;

    fn des_shrink_wrap<'di>(_: &'di mut BufReader<'i>) -> Result<Self, shrink_wrap::Error> {
        Ok(Self)
    }
}

/// A field that a device built before it existed doesn't send.
fn or_default<T: Default>(read: Result<T, shrink_wrap::Error>) -> Result<T, shrink_wrap::Error> {
    match read {
        Err(e) if e.is_read_eob() => Ok(T::default()),
        read => read,
    }
}

/// [device_info] without what a generated client doesn't need.
///
/// It reads what [device_info] does. Of a message cut in the middle of a field, which that refuses, it can take the
/// field as missing: no token is no answer to any hello, and no wire version is refused.
///
/// # Errors
/// [Error::Malformed].
pub fn device_brief(payload: &[u8]) -> Result<DeviceBrief<'_>, Error> {
    let mut rd = BufReader::new(payload);
    // in the order of the fields of DeviceInfo
    let mut read = || {
        let dev_link_version = rd.read()?;
        rd.read::<CompactVersion>()?;
        let user_api_version = rd.read()?;
        rd.read::<ApiHashPair<'_>>()?;
        let dev_max_message_len = rd.read_u32()?;
        let packet_accumulation_time_us = rd.read_u16()?;
        let token = or_default(rd.read_u64())?;
        or_default(rd.read::<Unread>())?;
        Ok(DeviceBrief {
            dev_link_version,
            user_api_version,
            dev_max_message_len,
            packet_accumulation_time_us,
            token,
            user_api_wire: or_default(rd.read())?,
            request_context: or_default(rd.read_bool())?,
            rx_frames: or_default(rd.read_u8())?,
        })
    };
    read().map_err(|_: shrink_wrap::Error| Error::Malformed(Kind::DeviceInfo))
}

/// Of [Kind::Hello].
///
/// # Errors
/// [Error::Malformed].
pub fn hello(payload: &[u8]) -> Result<Hello, Error> {
    Hello::from_bytes(payload).map_err(|_| Error::Malformed(Kind::Hello))
}

/// Of [Kind::DeviceInfo].
///
/// # Errors
/// [Error::Malformed].
pub fn device_info(payload: &[u8]) -> Result<DeviceInfo<'_>, Error> {
    DeviceInfo::des_shrink_wrap(&mut BufReader::new(payload))
        .map_err(|_| Error::Malformed(Kind::DeviceInfo))
}

/// Of [Kind::LinkSetup].
///
/// # Errors
/// [Error::Malformed].
pub fn link_setup(payload: &[u8]) -> Result<LinkSetup<'_>, Error> {
    LinkSetup::des_shrink_wrap(&mut BufReader::new(payload))
        .map_err(|_| Error::Malformed(Kind::LinkSetup))
}

/// What a device needs of a [LinkSetup] to connect a host: all but who the host is.
#[derive(Clone, Debug)]
pub struct SetupBrief<'i> {
    /// [LinkSetup::host_user_version]
    pub host_user_version: FullVersionBytes<'i>,
    /// [LinkSetup::host_max_message_len]
    pub host_max_message_len: u32,
    /// [LinkSetup::token]
    pub token: u64,
    /// [LinkSetup::host_user_wire]
    pub host_user_wire: Option<WireVersion>,
}

/// [link_setup] without who the host is, for a device that has no use for it.
///
/// A [LinkSetup::client_meta] is stepped over: a malformed one, which [link_setup] refuses, goes unnoticed.
///
/// # Errors
/// [Error::Malformed].
pub fn setup_brief(payload: &[u8]) -> Result<SetupBrief<'_>, Error> {
    let mut rd = BufReader::new(payload);
    // in the order of the fields of LinkSetup
    let mut read = || {
        let host_user_version = rd.read()?;
        let host_max_message_len = rd.read_u32()?;
        let token = or_default(rd.read_u64())?;
        or_default(rd.read::<Option<Unread>>())?;
        Ok(SetupBrief {
            host_user_version,
            host_max_message_len,
            token,
            host_user_wire: or_default(rd.read())?,
        })
    };
    read().map_err(|_: shrink_wrap::Error| Error::Malformed(Kind::LinkSetup))
}

/// Of [Kind::LinkReady]: the token, 0 when there is none (a peer built before tokens existed).
///
/// # Errors
/// [Error::Malformed].
pub fn link_ready(payload: &[u8]) -> Result<u64, Error> {
    if payload.is_empty() {
        return Ok(0);
    }
    BufReader::new(payload)
        .read_u64()
        .map_err(|_| Error::Malformed(Kind::LinkReady))
}

/// Of `kind`, a [Kind::Loopback] or a [Kind::DeviceLoopback]: `repeat`, `seq` and the test data.
///
/// # Errors
/// [Error::Malformed].
pub fn loopback(kind: Kind, payload: &[u8]) -> Result<(u32, u32, &[u8]), Error> {
    let mut rd = BufReader::new(payload);
    let mut read = || {
        let repeat = rd.read_u32()?;
        let seq = rd.read_u32()?;
        Ok((repeat, seq, rd.read_raw_slice(rd.bytes_left())?))
    };
    read().map_err(|_: shrink_wrap::Error| Error::Malformed(kind))
}

/// Of [Kind::Disconnect]: who ends the link, and why.
///
/// # Errors
/// [Error::Malformed], also when the role is unknown.
pub fn disconnect(payload: &[u8]) -> Result<(Role, DisconnectReason), Error> {
    let mut rd = BufReader::new(payload);
    let malformed = |_| Error::Malformed(Kind::Disconnect);
    let reason = DisconnectReason::des_shrink_wrap(&mut rd).map_err(malformed)?;
    let role = Role::from_byte(rd.read_u8().map_err(malformed)?);
    Ok((role.ok_or(Error::Malformed(Kind::Disconnect))?, reason))
}

/// Writes that of [Kind::DeviceInfo].
///
/// # Errors
/// [Error::ScratchTooSmall].
pub fn write_device_info<'s>(
    info: &DeviceInfo<'_>,
    scratch: &'s mut [u8],
) -> Result<&'s [u8], Error> {
    write(scratch, |wr| info.ser_shrink_wrap(wr))
}

/// Writes that of [Kind::LinkSetup].
///
/// # Errors
/// [Error::ScratchTooSmall].
pub fn write_link_setup<'s>(
    setup: &LinkSetup<'_>,
    scratch: &'s mut [u8],
) -> Result<&'s [u8], Error> {
    write(scratch, |wr| setup.ser_shrink_wrap(wr))
}

/// Writes that of [Kind::LinkReady].
///
/// # Errors
/// [Error::ScratchTooSmall].
pub fn write_link_ready(token: u64, scratch: &mut [u8]) -> Result<&[u8], Error> {
    write(scratch, |wr| wr.write_u64(token))
}

/// Writes that of [Kind::Disconnect].
///
/// # Errors
/// [Error::ScratchTooSmall].
pub fn write_disconnect(
    from: Role,
    reason: DisconnectReason,
    scratch: &mut [u8],
) -> Result<&[u8], Error> {
    write(scratch, |wr| {
        reason.ser_shrink_wrap(wr)?;
        wr.write_u8(from.byte())
    })
}

fn write(
    scratch: &mut [u8],
    ser: impl FnOnce(&mut BufWriter<'_>) -> Result<(), shrink_wrap::Error>,
) -> Result<&[u8], Error> {
    let mut wr = BufWriter::new(scratch);
    ser(&mut wr).map_err(|_| Error::ScratchTooSmall)?;
    wr.finish_and_take().map_err(|_| Error::ScratchTooSmall)
}
