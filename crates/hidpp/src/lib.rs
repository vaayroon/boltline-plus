//! Logitech HID++ protocol library.
//!
//! The crate is split into a pure protocol layer (message framing, feature
//! encoding) that performs no I/O, and transport/discovery layers built on
//! top of it. It is meant to be reused by the `boltline` CLI, a future
//! daemon and a future GUI.

pub mod channel;
pub mod device;
#[cfg(feature = "hidapi")]
pub mod discovery;
pub mod error;
pub mod feature;
pub mod message;
pub mod notification;
pub mod pairing;
pub mod receiver;
pub mod switch;
pub mod sync;
pub mod transport;

pub use channel::Channel;
pub use error::{DecodeError, Error, Hidpp10ErrorCode, Hidpp20ErrorCode, ProtocolError};
pub use message::{FunctionCall, Message, RECEIVER_INDEX, ReportKind};
