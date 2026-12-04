//! Noise-protected link over any byte stream (TCP in practice).
//!
//! Frames: 2-byte big-endian length, then one Noise message. The handshake is
//! `Noise_XX_25519_ChaChaPoly_BLAKE2s`: both sides learn each other's static
//! public key. With a pinned key, any other peer is rejected. Without one
//! (pairing), [`pairing_exchange`] derives a code for the user to compare on
//! both screens, with a commit-reveal step so that a man in the middle
//! cannot steer the two codes to match.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use blake2::{Blake2s256, Digest};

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
    /// Noise handshake hash; equal on both sides of one handshake.
    pub handshake_hash: Vec<u8>,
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
    let handshake_hash = hs.get_handshake_hash().to_vec();
    Ok(Link {
        stream,
        transport: hs.into_transport_mode()?,
        remote_key,
        handshake_hash,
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

impl Link<TcpStream> {
    /// Splits the link so one thread can receive while others send.
    pub fn split(self) -> Result<(LinkReader, LinkWriter), Error> {
        let transport = Arc::new(Mutex::new(self.transport));
        let reader = LinkReader {
            stream: self.stream.try_clone()?,
            transport: Arc::clone(&transport),
        };
        let writer = LinkWriter {
            stream: Arc::new(Mutex::new(self.stream)),
            transport,
        };
        Ok((reader, writer))
    }
}

/// Receiving half of a split link.
pub struct LinkReader {
    stream: TcpStream,
    transport: Arc<Mutex<snow::TransportState>>,
}

impl LinkReader {
    /// Receives and decrypts one message.
    pub fn recv(&mut self) -> Result<Message, Error> {
        let frame = read_frame(&mut self.stream)?;
        let mut payload = vec![0u8; MAX_FRAME];
        let n = lock(&self.transport).read_message(&frame, &mut payload)?;
        Message::decode(&payload[..n])
    }

    pub fn stream(&self) -> &TcpStream {
        &self.stream
    }
}

/// Sending half of a split link; clones share the connection.
#[derive(Clone)]
pub struct LinkWriter {
    stream: Arc<Mutex<TcpStream>>,
    transport: Arc<Mutex<snow::TransportState>>,
}

impl LinkWriter {
    /// Encrypts and sends one message.
    pub fn send(&self, message: &Message) -> Result<(), Error> {
        // The stream lock keeps encryption order equal to sending order.
        let mut stream = lock(&self.stream);
        let mut buf = vec![0u8; MAX_FRAME];
        let n = lock(&self.transport).write_message(&message.encode(), &mut buf)?;
        write_frame(&mut *stream, &buf[..n])
    }

    /// Closes the connection in both directions (the reader gets an error).
    pub fn close(&self) {
        let _ = lock(&self.stream).shutdown(std::net::Shutdown::Both);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs `f` on `stream`, closing the connection if it takes longer than
/// `deadline`, so a slow peer cannot hold it (each read has its own timeout,
/// but a peer sending one byte at a time would reset it forever).
pub fn with_deadline<R>(
    stream: &TcpStream,
    deadline: Duration,
    f: impl FnOnce() -> Result<R, Error>,
) -> Result<R, Error> {
    let guard = stream.try_clone()?;
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if wait.recv_timeout(deadline).is_err() {
            let _ = guard.shutdown(std::net::Shutdown::Both);
        }
    });
    let result = f();
    let _ = done.send(());
    let _ = watchdog.join();
    result
}

/// Size of the random values exchanged during pairing.
const PAIR_NONCE_LEN: usize = 32;

fn random_nonce() -> Result<[u8; PAIR_NONCE_LEN], Error> {
    let mut n = [0u8; PAIR_NONCE_LEN];
    getrandom::fill(&mut n).map_err(|e| Error::Protocol(format!("no random source: {e}")))?;
    Ok(n)
}

fn digest(parts: &[&[u8]]) -> Vec<u8> {
    let mut h = Blake2s256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().to_vec()
}

/// Commitment of the connecting side, bound to this handshake.
pub fn pair_commitment(handshake_hash: &[u8], nonce: &[u8]) -> Vec<u8> {
    digest(&[b"boltline-flow commit", handshake_hash, nonce])
}

/// The code both screens show: from the handshake hash and both random values.
pub fn pair_code(handshake_hash: &[u8], initiator_nonce: &[u8], responder_nonce: &[u8]) -> String {
    pairing_code(&digest(&[
        b"boltline-flow code",
        handshake_hash,
        initiator_nonce,
        responder_nonce,
    ]))
}

fn hex_field(text: &str, what: &str) -> Result<Vec<u8>, Error> {
    unhex(text)
        .filter(|v| v.len() == PAIR_NONCE_LEN)
        .ok_or_else(|| Error::Protocol(format!("bad {what} in pairing")))
}

/// Runs the pairing code exchange on a fresh link and returns the code.
///
/// The connecting side (initiator) first commits to a random value, the
/// waiting side answers with its own, then the initiator reveals its value.
/// Each side fixes its value before it sees the other's, so a man in the
/// middle, who runs one link with each computer, cannot make the two codes
/// equal except by chance (1 in a million).
pub fn pairing_exchange<S: Read + Write>(link: &mut Link<S>, role: Role) -> Result<String, Error> {
    let h = link.handshake_hash.clone();
    match role {
        Role::Initiator => {
            let mine = random_nonce()?;
            link.send(&Message::PairCommit {
                digest: hex(&pair_commitment(&h, &mine)),
            })?;
            let theirs = match link.recv()? {
                Message::PairNonce { nonce } => hex_field(&nonce, "nonce")?,
                other => return Err(Error::Protocol(format!("expected nonce, got {other:?}"))),
            };
            link.send(&Message::PairReveal { nonce: hex(&mine) })?;
            Ok(pair_code(&h, &mine, &theirs))
        }
        Role::Responder => {
            let commitment = match link.recv()? {
                Message::PairCommit { digest } => unhex(&digest)
                    .ok_or_else(|| Error::Protocol("bad commitment in pairing".into()))?,
                other => {
                    return Err(Error::Protocol(format!(
                        "expected commitment, got {other:?}"
                    )));
                }
            };
            let mine = random_nonce()?;
            link.send(&Message::PairNonce { nonce: hex(&mine) })?;
            let theirs = match link.recv()? {
                Message::PairReveal { nonce } => hex_field(&nonce, "reveal")?,
                other => return Err(Error::Protocol(format!("expected reveal, got {other:?}"))),
            };
            if pair_commitment(&h, &theirs) != commitment {
                return Err(Error::Protocol(
                    "the other side did not keep its commitment: possible interception".into(),
                ));
            }
            Ok(pair_code(&h, &theirs, &mine))
        }
    }
}

/// 6-digit code from the first 4 bytes of a digest.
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
    if text.len() % 2 != 0 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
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
    fn pairing_exchange_gives_the_same_code_and_keys() {
        let (a, b) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let b2 = b.clone();
        let responder = thread::spawn(move || {
            let mut l =
                handshake(listener.accept().unwrap().0, Role::Responder, &b2, None).unwrap();
            let code = pairing_exchange(&mut l, Role::Responder).unwrap();
            (code, l.remote_key)
        });
        let mut l =
            handshake(TcpStream::connect(addr).unwrap(), Role::Initiator, &a, None).unwrap();
        let code_a = pairing_exchange(&mut l, Role::Initiator).unwrap();
        let (code_b, key_seen_by_b) = responder.join().unwrap();
        assert_eq!(code_a, code_b);
        assert_eq!(code_a.len(), 6);
        assert!(code_a.bytes().all(|c| c.is_ascii_digit()));
        assert_eq!(l.remote_key, b.public);
        assert_eq!(key_seen_by_b, a.public);
    }

    #[test]
    fn responder_rejects_a_reveal_that_breaks_the_commitment() {
        let (a, b) = (generate_keypair().unwrap(), generate_keypair().unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let responder = thread::spawn(move || {
            let mut l = handshake(listener.accept().unwrap().0, Role::Responder, &b, None).unwrap();
            pairing_exchange(&mut l, Role::Responder)
        });
        let mut l =
            handshake(TcpStream::connect(addr).unwrap(), Role::Initiator, &a, None).unwrap();
        let h = l.handshake_hash.clone();
        l.send(&Message::PairCommit {
            digest: hex(&pair_commitment(&h, &[1u8; 32])),
        })
        .unwrap();
        assert!(matches!(l.recv().unwrap(), Message::PairNonce { .. }));
        // Reveal another value than the committed one, as a code-steering
        // man in the middle would need to.
        l.send(&Message::PairReveal {
            nonce: hex(&[2u8; 32]),
        })
        .unwrap();
        assert!(
            matches!(responder.join().unwrap(), Err(Error::Protocol(m)) if m.contains("commitment"))
        );
    }

    #[test]
    fn code_depends_on_both_random_values() {
        let h = [7u8; 32];
        let base = pair_code(&h, &[1; 32], &[2; 32]);
        assert_ne!(base, pair_code(&h, &[1; 32], &[3; 32]));
        assert_ne!(base, pair_code(&h, &[4; 32], &[2; 32]));
        assert_ne!(base, pair_code(&[8u8; 32], &[1; 32], &[2; 32]));
        assert_eq!(base, pair_code(&h, &[1; 32], &[2; 32]));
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
            receivers: vec![],
            routes: vec![],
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
        assert_eq!(ia.handshake_hash, ib.handshake_hash);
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
        assert_eq!(unhex("+a"), None);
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
