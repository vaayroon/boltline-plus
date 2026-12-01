//! Error types for the HID++ library.

use crate::message::ReportKind;

/// A raw report could not be decoded, or a message could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("empty report")]
    Empty,
    #[error("report ID {0:#04x} is not an HID++ report")]
    UnknownReportId(u8),
    #[error("{kind:?} report needs {} bytes, got {len}", kind.report_len())]
    Truncated { kind: ReportKind, len: usize },
    #[error("{kind:?} report carries at most {} parameter bytes, got {len}", kind.params_len())]
    ParamsTooLong { kind: ReportKind, len: usize },
}

/// Error reply sent by a receiver or device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("HID++ 1.0 error {code:?} (sub-ID {sub_id:#04x}, address {address:#04x})")]
    Hidpp10 {
        sub_id: u8,
        address: u8,
        code: Hidpp10ErrorCode,
    },
    #[error(
        "HID++ 2.0 error {code:?} (feature index {feature_index:#04x}, function {function}, sw_id {sw_id})"
    )]
    Hidpp20 {
        feature_index: u8,
        function: u8,
        sw_id: u8,
        code: Hidpp20ErrorCode,
    },
}

/// HID++ 1.0 error codes (receiver registers and legacy devices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hidpp10ErrorCode {
    Success,
    InvalidSubId,
    InvalidAddress,
    InvalidValue,
    ConnectFail,
    TooManyDevices,
    AlreadyExists,
    Busy,
    UnknownDevice,
    ResourceError,
    RequestUnavailable,
    InvalidParamValue,
    WrongPinCode,
    Other(u8),
}

impl From<u8> for Hidpp10ErrorCode {
    fn from(code: u8) -> Self {
        match code {
            0x00 => Self::Success,
            0x01 => Self::InvalidSubId,
            0x02 => Self::InvalidAddress,
            0x03 => Self::InvalidValue,
            0x04 => Self::ConnectFail,
            0x05 => Self::TooManyDevices,
            0x06 => Self::AlreadyExists,
            0x07 => Self::Busy,
            0x08 => Self::UnknownDevice,
            0x09 => Self::ResourceError,
            0x0A => Self::RequestUnavailable,
            0x0B => Self::InvalidParamValue,
            0x0C => Self::WrongPinCode,
            other => Self::Other(other),
        }
    }
}

/// HID++ 2.0 error codes (feature-based devices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hidpp20ErrorCode {
    NoError,
    Unknown,
    InvalidArgument,
    OutOfRange,
    HardwareError,
    LogitechInternal,
    InvalidFeatureIndex,
    InvalidFunctionId,
    Busy,
    Unsupported,
    Other(u8),
}

impl From<u8> for Hidpp20ErrorCode {
    fn from(code: u8) -> Self {
        match code {
            0x00 => Self::NoError,
            0x01 => Self::Unknown,
            0x02 => Self::InvalidArgument,
            0x03 => Self::OutOfRange,
            0x04 => Self::HardwareError,
            0x05 => Self::LogitechInternal,
            0x06 => Self::InvalidFeatureIndex,
            0x07 => Self::InvalidFunctionId,
            0x08 => Self::Busy,
            0x09 => Self::Unsupported,
            other => Self::Other(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_and_unknown_error_codes() {
        assert_eq!(
            Hidpp10ErrorCode::from(0x08),
            Hidpp10ErrorCode::UnknownDevice
        );
        assert_eq!(Hidpp10ErrorCode::from(0x42), Hidpp10ErrorCode::Other(0x42));
        assert_eq!(Hidpp20ErrorCode::from(0x09), Hidpp20ErrorCode::Unsupported);
        assert_eq!(Hidpp20ErrorCode::from(0x42), Hidpp20ErrorCode::Other(0x42));
    }
}
