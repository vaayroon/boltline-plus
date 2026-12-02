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
    /// results are deduplicated by path.
    pub fn enumerate(&self) -> Vec<InterfaceInfo> {
        let mut seen = std::collections::HashSet::new();
        self.api
            .device_list()
            .filter(|d| d.vendor_id() == LOGITECH_VENDOR_ID && d.usage_page() == HIDPP_USAGE_PAGE)
            .filter(|d| !cfg!(windows) || d.usage() == 0x0002)
            .filter(|d| seen.insert(d.path().to_owned()))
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
