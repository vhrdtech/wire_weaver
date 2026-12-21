//! A bus name that says which gs_usb adapter to open: `gs_usb[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]`.

use std::fmt;
use std::str::FromStr;

use super::super::GS_USB_PREFIX as PREFIX;
use super::{BitRate, GsUsbConfig};

/// A bus name that is not a gs_usb one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseNameError {
    name: String,
    reason: &'static str,
}

impl fmt::Display for ParseNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not a gs_usb bus name, gs_usb[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]: {}",
            self.name, self.reason
        )
    }
}

impl std::error::Error for ParseNameError {}

/// Parses `gs_usb[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]`, a bit rate as digits with an optional `k` or `M`:
/// `gs_usb@500k` is channel 0 of the only adapter, `gs_usb:0035003A5642500920363357#1@1M/5M` channel 1 of that
/// adapter, CAN FD with a 5 Mbit/s data phase.
impl FromStr for GsUsbConfig {
    type Err = ParseNameError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let error = |reason| ParseNameError {
            name: name.to_owned(),
            reason,
        };
        let rest = name
            .strip_prefix(PREFIX)
            .ok_or_else(|| error("no gs_usb prefix"))?;
        let (adapter, rates) = rest.rsplit_once('@').ok_or_else(|| error("no @BITRATE"))?;
        let (adapter, channel) = match adapter.rsplit_once('#') {
            Some((adapter, channel)) => (
                adapter,
                channel
                    .parse()
                    .map_err(|_not_u8| error("the channel is not a number up to 255"))?,
            ),
            None => (adapter, 0),
        };
        let serial = match adapter {
            "" => None,
            _ => Some(
                adapter
                    .strip_prefix(':')
                    .filter(|serial| !serial.is_empty())
                    .ok_or_else(|| error("a serial number follows a `:`"))?,
            ),
        };
        let (nominal, data) = match rates.split_once('/') {
            Some((nominal, data)) => (nominal, Some(data)),
            None => (rates, None),
        };
        let nominal = bit_rate(nominal).ok_or_else(|| error("a bit rate is 500k, 1M or 125000"))?;
        let mut config = GsUsbConfig::new(nominal).channel(channel);
        if let Some(serial) = serial {
            config = config.serial(serial);
        }
        if let Some(data) = data {
            let data =
                bit_rate(data).ok_or_else(|| error("a data bit rate is 2M, 5M or 2000000"))?;
            config = config.data_bit_rate(data);
        }
        Ok(config)
    }
}

/// `500k`, `1M`, `125000`; not zero.
fn bit_rate(text: &str) -> Option<BitRate> {
    let (digits, scale) = if let Some(digits) = text.strip_suffix('k') {
        (digits, 1_000)
    } else if let Some(digits) = text.strip_suffix('M') {
        (digits, 1_000_000)
    } else {
        (text, 1)
    };
    let rate = digits.parse::<u32>().ok()?.checked_mul(scale)?;
    (rate != 0).then(|| BitRate::new(rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str) -> GsUsbConfig {
        name.parse().expect("a gs_usb bus name")
    }

    #[test]
    fn the_only_adapter() {
        assert_eq!(
            parse("gs_usb@500k"),
            GsUsbConfig::new(BitRate::new(500_000))
        );
        assert_eq!(
            parse("gs_usb@125000"),
            GsUsbConfig::new(BitRate::new(125_000))
        );
    }

    #[test]
    fn serial_channel_and_data_phase() {
        let expected = GsUsbConfig::new(BitRate::new(1_000_000))
            .serial("0035003A5642")
            .channel(1)
            .data_bit_rate(BitRate::new(5_000_000));
        assert_eq!(parse("gs_usb:0035003A5642#1@1M/5M"), expected);
        assert_eq!(
            parse("gs_usb#2@250k"),
            GsUsbConfig::new(BitRate::new(250_000)).channel(2)
        );
    }

    #[test]
    fn malformed_names() {
        for name in [
            "can0",
            "gs_usb",
            "gs_usb:@500k",
            "gs_usbX@500k",
            "gs_usb@0",
            "gs_usb@500x",
            "gs_usb#256@500k",
            "gs_usb@5000M",
            "gs_usb@1M/",
        ] {
            assert!(name.parse::<GsUsbConfig>().is_err(), "{name}");
        }
    }
}
