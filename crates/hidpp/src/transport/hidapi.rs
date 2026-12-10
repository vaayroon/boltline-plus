//! [`Transport`] implementation on top of the `hidapi` crate.
//!
//! - Linux: hidraw backend. A receiver exposes one hidraw node per USB
//!   interface; HID++ lives on the vendor usage page `0xFF00`.
//! - Windows: each top-level collection is a separate HID device. HID++
//!   short (`0x10`) and long (`0x11`) reports live in two collections of
//!   usage page `0xFF00` (usages `0x0001` and `0x0002`). Only the long
//!   collection is opened for now; this is pending validation on Windows.

use std::ffi::CString;
use std::time::Duration;

use hidapi::{BusType, HidApi, HidDevice};

use super::Transport;
use crate::error::Error;

/// Logitech USB vendor ID.
pub const LOGITECH_VENDOR_ID: u16 = 0x046D;

/// HID usage page used by HID++ interfaces.
pub const HIDPP_USAGE_PAGE: u16 = 0xFF00;

/// How the HID++ interface is attached to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bus {
    Usb,
    Bluetooth,
    Other,
}

/// An HID++ capable HID interface found on the system.
#[derive(Debug, Clone)]
pub struct InterfaceInfo {
    path: CString,
    pub vendor_id: u16,
    pub product_id: u16,
    pub product: Option<String>,
    pub serial: Option<String>,
    pub bus: Bus,
}

impl InterfaceInfo {
    /// Platform path of the interface (e.g. `/dev/hidraw3`).
    pub fn path(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

/// Owns the `hidapi` context.
pub struct HidBackend {
    api: HidApi,
}

impl HidBackend {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            api: HidApi::new().map_err(Error::transport)?,
        })
    }

    /// Re-reads the system device list, so [`Self::enumerate`] sees
    /// receivers plugged in or re-enumerated since the last call.
    pub fn refresh(&mut self) -> Result<(), Error> {
        self.api.refresh_devices().map_err(Error::transport)
    }

    /// Lists Logitech HID++ interfaces (receivers and direct devices).
    ///
    /// On Linux one hidraw node is reported once per top-level usage, so
    /// results are deduplicated by path. Nodes the kernel creates for
    /// devices paired with a Unifying or Lightspeed receiver are left out:
    /// those devices are reached through their receiver.
    pub fn enumerate(&self) -> Vec<InterfaceInfo> {
        let mut seen = std::collections::HashSet::new();
        self.api
            .device_list()
            .filter(|d| d.vendor_id() == LOGITECH_VENDOR_ID && d.usage_page() == HIDPP_USAGE_PAGE)
            .filter(|d| !cfg!(windows) || d.usage() == 0x0002)
            .filter(|d| seen.insert(d.path().to_owned()))
            .filter(|d| !exposed_behind_receiver(d.path()))
            .map(|d| InterfaceInfo {
                path: d.path().to_owned(),
                vendor_id: d.vendor_id(),
                product_id: d.product_id(),
                product: d.product_string().map(str::to_owned),
                serial: d.serial_number().map(str::to_owned),
                bus: match d.bus_type() {
                    BusType::Usb => Bus::Usb,
                    BusType::Bluetooth => Bus::Bluetooth,
                    _ => Bus::Other,
                },
            })
            .collect()
    }

    /// Opens an interface returned by [`Self::enumerate`].
    pub fn open(&self, info: &InterfaceInfo) -> Result<HidapiTransport, Error> {
        let device = self.api.open_path(&info.path).map_err(Error::transport)?;
        Ok(HidapiTransport { device })
    }
}

/// An open HID++ interface.
pub struct HidapiTransport {
    device: HidDevice,
}

impl Transport for HidapiTransport {
    fn write_report(&mut self, report: &[u8]) -> Result<(), Error> {
        tracing::trace!(report = %hex(report), "write");
        self.device.write(report).map_err(Error::transport)?;
        Ok(())
    }

    fn read_report(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
        let n = self
            .device
            .read_timeout(buf, ms)
            .map_err(Error::transport)?;
        if n > 0 {
            tracing::trace!(report = %hex(&buf[..n]), "read");
        }
        Ok(n)
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether hidraw node `path` belongs to a device the kernel exposes behind
/// a receiver (driver `hid-logitech-dj`: Unifying, Lightspeed; not Bolt).
/// Such a node only relays to its receiver, and HID++ pings sent to it at
/// index `0xFF` get no answer we recognise (8 s of timeouts per lookup on
/// PC2 with a G502 Lightspeed). Other software (Solaar, logiops) skips it
/// too. Other systems have no such nodes.
#[cfg(target_os = "linux")]
fn exposed_behind_receiver(path: &std::ffi::CStr) -> bool {
    let Some(node) = path
        .to_str()
        .ok()
        .and_then(|p| std::path::Path::new(p).file_name())
    else {
        return false;
    };
    let link = std::path::Path::new("/sys/class/hidraw")
        .join(node)
        .join("device");
    let skip = std::fs::canonicalize(link).is_ok_and(|dir| is_behind_receiver(&dir));
    if skip {
        tracing::debug!(path = ?path, "skipping a device exposed behind its receiver");
    }
    skip
}

#[cfg(not(target_os = "linux"))]
fn exposed_behind_receiver(_path: &std::ffi::CStr) -> bool {
    false
}

/// Whether HID device directory `dir` (in sysfs) hangs from another HID
/// device instead of a USB interface or a virtual bus.
#[cfg(any(target_os = "linux", test))]
fn is_behind_receiver(dir: &std::path::Path) -> bool {
    dir.parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(is_hid_device_name)
}

/// sysfs name of an HID device: `BBBB:VVVV:PPPP.NNNN` (hex bus, vendor,
/// product, instance).
#[cfg(any(target_os = "linux", test))]
fn is_hid_device_name(name: &str) -> bool {
    let hex4 = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let Some((ids, instance)) = name.split_once('.') else {
        return false;
    };
    let parts: Vec<&str> = ids.split(':').collect();
    parts.len() == 3 && parts.iter().all(|p| hex4(p)) && hex4(instance)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    /// Real sysfs paths from PC1: a Bolt receiver, a Lightspeed receiver
    /// (c539) and the G502 the kernel exposes behind it (407f).
    #[test]
    fn only_devices_the_kernel_exposes_behind_a_receiver_are_skipped() {
        let lightspeed = "/sys/devices/pci0000:00/0000:00:08.1/0000:05:00.4/usb3/3-1/3-1:1.2/0003:046D:C539.000B";
        let g502 = format!("{lightspeed}/0003:046D:407F.000C");
        let bolt = "/sys/devices/pci0000:00/0000:00:08.3/0000:06:00.3/usb6/6-1/6-1:1.0/0003:046D:C548.0001";
        let bluetooth = "/sys/devices/virtual/misc/uhid/0005:046D:B034.0010";

        assert!(is_behind_receiver(Path::new(&g502)));
        assert!(!is_behind_receiver(Path::new(lightspeed)));
        assert!(!is_behind_receiver(Path::new(bolt)));
        assert!(!is_behind_receiver(Path::new(bluetooth)));
    }
}
