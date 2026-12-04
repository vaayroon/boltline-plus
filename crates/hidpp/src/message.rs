//! HID++ report framing.
//!
//! Every HID++ message starts with a 4-byte header followed by parameters:
//!
//! | byte | meaning                                                         |
//! |------|-----------------------------------------------------------------|
//! | 0    | report ID: `0x10` short, `0x11` long, `0x12` very long          |
//! | 1    | device index: `0xFF` receiver/direct device, `1..=6` paired slot |
//! | 2    | HID++ 1.0 sub-ID, or HID++ 2.0 feature index                    |
//! | 3    | HID++ 1.0 register address, or HID++ 2.0 `function << 4 \| sw_id` |
//!
//! This module only encodes and decodes bytes; it performs no I/O.

use crate::error::{DecodeError, Hidpp10ErrorCode, Hidpp20ErrorCode, ProtocolError};

/// Device index addressing the receiver itself, or a directly connected device
/// (USB cable or Bluetooth).
pub const RECEIVER_INDEX: u8 = 0xFF;

/// HID++ 1.0 sub-ID used by error replies.
pub const HIDPP10_ERROR_SUB_ID: u8 = 0x8F;

/// HID++ 2.0 feature index used by error replies.
pub const HIDPP20_ERROR_FEATURE_INDEX: u8 = 0xFF;

/// Size of the header shared by every report kind.
pub const HEADER_LEN: usize = 4;

/// HID++ 1.0 "read long register" sub-ID.
pub(crate) const READ_LONG_REGISTER: u8 = 0x83;
/// Receiver information register; its pages echo the page number.
pub(crate) const REG_RECEIVER_INFO: u8 = 0xB5;

const MAX_PARAMS_LEN: usize = ReportKind::VeryLong.report_len() - HEADER_LEN;

/// HID++ report kinds, identified by their HID report ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReportKind {
    /// Report `0x10`, 7 bytes, 3 parameter bytes.
    Short,
    /// Report `0x11`, 20 bytes, 16 parameter bytes.
    Long,
    /// Report `0x12`, 64 bytes, 60 parameter bytes.
    VeryLong,
}

impl ReportKind {
    /// HID report ID that identifies this kind on the wire.
    pub const fn report_id(self) -> u8 {
        match self {
            Self::Short => 0x10,
            Self::Long => 0x11,
            Self::VeryLong => 0x12,
        }
    }

    /// Total report length in bytes, including the report ID.
    pub const fn report_len(self) -> usize {
        match self {
            Self::Short => 7,
            Self::Long => 20,
            Self::VeryLong => 64,
        }
    }

    /// Number of parameter bytes after the header.
    pub const fn params_len(self) -> usize {
        self.report_len() - HEADER_LEN
    }

    /// Kind for a given report ID, if it is an HID++ report.
    pub const fn from_report_id(id: u8) -> Option<Self> {
        match id {
            0x10 => Some(Self::Short),
            0x11 => Some(Self::Long),
            0x12 => Some(Self::VeryLong),
            _ => None,
        }
    }

    /// Smallest request kind able to carry `len` parameter bytes.
    pub const fn for_params(len: usize) -> Option<Self> {
        if len <= Self::Short.params_len() {
            Some(Self::Short)
        } else if len <= Self::Long.params_len() {
            Some(Self::Long)
        } else if len <= Self::VeryLong.params_len() {
            Some(Self::VeryLong)
        } else {
            None
        }
    }
}

/// HID++ 2.0 function call address: a function ID (`0..=15`) plus a software
/// ID (`1..=15`) that lets the host match replies to its own requests.
///
/// Software ID `0` is reserved for device notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FunctionCall {
    function: u8,
    sw_id: u8,
}

impl FunctionCall {
    /// Builds a call address. Returns `None` when `function > 15` or
    /// `sw_id` is not in `1..=15`.
    pub const fn new(function: u8, sw_id: u8) -> Option<Self> {
        if function > 0x0F || sw_id == 0 || sw_id > 0x0F {
            None
        } else {
            Some(Self { function, sw_id })
        }
    }

    /// Function ID within the feature.
    pub const fn function(self) -> u8 {
        self.function
    }

    /// Software ID.
    pub const fn sw_id(self) -> u8 {
        self.sw_id
    }

