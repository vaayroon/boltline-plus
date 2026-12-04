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
    /// Part of the sender's clipboard: `data` (base64) holds the bytes
    /// starting at `offset` of content of `total` bytes and type `mime`.
    /// Parts of one content share `id` and arrive in order.
    Clip {
        id: u32,
        mime: String,
        total: u32,
        offset: u32,
        data: String,
    },
}

/// Clipboard text type.
pub const CLIP_TEXT: &str = "text/plain;charset=utf-8";
/// Clipboard image type.
pub const CLIP_PNG: &str = "image/png";
/// Raw bytes per [`Message::Clip`] part: base64 and JSON keep the message
/// under the 65535-byte frame.
pub const CLIP_CHUNK: usize = 45_000;

/// Largest clipboard content accepted for `mime`; `None` for types that are
/// not accepted at all.
pub fn clip_limit(mime: &str) -> Option<usize> {
    match mime {
        CLIP_TEXT => Some(1 << 20),
        CLIP_PNG => Some(16 << 20),
        _ => None,
    }
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const INVALID: u8 = 0xff;
/// Value of each byte in [`BASE64`], [`INVALID`] for the others: one lookup
/// per character (images are up to 22M characters).
const BASE64_VALUE: [u8; 256] = {
    let mut table = [INVALID; 256];
    let mut i = 0;
    while i < 64 {
        table[BASE64[i] as usize] = i as u8;
        i += 1;
    }
    table
};

/// Standard base64 with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for group in data.chunks(3) {
        let b = [
            group[0],
            *group.get(1).unwrap_or(&0),
            *group.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= group.len() {
                out.push(char::from(BASE64[(n >> (18 - 6 * i) & 0x3f) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Decodes [`base64_encode`] output; `None` on anything else.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let groups = bytes.len() / 4;
    for (g, group) in bytes.chunks(4).enumerate() {
        // Padding only at the end of the last group, at most two.
        let pad = group.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && g + 1 != groups) {
            return None;
        }
        let mut n = 0u32;
        for &c in &group[..4 - pad] {
            let v = BASE64_VALUE[usize::from(c)];
            if v == INVALID {
                return None;
            }
            n = n << 6 | u32::from(v);
        }
        n <<= 6 * pad as u32;
        let decoded = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&decoded[..3 - pad]);
    }
    Some(out)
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
        assert_eq!(
            Message::decode(
                br#"{"type":"clip","id":1,"mime":"image/png","total":3,"offset":0,"data":"AAEC"}"#
            )
            .unwrap(),
            Message::Clip {
                id: 1,
                mime: CLIP_PNG.into(),
                total: 3,
                offset: 0,
                data: "AAEC".into()
            }
        );
        assert!(matches!(
            Message::decode(br#"{"type":"teleport"}"#),
            Err(Error::Protocol(_))
        ));
    }

    #[test]
    fn base64_matches_the_standard_vectors() {
        for (raw, b64) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("hola", "aG9sYQ=="),
        ] {
            assert_eq!(base64_encode(raw.as_bytes()), b64);
            assert_eq!(base64_decode(b64).unwrap(), raw.as_bytes());
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(base64_decode(&base64_encode(&all)).unwrap(), all);
        for bad in ["Zg=", "Z===", "Zm9v!", "Zg==Zg==", "=Zg="] {
            assert_eq!(base64_decode(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_text_and_png_are_accepted_with_their_limits() {
        assert_eq!(clip_limit(CLIP_TEXT), Some(1 << 20));
        assert_eq!(clip_limit(CLIP_PNG), Some(16 << 20));
        assert_eq!(clip_limit("text/html"), None);
        // A full part fits in one frame.
        let part = Message::Clip {
            id: u32::MAX,
            mime: CLIP_TEXT.into(),
            total: u32::MAX,
            offset: u32::MAX,
            data: base64_encode(&[0xff; CLIP_CHUNK]),
        };
        assert!(part.encode().len() <= 65535 - 16);
    }
}
