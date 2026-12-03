//! Noise-protected link over any byte stream (TCP in practice).
//!
//! Frames: 2-byte big-endian length, then one Noise message. The handshake is
//! `Noise_XX_25519_ChaChaPoly_BLAKE2s`: both sides learn each other's static
//! public key. With a pinned key, any other peer is rejected; without one
//! (pairing), both sides show a code derived from the handshake hash for the
//! user to compare.

use std::io::{Read, Write};

use crate::Error;
use crate::message::Message;

/// Noise pattern and primitives used by the link.
pub const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
/// Largest Noise message.
const MAX_FRAME: usize = 65535;

/// A static X25519 key pair.
#[derive(Clone, PartialEq, Eq)]
pub struct Keypair {
    pub private: Vec<u8>,
    pub public: Vec<u8>,
}

impl std::fmt::Debug for Keypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the private key.
        write!(f, "Keypair {{ public: {} }}", hex(&self.public))
    }
}

/// Generates a new static key pair.
pub fn generate_keypair() -> Result<Keypair, Error> {
    let k = snow::Builder::new(params()).generate_keypair()?;
    Ok(Keypair {
        private: k.private,
        public: k.public,
    })
}

fn params() -> snow::params::NoiseParams {
    NOISE_PARAMS.parse().expect("valid Noise parameters")
}

/// Side of the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Initiator,
    Responder,
}

/// An established, encrypted link.
pub struct Link<S> {
    stream: S,
    transport: snow::TransportState,
    /// Static public key of the other side.
    pub remote_key: Vec<u8>,
    /// 6-digit code derived from the handshake hash; equal on both sides.
    pub code: String,
}

/// Runs the handshake on `stream`. With `pinned`, fails with
/// [`Error::UnknownPeer`] unless the remote static key equals it.
pub fn handshake<S: Read + Write>(
    stream: S,
    role: Role,
    keys: &Keypair,
    pinned: Option<&[u8]>,
) -> Result<Link<S>, Error> {
    let mut stream = stream;
    let builder = snow::Builder::new(params()).local_private_key(&keys.private)?;
    let mut hs = match role {
        Role::Initiator => builder.build_initiator()?,
        Role::Responder => builder.build_responder()?,
    };
    let mut buf = vec![0u8; MAX_FRAME];
    let mut payload = vec![0u8; MAX_FRAME];
    while !hs.is_handshake_finished() {
        if hs.is_my_turn() {
            let n = hs.write_message(&[], &mut buf)?;
            write_frame(&mut stream, &buf[..n])?;
        } else {
            let frame = read_frame(&mut stream)?;
            hs.read_message(&frame, &mut payload)?;
            // Stop as soon as the peer's key is known and is not the pinned one.
            if let (Some(pin), Some(remote)) = (pinned, hs.get_remote_static()) {
                if remote != pin {
                    return Err(Error::UnknownPeer(hex(remote)));
                }
            }
        }
    }
    let remote_key = hs
        .get_remote_static()
        .ok_or_else(|| Error::Protocol("handshake ended without the peer's key".into()))?
        .to_vec();
    let code = pairing_code(hs.get_handshake_hash());
    Ok(Link {
        stream,
        transport: hs.into_transport_mode()?,
        remote_key,
        code,
    })
}

fn write_frame<W: Write>(w: &mut W, frame: &[u8]) -> Result<(), Error> {
    let len = u16::try_from(frame.len())
        .map_err(|_| Error::Protocol(format!("frame too large: {} bytes", frame.len())))?;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(frame)?;
    w.flush()?;
    Ok(())
}

fn read_frame<R: Read>(r: &mut R) -> Result<Vec<u8>, Error> {
    let mut len = [0u8; 2];
    r.read_exact(&mut len)?;
    let mut frame = vec![0u8; usize::from(u16::from_be_bytes(len))];
    r.read_exact(&mut frame)?;
    Ok(frame)
}

impl<S: Read + Write> Link<S> {
    /// Encrypts and sends one message.
    pub fn send(&mut self, message: &Message) -> Result<(), Error> {
        let mut buf = vec![0u8; MAX_FRAME];
        let n = self.transport.write_message(&message.encode(), &mut buf)?;
        write_frame(&mut self.stream, &buf[..n])
    }

    /// Receives and decrypts one message.
    pub fn recv(&mut self) -> Result<Message, Error> {
        let frame = read_frame(&mut self.stream)?;
        let mut payload = vec![0u8; MAX_FRAME];
        let n = self.transport.read_message(&frame, &mut payload)?;
        Message::decode(&payload[..n])
    }

