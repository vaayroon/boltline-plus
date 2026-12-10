//! Error types for the HID++ library.

use crate::message::ReportKind;

/// Top-level error returned by the library.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("HID transport error: {0}")]
    Transport(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("no reply within {0:?}")]
    Timeout(std::time::Duration),
    #[error("device does not support HID++ feature {0:#06x}")]
    UnsupportedFeature(u16),
    #[error("unexpected reply: {0}")]
    UnexpectedReply(String),
    #[error("nothing to watch: no receiver with devices to keep in sync")]
    NothingToWatch,
}

impl Error {
    /// Wraps a platform transport error.
    pub fn transport(err: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Transport(Box::new(err))
    }

    /// The receiver says the device is not connected to it (switched to
    /// another computer, asleep or off): expected, not a fault.
    pub fn is_device_away(&self) -> bool {
        matches!(
            self,
            Self::Protocol(ProtocolError::Hidpp10 {
                code: Hidpp10ErrorCode::ConnectFail,
                ..
            })
        )
    }
}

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

    #[test]
    fn device_away_is_only_a_receiver_connect_failure() {
        let away = Error::Protocol(ProtocolError::Hidpp10 {
            sub_id: 0x00,
            address: 0x0A,
            code: Hidpp10ErrorCode::ConnectFail,
        });
        let invalid = Error::Protocol(ProtocolError::Hidpp10 {
            sub_id: 0x83,
            address: 0xB5,
            code: Hidpp10ErrorCode::InvalidValue,
        });
        assert!(away.is_device_away());
        assert!(!invalid.is_device_away());
        assert!(!Error::Timeout(std::time::Duration::from_secs(1)).is_device_away());
    }
}
