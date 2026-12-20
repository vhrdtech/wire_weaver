//! Follow a device across a reboot into other firmware (CLT-21): the same unit comes back under the same serial number,
//! but maybe as another USB device (an updater with its own API, or a boot ROM that doesn't speak WireWeaver at all),
//! after it re-enumerated.
//!
//! [Follow] does the waiting on any [Bus]: [UsbBus] for real devices, a simulated one in tests. What comes back is
//! told by a matcher on its [DeviceInfo]: [is_wire_weaver], [usb_match] for a device known by its USB ids. The client
//! knows no boot ROM; ww_stdlib's `ww_boot_rom` finds and flashes the RP2040 / RP2350 and STM32 ones on top of this.
//!
//! ```ignore
//! let serial = device_info.serials[0].clone(); // before rebooting
//! app.boot().reboot(BootTarget::App).call().await?;
//! drop(app);
//! let follow = Follow::new(serial);
//! follow.gone(&mut UsbBus, Duration::from_secs(5)).await?; // the old run left
//! let back = follow.back_in_wire_weaver(&mut UsbBus, Duration::from_secs(10)).await?;
//! ```

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use ww_usb_id::UsbMatch;

use crate::DeviceInfo;

/// Where devices are looked for.
pub trait Bus {
    /// Devices present now.
    fn list(&mut self) -> impl Future<Output = anyhow::Result<Vec<DeviceInfo>>> + Send;
}

/// Real USB devices, through nusb.
#[cfg(feature = "usb")]
pub struct UsbBus;

#[cfg(feature = "usb")]
impl Bus for UsbBus {
    async fn list(&mut self) -> anyhow::Result<Vec<DeviceInfo>> {
        crate::usb::list_all_devices().await
    }
}

/// A matcher for [Follow::back] and [Follow::left]: a USB device that `filter` matches ([UsbMatch::matches]).
///
/// A boot ROM that speaks no WireWeaver is found by its USB ids: the RP2350 in BOOTSEL mode is
/// `usb_match(UsbMatch::id(UsbId::new(0x2e8a, 0x000f)))`.
pub fn usb_match(filter: UsbMatch) -> impl Fn(&DeviceInfo) -> bool {
    move |info| info.usb.as_ref().is_some_and(|u| filter.matches(u))
}

/// A matcher for [Follow::back] and [Follow::left]: a device that reports a WireWeaver API.
pub fn is_wire_weaver(info: &DeviceInfo) -> bool {
    info.api.is_some()
}

#[derive(Debug, thiserror::Error)]
pub enum FollowError {
    #[error("{serial}: {what} within {waited:?}{}", describe_seen(.seen))]
    Timeout {
        serial: String,
        what: &'static str,
        waited: Duration,
        /// What had the serial number when the time was up.
        seen: Vec<String>,
    },
    #[error("listing devices: {0:#}")]
    Bus(anyhow::Error),
}

fn describe_seen(seen: &[String]) -> String {
    if seen.is_empty() {
        String::new()
    } else {
        format!(", present: {}", seen.join("; "))
    }
}

/// Waits for the device with a serial number to go away and come back.
#[derive(Clone, Debug)]
pub struct Follow {
    /// Compared ignoring case, as the other device filters do.
    pub serial: String,
    /// How often the bus is listed.
    pub poll: Duration,
}

impl Follow {
    pub fn new(serial: impl Into<String>) -> Self {
        Follow {
            serial: serial.into(),
            poll: Duration::from_millis(50),
        }
    }