    /// The underlying stream (for timeouts and shutdown).
    pub fn stream(&self) -> &S {
        &self.stream
    }
}

/// 6-digit pairing code from a handshake hash.
pub fn pairing_code(handshake_hash: &[u8]) -> String {
    let mut first = [0u8; 4];
    let n = handshake_hash.len().min(4);
    first[..n].copy_from_slice(&handshake_hash[..n]);
    format!("{:06}", u32::from_be_bytes(first) % 1_000_000)
}

/// Lowercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Parses lowercase or uppercase hexadecimal.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    /// Runs the two sides of a handshake over a loopback TCP connection.
    fn pair_up(
        a: Keypair,
        a_pin: Option<Vec<u8>>,
        b: Keypair,
        b_pin: Option<Vec<u8>>,
    ) -> (
        Result<Link<TcpStream>, Error>,
        Result<Link<TcpStream>, Error>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let responder = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            handshake(stream, Role::Responder, &b, b_pin.as_deref())
        });
        let stream = TcpStream::connect(addr).unwrap();
        let initiator = handshake(stream, Role::Initiator, &a, a_pin.as_deref());
        (initiator, responder.join().unwrap())
    }

    #[test]
    fn pairing_handshake_shows_the_same_code_and_keys() {
        let (a, b) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let (ia, ib) = pair_up(a.clone(), None, b.clone(), None);
        let (ia, ib) = (ia.unwrap(), ib.unwrap());
        assert_eq!(ia.code, ib.code);
        assert_eq!(ia.code.len(), 6);
        assert!(ia.code.bytes().all(|c| c.is_ascii_digit()));
        assert_eq!(ia.remote_key, b.public);
        assert_eq!(ib.remote_key, a.public);
    }

    #[test]
    fn pinned_peers_exchange_encrypted_messages() {
        let (a, b) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let (ia, ib) = pair_up(
            a.clone(),
            Some(b.public.clone()),
            b.clone(),
            Some(a.public.clone()),
        );
        let (mut ia, mut ib) = (ia.unwrap(), ib.unwrap());
        let hello = Message::Hello {
            version: 1,
            listen_port: 58710,
        };
        ia.send(&hello).unwrap();
        assert_eq!(ib.recv().unwrap(), hello);
        ib.send(&Message::Pong).unwrap();
        assert_eq!(ia.recv().unwrap(), Message::Pong);
    }

    #[test]
    fn rejects_a_peer_with_another_key() {
        let (a, b, stranger) = (
            generate_keypair().unwrap(),
            generate_keypair().unwrap(),
            generate_keypair().unwrap(),
        );
        // b expects `stranger`, gets a; a expects b and gets b.
        let (_ia, ib) = pair_up(a.clone(), Some(b.public.clone()), b, Some(stranger.public));
        assert!(matches!(ib, Err(Error::UnknownPeer(k)) if k == hex(&a.public)));
    }

    #[test]
    fn frames_are_length_prefixed_and_not_plaintext() {
        let (a, b) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let (ia, ib) = pair_up(a, None, b, None);
        let (mut ia, ib) = (ia.unwrap(), ib.unwrap());
        ia.send(&Message::Ping).unwrap();
        // Read the raw frame on b's socket.
        let mut raw = ib.stream;
        let mut len = [0u8; 2];
        raw.read_exact(&mut len).unwrap();
        let mut frame = vec![0u8; u16::from_be_bytes(len) as usize];
        raw.read_exact(&mut frame).unwrap();
        assert!(frame.len() > Message::Ping.encode().len());
        assert!(!frame.windows(4).any(|w| w == b"ping"));
    }

    #[test]
    fn pairing_code_is_six_digits_from_the_hash() {
        assert_eq!(pairing_code(&[0, 0, 0, 0]), "000000");
        // 0x0001E240 = 123456.
        assert_eq!(pairing_code(&[0x00, 0x01, 0xE2, 0x40, 0xFF]), "123456");
        // 0xFFFFFFFF = 4294967295 -> 967295.
        assert_eq!(pairing_code(&[0xFF, 0xFF, 0xFF, 0xFF]), "967295");
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(hex(&[0x0a, 0xff]), "0aff");
        assert_eq!(unhex("0aFF"), Some(vec![0x0a, 0xff]));
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn debug_hides_the_private_key() {
        let k = Keypair {
            private: vec![0xAB; 32],
            public: vec![0x01; 32],
        };
        assert!(!format!("{k:?}").contains("abab"));
    }
}