    /// Encodes the call into header byte 3.
    pub const fn to_byte(self) -> u8 {
        (self.function << 4) | self.sw_id
    }

    /// Splits header byte 3 into `(function, sw_id)`.
    pub const fn split_byte(byte: u8) -> (u8, u8) {
        (byte >> 4, byte & 0x0F)
    }
}

/// A decoded or to-be-encoded HID++ message.
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    kind: ReportKind,
    device_index: u8,
    sub_id: u8,
    address: u8,
    params: [u8; MAX_PARAMS_LEN],
}

impl Message {
    /// Builds a message of the given kind. `params` shorter than the kind's
    /// capacity are zero-padded.
    pub fn new(
        kind: ReportKind,
        device_index: u8,
        sub_id: u8,
        address: u8,
        params: &[u8],
    ) -> Result<Self, DecodeError> {
        if params.len() > kind.params_len() {
            return Err(DecodeError::ParamsTooLong {
                kind,
                len: params.len(),
            });
        }
        let mut buf = [0u8; MAX_PARAMS_LEN];
        buf[..params.len()].copy_from_slice(params);
        Ok(Self {
            kind,
            device_index,
            sub_id,
            address,
            params: buf,
        })
    }

    /// Builds an HID++ 2.0 feature request, choosing the smallest report kind
    /// that fits `params`.
    pub fn feature_request(
        device_index: u8,
        feature_index: u8,
        call: FunctionCall,
        params: &[u8],
    ) -> Result<Self, DecodeError> {
        let kind = ReportKind::for_params(params.len()).ok_or(DecodeError::ParamsTooLong {
            kind: ReportKind::VeryLong,
            len: params.len(),
        })?;
        Self::new(kind, device_index, feature_index, call.to_byte(), params)
    }

