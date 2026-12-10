//! BoltLine+ Flow: the encrypted link between the daemons of two computers.
//!
//! Design: `docs/flow.md`. The link is a TCP connection protected by the
//! Noise protocol (`Noise_XX_25519_ChaChaPoly_BLAKE2s`); after pairing, a
//! daemon only talks to the peer whose public key it pinned.

pub mod config;
pub mod link;
pub mod message;
pub mod peer;
pub mod session;
pub mod state;

/// Error from the Flow link or its configuration.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Io(#[from] std::io::Error),
    #[error("encryption error: {0}")]
    Noise(#[from] snow::Error),
    #[error("the other computer is not the paired peer (key {0})")]
    UnknownPeer(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("configuration error: {0}")]
    Config(String),
}
