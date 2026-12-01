//! HID++ 2.0 feature identifiers.
//!
//! Feature IDs are stable across devices; feature *indexes* are per device
//! and must be resolved at runtime through the root feature.

/// Well-known feature IDs used by this crate.
pub mod id {
    pub const ROOT: u16 = 0x0000;
    pub const FEATURE_SET: u16 = 0x0001;
    pub const DEVICE_NAME: u16 = 0x0005;
    pub const BATTERY_STATUS: u16 = 0x1000;
    pub const UNIFIED_BATTERY: u16 = 0x1004;
    pub const CHANGE_HOST: u16 = 0x1814;
    pub const HOSTS_INFO: u16 = 0x1815;
}

/// Human readable name for a feature ID, when known.
pub fn name(feature_id: u16) -> Option<&'static str> {
    Some(match feature_id {
        0x0000 => "Root",
        0x0001 => "Feature set",
        0x0002 => "Feature info",
        0x0003 => "Device firmware version",
        0x0004 => "Device unit ID",
        0x0005 => "Device name",
        0x0007 => "Device friendly name",
        0x0008 => "Keep alive",
        0x0020 => "Config change",
        0x0021 => "Unique random ID",
        0x00C2 => "DFU control",
        0x00D0 => "DFU",
        0x1000 => "Battery status",
        0x1004 => "Unified battery",
        0x1814 => "Change host",
        0x1815 => "Hosts info",
        0x1B04 => "Reprogrammable controls v4",
        0x1D4B => "Wireless device status",
        0x2110 => "SmartShift",
        0x2111 => "SmartShift enhanced",
        0x2121 => "Hi-res wheel",
        0x2150 => "Thumbwheel",
        0x2201 => "Adjustable DPI",
        0x40A3 => "Fn inversion",
        0x4220 => "Lock key state",
        0x4521 => "Disable keys",
        0x4531 => "Multi-platform",
        0x8100 => "Onboard profiles",
        _ => return None,
    })
}

/// Feature type flags returned with each feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FeatureFlags(pub u8);

impl FeatureFlags {
    pub fn obsolete(self) -> bool {
        self.0 & 0x80 != 0
    }
    pub fn hidden(self) -> bool {
        self.0 & 0x40 != 0
    }
    pub fn engineering(self) -> bool {
        self.0 & 0x20 != 0
    }
}

/// One entry of a device's feature table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureInfo {
    pub index: u8,
    pub id: u16,
    pub flags: FeatureFlags,
    pub version: u8,
}
