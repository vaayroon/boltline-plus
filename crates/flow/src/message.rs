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
        assert!(matches!(
            Message::decode(br#"{"type":"teleport"}"#),
            Err(Error::Protocol(_))
        ));
    }
}
