//! Unsolicited messages sent by receivers and devices.
//!
//! Layouts observed on real hardware are documented in `docs/protocolo.md`.

use crate::message::{FunctionCall, Message, ReportKind};

/// HID++ 1.0 sub-ID of the receiver "device connection" notification.
pub const CONNECTION_SUB_ID: u8 = 0x41;
/// Bit of the first connection parameter set when the radio link is lost.
const LINK_LOST: u8 = 0x40;

/// A receiver reports that a paired device connected or disconnected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connection {
    /// Receiver slot of the device.
    pub index: u8,
    pub link_up: bool,
    /// Wireless product ID.
    pub wpid: u16,
}

/// A device announces that it is leaving for another host (Easy-Switch key
/// pressed). It is sent before the device drops off this host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostChange {
    pub index: u8,
    /// Target host, 0-based.
    pub target: u8,
}

/// Parses a HID++ 1.0 device connection notification (sub-ID `0x41`).
pub fn parse_connection(msg: &Message) -> Option<Connection> {
    if msg.kind() != ReportKind::Short
        || msg.sub_id() != CONNECTION_SUB_ID
        || msg.device_index() == crate::message::RECEIVER_INDEX
    {
        return None;
    }
    let p = msg.params();
    Some(Connection {
        index: msg.device_index(),
        link_up: p[0] & LINK_LOST == 0,
        wpid: u16::from_le_bytes([p[1], p[2]]),
    })
}

/// Parses a Change Host (`0x1814`) event. `change_host_index` is the
/// feature index of Change Host on the device that sent `msg`.
pub fn parse_host_change(msg: &Message, change_host_index: u8) -> Option<HostChange> {
    let (function, sw_id) = FunctionCall::split_byte(msg.address());
    if msg.kind() == ReportKind::Short
        || msg.sub_id() != change_host_index
        || function != 0
        || sw_id != 0
    {
        return None;
    }
    Some(HostChange {
        index: msg.device_index(),
        target: msg.params()[1],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Message {
        let mut v = bytes.to_vec();
        if v[0] == 0x11 {
            v.resize(20, 0);
        }
        Message::decode(&v).unwrap()
    }

    #[test]
    fn parses_link_lost_and_link_up_from_real_capture() {
        assert_eq!(
            parse_connection(&decode(&[0x10, 0x01, 0x41, 0x10, 0x41, 0x78, 0xb3])),
            Some(Connection {
                index: 1,
                link_up: false,
                wpid: 0xB378
            })
        );
        assert_eq!(
            parse_connection(&decode(&[0x10, 0x01, 0x41, 0x10, 0x01, 0x78, 0xb3])),
            Some(Connection {
                index: 1,
                link_up: true,
                wpid: 0xB378
            })
        );
    }

    #[test]
    fn connection_ignores_other_messages() {
        // Ping reply of the receiver and a long report with sub-ID 0x41.
        assert_eq!(
            parse_connection(&decode(&[0x10, 0xFF, 0x81, 0x02, 0x00, 0x02, 0x00])),
            None
        );
        assert_eq!(parse_connection(&decode(&[0x11, 0x01, 0x41, 0x00])), None);
    }

    #[test]
    fn parses_host_change_from_real_capture() {
        // Easy-Switch 2 pressed on the MX Keys S (Change Host at index 0x0a).
        assert_eq!(
            parse_host_change(&decode(&[0x11, 0x01, 0x0a, 0x00, 0x00, 0x01]), 0x0a),
            Some(HostChange {
                index: 1,
                target: 1
            })
        );
    }

    #[test]
    fn host_change_ignores_replies_and_other_features() {
        // Our own getHostInfo reply (sw_id 0x0a) is not an event.
        assert_eq!(
            parse_host_change(&decode(&[0x11, 0x01, 0x0a, 0x0a, 0x03, 0x00]), 0x0a),
            None
        );
        // Battery event at another feature index.
        assert_eq!(
            parse_host_change(&decode(&[0x11, 0x01, 0x08, 0x00, 0x64, 0x08]), 0x0a),
            None
        );
        // Short report.
        assert_eq!(
            parse_host_change(&decode(&[0x10, 0x01, 0x0a, 0x00, 0x00, 0x01, 0x00]), 0x0a),
            None
        );
    }
}
