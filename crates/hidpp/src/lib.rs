//! Logitech HID++ protocol library.
//!
//! The crate is split into a pure protocol layer (message framing, feature
//! encoding) that performs no I/O, and transport/discovery layers built on
//! top of it. It is meant to be reused by the `boltline` CLI, a future
//! daemon and a future GUI.

pub mod error;
pub mod message;

pub use error::{DecodeError, Hidpp10ErrorCode, Hidpp20ErrorCode, ProtocolError};
pub use message::{FunctionCall, Message, RECEIVER_INDEX, ReportKind};
