//! Messages exchanged inside the encrypted link, encoded as JSON.

use serde::{Deserialize, Serialize};

use crate::Error;

/// Version of the message set; bumped on incompatible changes.
pub const PROTOCOL_VERSION: u32 = 1;

/// One message between daemons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    /// First message after the handshake.
    Hello {
        version: u32,
        listen_port: u16,
        /// Receivers of this computer (6-byte identities from the devices'
        /// host descriptors, hex), so the peer can find the channel that
        /// leads here.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        receivers: Vec<String>,
        /// Channel each connected device uses to reach this computer.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        routes: Vec<Route>,
    },
    Ping,
    Pong,
    /// Pairing, connecting side: commitment to its random value (hex).
    PairCommit {
        digest: String,
    },
    /// Pairing, waiting side: its random value (hex).
    PairNonce {
        nonce: String,
    },
    /// Pairing, connecting side: the committed random value (hex).
    PairReveal {
        nonce: String,
    },
    /// This computer's receivers changed (same content as in `Hello`).
    Receivers {
        receivers: Vec<String>,
        #[serde(default)]
        routes: Vec<Route>,
    },
    /// The pointer is coming to the receiver of this message through the
    /// edge facing the sender, at `position` along it (0..=10000). `id`
    /// pairs it with its answer.
    Enter {
        id: u32,
        position: u16,
    },
    /// Answer to the `Enter` with the same `id`: the pointer is placed, the
    /// sender may switch the devices.
    Entered {
        id: u32,
    },
}

/// The Easy-Switch channel (1-based) a device uses to reach the computer
/// that reports it, seen while the device is connected there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub device: String,
    pub channel: u8,
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("messages always serialize")
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        serde_json::from_slice(bytes).map_err(|e| Error::Protocol(format!("bad message: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_uses_a_type_tag() {
        let hello = Message::Hello {
            version: PROTOCOL_VERSION,
            listen_port: 58710,
            receivers: vec![],
            routes: vec![],
        };
        assert_eq!(
            String::from_utf8(hello.encode()).unwrap(),
            r#"{"type":"hello","version":1,"listen_port":58710}"#
        );
        assert_eq!(Message::decode(&hello.encode()).unwrap(), hello);
        assert_eq!(
            Message::decode(br#"{"type":"ping"}"#).unwrap(),
            Message::Ping
        );
        assert_eq!(
            Message::decode(br#"{"type":"enter","id":7,"position":5005}"#).unwrap(),
            Message::Enter {
                id: 7,
                position: 5005
            }
        );
        assert_eq!(
            Message::decode(
                br#"{"type":"hello","version":1,"listen_port":1,"receivers":["1bea038854e8"]}"#
            )
            .unwrap(),
            Message::Hello {
                version: 1,
                listen_port: 1,
                receivers: vec!["1bea038854e8".into()],
                routes: vec![]
            }
        );
        assert!(matches!(
            Message::decode(br#"{"type":"teleport"}"#),
            Err(Error::Protocol(_))
        ));
    }
}
