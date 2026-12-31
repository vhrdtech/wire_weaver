//! Bus names that say which adapter to open: `PREFIX[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]`, shared by every
//! kind of adapter with channels and a serial number (`gs_usb`, and `ww_can` of ww_stdlib's `ww_can_bridge`).

use std::fmt;

use ww_si::Fixed;

use super::{BitRate, BusBitRates};

/// A bus name of the form `PREFIX[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]`, a bit rate as digits with an optional
/// `k` or `M`: `gs_usb@500k` is the first channel of the only adapter, `gs_usb:0035003A5642#1@1M/5M` channel 1 of
/// that adapter, CAN FD with a 5 Mbit/s data phase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterName {
    /// The adapter's serial number (or, for `ww_can`, its user label), None for the only adapter.
    pub serial: Option<String>,
    /// The channel, None for the first one.
    pub channel: Option<u32>,
    /// The nominal bit rate and, for CAN FD, the data bit rate.
    pub rates: BusBitRates,
}

impl AdapterName {
    /// Parses `name`, which starts with `prefix`.
    ///
    /// # Errors
    ///
    /// `name` does not have the form, or its bit rates are none ([parse_bit_rates]).
    pub fn parse(prefix: &str, name: &str) -> Result<Self, ParseNameError> {
        let error = |reason| ParseNameError::new(prefix, name, reason);
        let rest = name
            .strip_prefix(prefix)
            .ok_or_else(|| error("it does not start with the prefix"))?;
        let (adapter, rates) = rest
            .rsplit_once('@')
            .ok_or_else(|| error("the bus's bit rate is missing, @500k or @1M"))?;
        let (adapter, channel) = match adapter.rsplit_once('#') {
            Some((adapter, channel)) => (
                adapter,
                Some(
                    channel
                        .parse()
                        .map_err(|_not_u32| error("the channel is not a number"))?,
                ),
            ),
            None => (adapter, None),
        };
        let serial = match adapter {
            "" => None,
            _ => Some(
                adapter
                    .strip_prefix(':')
                    .filter(|serial| !serial.is_empty())
                    .ok_or_else(|| error("a serial number follows a `:`"))?
                    .to_owned(),
            ),
        };
        Ok(AdapterName {
            serial,
            channel,
            rates: parse_bit_rates(rates).map_err(|e| error(e.0))?,
        })
    }
}

/// A bus name that does not have the form of [AdapterName].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseNameError {
    name: String,
    prefix: String,
    reason: &'static str,
}

impl ParseNameError {
    /// The error for `name` of `prefix`, the form of [AdapterName], with `reason`.
    pub(crate) fn new(prefix: &str, name: &str, reason: &'static str) -> Self {
        ParseNameError {
            name: name.to_owned(),
            prefix: prefix.to_owned(),
            reason,
        }
    }

    /// What is wrong with the name.
    pub(crate) fn reason(&self) -> &'static str {
        self.reason
    }
}

impl fmt::Display for ParseNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = &self.prefix;
        write!(
            f,
            "{:?} is not a {prefix} bus name, {prefix}[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]: {}",
            self.name, self.reason
        )
    }
}

impl std::error::Error for ParseNameError {}

/// Whether `text` is what follows the `@`: `BITRATE[/DATA_BITRATE]`.
pub(super) fn is_bit_rates(text: &str) -> bool {
    parse_bit_rates(text).is_ok()
}

/// Text that is not the bit rates of a bus, see [parse_bit_rates].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ParseBitRatesError(&'static str);

/// The bit rates of `BITRATE[/DATA_BITRATE]`, as after the `@` of an [AdapterName]: `500k`, `1M/5M`.
///
/// # Errors
///
/// `text` does not have the form, a bit rate is zero or above `u32::MAX` bit/s, or the data bit rate is below the
/// nominal one.
pub fn parse_bit_rates(text: &str) -> Result<BusBitRates, ParseBitRatesError> {
    let (nominal, data) = match text.split_once('/') {
        Some((nominal, data)) => (nominal, Some(data)),
        None => (text, None),
    };
    let nominal =
        bit_rate(nominal).ok_or(ParseBitRatesError("a bit rate is 500k, 1M or 125000"))?;
    let Some(data) = data else {
        return Ok(BusBitRates {
            nominal,
            data: None,
        });
    };
    let data = bit_rate(data).ok_or(ParseBitRatesError("a data bit rate is 2M, 5M or 2000000"))?;
    if data < nominal {
        return Err(ParseBitRatesError(
            "the data bit rate, after the `/`, is below the nominal one",
        ));
    }
    Ok(BusBitRates {
        nominal,
        data: Some(data),
    })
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
    (rate != 0).then(|| Fixed::new(rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str) -> AdapterName {
        AdapterName::parse("gs_usb", name).expect("a gs_usb bus name")
    }

    fn rates(nominal: u32, data: Option<u32>) -> BusBitRates {
        BusBitRates {
            nominal: Fixed::new(nominal),
            data: data.map(Fixed::new),
        }
    }

    #[test]
    fn the_only_adapter() {
        let only = |nominal| AdapterName {
            serial: None,
            channel: None,
            rates: rates(nominal, None),
        };
        assert_eq!(parse("gs_usb@500k"), only(500_000));
        assert_eq!(parse("gs_usb@125000"), only(125_000));
    }

    #[test]
    fn serial_channel_and_data_phase() {
        let expected = AdapterName {
            serial: Some("0035003A5642".into()),
            channel: Some(1),
            rates: rates(1_000_000, Some(5_000_000)),
        };
        assert_eq!(parse("gs_usb:0035003A5642#1@1M/5M"), expected);
        let expected = AdapterName {
            serial: None,
            channel: Some(300),
            rates: rates(250_000, None),
        };
        assert_eq!(parse("gs_usb#300@250k"), expected);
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
            "gs_usb#x@500k",
            "gs_usb@5000M",
            "gs_usb@1M/",
            "gs_usb@1M/500k",
        ] {
            assert!(AdapterName::parse("gs_usb", name).is_err(), "{name}");
        }
    }

    #[test]
    fn the_data_phase_is_no_slower_than_the_rest() {
        assert_eq!(
            parse_bit_rates("1M/1M"),
            Ok(rates(1_000_000, Some(1_000_000)))
        );
        let error = parse_bit_rates("1M/999999").expect_err("a slower data phase");
        assert!(error.to_string().contains("below the nominal"), "{error}");
        let error = AdapterName::parse("gs_usb", "gs_usb@1M/500k").expect_err("a slower one");
        assert!(error.to_string().contains("below the nominal"), "{error}");
    }

    #[test]
    fn the_error_names_the_prefix_and_the_form() {
        let error = AdapterName::parse("ww_can", "ww_can@fast").expect_err("no bit rate");
        assert_eq!(
            error.to_string(),
            "\"ww_can@fast\" is not a ww_can bus name, ww_can[:SERIAL][#CHANNEL]@BITRATE[/DATA_BITRATE]: a bit rate \
             is 500k, 1M or 125000"
        );
    }
}