    fn with_serial(&self, devices: Vec<DeviceInfo>) -> Vec<DeviceInfo> {
        devices
            .into_iter()
            .filter(|d| {
                d.serials
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&self.serial))
            })
            .collect()
    }

    /// Wait until no device has the serial number: the device reset. Not needed before [Follow::back] when what
    /// comes back can be told apart from what went away (an app rebooting into BOOTSEL), needed when it can't
    /// (an app rebooting into itself). The device has to be off the bus for longer than [Follow::poll] to be seen
    /// gone; USB re-enumeration takes well over 100 ms (the host's connect debounce alone).
    pub async fn gone(&self, bus: &mut impl Bus, timeout: Duration) -> Result<(), FollowError> {
        let deadline = Instant::now() + timeout;
        loop {
            let present = self.with_serial(bus.list().await.map_err(FollowError::Bus)?);
            if present.is_empty() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(self.timeout("did not go away", timeout, present));
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    /// Wait until no device with the serial number is one that `still` accepts, for at most `timeout`. Returns
    /// whether it left: `false` when the time was up, the caller then judges what is there anyway.
    ///
    /// After a reboot request the boot ROM stays on the bus for the reboot delay, so [Follow::back] right away would
    /// find the old device and take it for the outcome of the reboot.
    pub async fn left(
        &self,
        bus: &mut impl Bus,
        timeout: Duration,
        still: impl Fn(&DeviceInfo) -> bool,
    ) -> Result<bool, FollowError> {
        let deadline = Instant::now() + timeout;
        loop {
            let present = self.with_serial(bus.list().await.map_err(FollowError::Bus)?);
            if !present.iter().any(&still) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    /// Wait for a device with the serial number that `want` accepts ([usb_match], [is_wire_weaver] or any other
    /// matcher). `what` names what was waited for in the timeout's message: `"no BOOTSEL device"`.
    pub async fn back(
        &self,
        bus: &mut impl Bus,
        timeout: Duration,
        what: &'static str,
        want: impl Fn(&DeviceInfo) -> bool,
    ) -> Result<DeviceInfo, FollowError> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut present = self.with_serial(bus.list().await.map_err(FollowError::Bus)?);
            if let Some(at) = present.iter().position(&want) {
                return Ok(present.swap_remove(at));
            }
            if Instant::now() >= deadline {
                return Err(self.timeout(what, timeout, present));
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    /// Wait for a WireWeaver device, whatever API it has.
    pub async fn back_in_wire_weaver(
        &self,
        bus: &mut impl Bus,
        timeout: Duration,
    ) -> Result<DeviceInfo, FollowError> {
        self.back(bus, timeout, "no WireWeaver device", is_wire_weaver)
            .await
    }

    fn timeout(&self, what: &'static str, waited: Duration, seen: Vec<DeviceInfo>) -> FollowError {
        FollowError::Timeout {
            serial: self.serial.clone(),
            what,
            waited,
            seen: seen.iter().map(|d| d.to_string()).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ww_usb_id::{UsbDevice, UsbId, UsbSerial};

    const UPDATER_VID: u16 = 0x1209;
    const UPDATER_PID: u16 = 0x0001;

    fn in_updater(info: &DeviceInfo) -> bool {
        usb_match(UsbMatch::id(UsbId::new(UPDATER_VID, UPDATER_PID)))(info)
    }

    /// A device of [UPDATER_VID]:[UPDATER_PID] with `serial` for the first `until` listings, nothing after.
    struct Updater {
        serial: &'static str,
        until: usize,
        listed: usize,
    }

    impl Bus for Updater {
        async fn list(&mut self) -> anyhow::Result<Vec<DeviceInfo>> {
            self.listed += 1;
            if self.listed > self.until {
                return Ok(vec![]);
            }
            Ok(vec![DeviceInfo {
                location: "sim".into(),
                manufacturer: String::new(),
                product: "updater".into(),
                serials: vec![self.serial.into()],
                user_label: String::new(),
                api: None,
                usb: Some(UsbDevice {
                    id: UsbId::new(UPDATER_VID, UPDATER_PID),
                    serial: UsbSerial::new(self.serial).ok(),
                    path: None,
                }),
            }])
        }
    }

    #[tokio::test(start_paused = true)]
    async fn left_waits_for_the_updater_to_go() {
        let mut bus = Updater {
            serial: "ABC",
            until: 3,
            listed: 0,
        };
        let left = Follow::new("abc")
            .left(&mut bus, Duration::from_secs(5), in_updater)
            .await
            .unwrap();
        assert!(left);
        assert_eq!(bus.listed, 4, "listed until it was gone");
    }

    #[tokio::test(start_paused = true)]
    async fn left_is_bounded() {
        let mut bus = Updater {
            serial: "ABC",
            until: usize::MAX,
            listed: 0,
        };
        let left = Follow::new("ABC")
            .left(&mut bus, Duration::from_secs(1), in_updater)
            .await
            .unwrap();
        assert!(!left);
    }

    #[tokio::test(start_paused = true)]
    async fn left_ignores_other_serials() {
        let mut bus = Updater {
            serial: "OTHER",
            until: usize::MAX,
            listed: 0,
        };
        let left = Follow::new("ABC")
            .left(&mut bus, Duration::from_secs(1), in_updater)
            .await
            .unwrap();
        assert!(left);
    }
}
