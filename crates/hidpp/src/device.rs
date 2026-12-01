//! Device reachability through the HID++ 2.0 root feature ping.

use crate::channel::Channel;
use crate::error::{Error, Hidpp10ErrorCode, ProtocolError};
use crate::message::{FunctionCall, Message};
use crate::transport::Transport;

/// Root feature is always at index 0.
pub const ROOT_FEATURE_INDEX: u8 = 0x00;
const ROOT_GET_PROTOCOL_VERSION: u8 = 1;
const PING_DATA: u8 = 0x5A;
/// Software ID used by this library for its requests.
pub const SW_ID: u8 = 0x0A;

/// HID++ protocol version reported by a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolVersion {
    pub major: u8,
    pub minor: u8,
}

impl std::fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Result of pinging a device index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// The device answered: it speaks HID++ 2.0 or later.
    Online(ProtocolVersion),
    /// Nothing answered at that index (empty slot, device off or out of range).
    Unreachable,
    /// The target only speaks HID++ 1.0 (e.g. the receiver itself).
    Hidpp10Only,
}

/// Pings `device_index`. A device that is asleep may miss the first ping
/// while it reconnects, so a timeout is retried once.
pub fn ping<T: Transport>(channel: &mut Channel<T>, device_index: u8) -> Result<Presence, Error> {
    let call = FunctionCall::new(ROOT_GET_PROTOCOL_VERSION, SW_ID).expect("valid call");
    let req = Message::feature_request(device_index, ROOT_FEATURE_INDEX, call, &[0, 0, PING_DATA])?;
    let mut retried = false;
    loop {
        return match channel.request(&req) {
            Ok(reply) => Ok(Presence::Online(ProtocolVersion {
                major: reply.params()[0],
                minor: reply.params()[1],
            })),
            Err(Error::Protocol(ProtocolError::Hidpp10 { code, .. })) => Ok(match code {
                Hidpp10ErrorCode::InvalidSubId => Presence::Hidpp10Only,
                _ => Presence::Unreachable,
            }),
            Err(Error::Timeout(_)) if !retried => {
                tracing::debug!(
                    device_index,
                    "ping timed out, retrying (device may be asleep)"
                );
                retried = true;
                continue;
            }
            Err(Error::Timeout(_)) => Ok(Presence::Unreachable),
            Err(e) => Err(e),
        };
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::channel::tests::MockTransport;

    fn channel(reads: Vec<Vec<u8>>) -> Channel<MockTransport> {
        let mut mock = MockTransport::default();
        mock.reads.extend(reads);
        Channel::new(mock).with_timeout(Duration::from_millis(10))
    }

    #[test]
    fn online_device_reports_protocol_version() {
        let mut reply = vec![0x11, 0x01, 0x00, 0x1A, 0x04, 0x05, 0x5A];
        reply.resize(20, 0);
        let mut ch = channel(vec![reply]);

        assert_eq!(
            ping(&mut ch, 1).unwrap(),
            Presence::Online(ProtocolVersion { major: 4, minor: 5 })
        );
        assert_eq!(
            ch.transport().written,
            vec![vec![0x10, 0x01, 0x00, 0x1A, 0x00, 0x00, 0x5A]]
        );
    }

    #[test]
    fn empty_slot_is_unreachable() {
        let mut ch = channel(vec![vec![0x10, 0x02, 0x8F, 0x00, 0x1A, 0x09, 0x00]]);
        assert_eq!(ping(&mut ch, 2).unwrap(), Presence::Unreachable);
    }

    #[test]
    fn receiver_is_hidpp10_only() {
        let mut ch = channel(vec![vec![0x10, 0xFF, 0x8F, 0x00, 0x1A, 0x01, 0x00]]);
        assert_eq!(ping(&mut ch, 0xFF).unwrap(), Presence::Hidpp10Only);
    }

    #[test]
    fn timeout_is_retried_once_then_unreachable() {
        let mut ch = channel(vec![]);
        assert_eq!(ping(&mut ch, 1).unwrap(), Presence::Unreachable);
        assert_eq!(ch.transport().written.len(), 2);
    }
}