    /// Decodes a raw report as read from the HID device, report ID included.
    ///
    /// Reports longer than their kind are accepted and truncated, because
    /// some platforms pad input reports to the largest report size.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let id = *bytes.first().ok_or(DecodeError::Empty)?;
        let kind = ReportKind::from_report_id(id).ok_or(DecodeError::UnknownReportId(id))?;
        if bytes.len() < kind.report_len() {
            return Err(DecodeError::Truncated {
                kind,
                len: bytes.len(),
            });
        }
        Self::new(
            kind,
            bytes[1],
            bytes[2],
            bytes[3],
            &bytes[HEADER_LEN..kind.report_len()],
        )
    }

    /// Encodes the message into a report ready to be written, report ID included.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.kind.report_len());
        out.extend_from_slice(&[
            self.kind.report_id(),
            self.device_index,
            self.sub_id,
            self.address,
        ]);
        out.extend_from_slice(self.params());
        out
    }

    /// Report kind.
    pub fn kind(&self) -> ReportKind {
        self.kind
    }

    /// Device index (header byte 1).
    pub fn device_index(&self) -> u8 {
        self.device_index
    }

    /// HID++ 1.0 sub-ID or HID++ 2.0 feature index (header byte 2).
    pub fn sub_id(&self) -> u8 {
        self.sub_id
    }

    /// HID++ 1.0 register address or HID++ 2.0 function/software ID (header byte 3).
    pub fn address(&self) -> u8 {
        self.address
    }

    /// Parameter bytes; length depends on the report kind.
    pub fn params(&self) -> &[u8] {
        &self.params[..self.kind.params_len()]
    }

    /// Returns the protocol error carried by this message, if it is an
    /// HID++ 1.0 or HID++ 2.0 error reply.
    pub fn protocol_error(&self) -> Option<ProtocolError> {
        let p = self.params();
        match (self.kind, self.sub_id) {
            (ReportKind::Short, HIDPP10_ERROR_SUB_ID) => Some(ProtocolError::Hidpp10 {
                sub_id: self.address,
                address: p[0],
                code: Hidpp10ErrorCode::from(p[1]),
            }),
            (ReportKind::Long | ReportKind::VeryLong, HIDPP20_ERROR_FEATURE_INDEX) => {
                let (function, sw_id) = FunctionCall::split_byte(p[0]);
                Some(ProtocolError::Hidpp20 {
                    feature_index: self.address,
                    function,
                    sw_id,
                    code: Hidpp20ErrorCode::from(p[1]),
                })
            }
            _ => None,
        }
    }

    /// True when `self` is the reply (success or error) to `request`.
    ///
    /// Replies may use a different report kind than the request: devices
    /// often answer a short request with a long report.
    pub fn answers(&self, request: &Message) -> bool {
        if self.device_index != request.device_index {
            return false;
        }
        if self.sub_id == request.sub_id && self.address == request.address {
            // Receiver info pages echo the page asked for. Every program
            // reading the receiver sees every reply, so check it.
            if self.sub_id == READ_LONG_REGISTER && self.address == REG_RECEIVER_INFO {
                return self.params[0] == request.params[0];
            }
            return true;
        }
        match self.protocol_error() {
            Some(ProtocolError::Hidpp10 {
                sub_id, address, ..
            }) => sub_id == request.sub_id && address == request.address,
            Some(ProtocolError::Hidpp20 {
                feature_index,
                function,
                sw_id,
                ..
            }) => {
                feature_index == request.sub_id
                    && FunctionCall::split_byte(request.address) == (function, sw_id)
            }
            None => false,
        }
    }
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Message({:?} dev={:#04x} sub={:#04x} addr={:#04x} params=",
            self.kind, self.device_index, self.sub_id, self.address
        )?;
        for b in self.params() {
            write!(f, "{b:02x}")?;
        }
        write!(f, ")")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(function: u8, sw_id: u8) -> FunctionCall {
        FunctionCall::new(function, sw_id).unwrap()
    }

    #[test]
    fn report_kind_sizes_match_spec() {
        assert_eq!(ReportKind::Short.report_len(), 7);
        assert_eq!(ReportKind::Long.report_len(), 20);
        assert_eq!(ReportKind::VeryLong.report_len(), 64);
        assert_eq!(ReportKind::Short.params_len(), 3);
        assert_eq!(ReportKind::Long.params_len(), 16);
        assert_eq!(ReportKind::from_report_id(0x11), Some(ReportKind::Long));
        assert_eq!(ReportKind::from_report_id(0x01), None);
    }

    #[test]
    fn function_call_packs_function_and_sw_id() {
        assert_eq!(call(0x1, 0xA).to_byte(), 0x1A);
        assert_eq!(FunctionCall::split_byte(0x1A), (0x1, 0xA));
        assert_eq!(FunctionCall::new(0x10, 1), None);
        assert_eq!(FunctionCall::new(0, 0), None);
        assert_eq!(FunctionCall::new(0, 0x10), None);
    }

    #[test]
    fn encodes_short_root_get_feature_request() {
        // Root (index 0x00), function 0 getFeature(0x0001), sw_id 0xA, device 1.
        let msg = Message::feature_request(1, 0x00, call(0, 0xA), &[0x00, 0x01]).unwrap();
        assert_eq!(msg.kind(), ReportKind::Short);
        assert_eq!(msg.encode(), vec![0x10, 0x01, 0x00, 0x0A, 0x00, 0x01, 0x00]);
    }

    #[test]
    fn feature_request_switches_to_long_when_params_exceed_short() {
        let msg = Message::feature_request(2, 0x05, call(1, 1), &[0u8; 4]).unwrap();
        assert_eq!(msg.kind(), ReportKind::Long);
        assert_eq!(msg.encode().len(), 20);
    }

    #[test]
    fn rejects_params_longer_than_kind() {
        let err = Message::new(ReportKind::Short, 1, 0, 0, &[0u8; 4]).unwrap_err();
        assert_eq!(
            err,
            DecodeError::ParamsTooLong {
                kind: ReportKind::Short,
                len: 4
            }
        );
        assert!(Message::feature_request(1, 0, call(0, 1), &[0u8; 61]).is_err());
    }

    #[test]
    fn decodes_long_report_and_round_trips() {
        let raw = [
            0x11, 0x02, 0x00, 0x0A, 0x05, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let msg = Message::decode(&raw).unwrap();
        assert_eq!(msg.kind(), ReportKind::Long);
        assert_eq!(msg.device_index(), 0x02);
        assert_eq!(msg.sub_id(), 0x00);
        assert_eq!(msg.address(), 0x0A);
        assert_eq!(msg.params()[0], 0x05);
        assert_eq!(msg.encode(), raw.to_vec());
    }

    #[test]
    fn decode_truncates_padded_reports() {
        let mut raw = vec![0x10, 0xFF, 0x81, 0x02, 0x00, 0x03, 0x00];
        raw.resize(20, 0xEE);
        let msg = Message::decode(&raw).unwrap();
        assert_eq!(msg.kind(), ReportKind::Short);
        assert_eq!(msg.encode(), raw[..7].to_vec());
    }

    #[test]
    fn decode_rejects_invalid_input() {
        assert_eq!(Message::decode(&[]), Err(DecodeError::Empty));
        assert_eq!(
            Message::decode(&[0x01, 0, 0, 0]),
            Err(DecodeError::UnknownReportId(0x01))
        );
        assert_eq!(
            Message::decode(&[0x11, 0x01, 0x00]),
            Err(DecodeError::Truncated {
                kind: ReportKind::Long,
                len: 3
            })
        );
    }

    #[test]
    fn decodes_hidpp10_error_and_matches_request() {
        // Read register 0xB5 on the receiver failed with "invalid address".
        let request = Message::new(ReportKind::Short, RECEIVER_INDEX, 0x83, 0xB5, &[]).unwrap();
        let reply = Message::decode(&[0x10, 0xFF, 0x8F, 0x83, 0xB5, 0x02, 0x00]).unwrap();
        assert_eq!(
            reply.protocol_error(),
            Some(ProtocolError::Hidpp10 {
                sub_id: 0x83,
                address: 0xB5,
                code: Hidpp10ErrorCode::InvalidAddress,
            })
        );
        assert!(reply.answers(&request));
    }

    #[test]
    fn decodes_hidpp20_error_and_matches_request() {
        let request = Message::feature_request(1, 0x09, call(1, 0xA), &[]).unwrap();
        let mut raw = vec![0x11, 0x01, 0xFF, 0x09, 0x1A, 0x07];
        raw.resize(20, 0);
        let reply = Message::decode(&raw).unwrap();
        assert_eq!(
            reply.protocol_error(),
            Some(ProtocolError::Hidpp20 {
                feature_index: 0x09,
                function: 1,
                sw_id: 0xA,
                code: Hidpp20ErrorCode::InvalidFunctionId,
            })
        );
        assert!(reply.answers(&request));
    }

    #[test]
    fn long_reply_answers_short_request() {
        let request = Message::feature_request(1, 0x00, call(0, 0xA), &[0x00, 0x05]).unwrap();
        let mut raw = vec![0x11, 0x01, 0x00, 0x0A, 0x03, 0x00, 0x00];
        raw.resize(20, 0);
        let reply = Message::decode(&raw).unwrap();
        assert_eq!(reply.protocol_error(), None);
        assert!(reply.answers(&request));
    }

    #[test]
    fn receiver_info_reply_for_another_page_does_not_match() {
        // Two programs reading the same receiver see each other's replies:
        // a page 0x53 reply must not answer a request for page 0x54.
        let request = Message::new(ReportKind::Short, 0xFF, 0x83, 0xB5, &[0x54]).unwrap();
        let mut raw = vec![0x11, 0xFF, 0x83, 0xB5, 0x53, 0x02, 0x34];
        raw.resize(20, 0);
        let other_page = Message::decode(&raw).unwrap();
        raw[4] = 0x54;
        let same_page = Message::decode(&raw).unwrap();
        assert!(!other_page.answers(&request));
        assert!(same_page.answers(&request));
        // Other registers do not echo their parameters.
        let state = Message::new(ReportKind::Short, 0xFF, 0x81, 0x02, &[]).unwrap();
        let reply = Message::decode(&[0x10, 0xFF, 0x81, 0x02, 0x00, 0x02, 0x00]).unwrap();
        assert!(reply.answers(&state));
    }

    #[test]
    fn reply_from_other_device_or_sw_id_does_not_match() {
        let request = Message::feature_request(1, 0x00, call(0, 0xA), &[]).unwrap();
        let other_device = Message::decode(&[0x10, 0x02, 0x00, 0x0A, 0, 0, 0]).unwrap();
        let other_sw_id = Message::decode(&[0x10, 0x01, 0x00, 0x0B, 0, 0, 0]).unwrap();
        let notification = Message::decode(&[0x10, 0x01, 0x00, 0x00, 0, 0, 0]).unwrap();
        assert!(!other_device.answers(&request));
        assert!(!other_sw_id.answers(&request));
        assert!(!notification.answers(&request));
    }
}
