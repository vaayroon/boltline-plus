//! System-wide discovery of receivers and devices.

use crate::channel::Channel;
use crate::device::{Presence, ping};
use crate::error::Error;
use crate::message::RECEIVER_INDEX;
use crate::receiver::{MAX_SLOTS, PairedDevice, Receiver, ReceiverKind};
use crate::transport::hidapi::{Bus, HidBackend, InterfaceInfo};

/// A device reachable through a receiver slot.
#[derive(Debug, Clone)]
pub struct SlotDevice {
    pub pairing: PairedDevice,
    pub presence: Presence,
}

/// One HID++ interface found on the system.
#[derive(Debug, Clone)]
pub enum Node {
    /// A receiver and the devices paired with it.
    Receiver {
        interface: InterfaceInfo,
        kind: Option<ReceiverKind>,
        connected: Option<u8>,
        devices: Vec<SlotDevice>,
    },
    /// A device connected directly (Bluetooth or USB cable).
    Direct {
        interface: InterfaceInfo,
        presence: Presence,
    },
}

/// Enumerates every Logitech HID++ interface and what is behind it.
/// Interfaces that cannot be opened are logged and skipped.
pub fn discover(backend: &HidBackend) -> Vec<Node> {
    backend
        .enumerate()
        .into_iter()
        .filter_map(|info| match probe(backend, info.clone()) {
            Ok(node) => Some(node),
            Err(e) => {
                tracing::warn!(path = %info.path(), error = %e, "skipping interface");
                None
            }
        })
        .collect()
}

fn probe(backend: &HidBackend, interface: InterfaceInfo) -> Result<Node, Error> {
    let mut channel = Channel::new(backend.open(&interface)?);
    let kind = ReceiverKind::from_product_id(interface.product_id);
    let is_receiver = match kind {
        Some(_) => true,
        // Unknown USB product: a receiver only speaks HID++ 1.0 at 0xFF.
        None if interface.bus == Bus::Usb => {
            ping(&mut channel, RECEIVER_INDEX)? == Presence::Hidpp10Only
        }
        None => false,
    };
    if !is_receiver {
        let presence = ping(&mut channel, RECEIVER_INDEX)?;
        return Ok(Node::Direct {
            interface,
            presence,
        });
    }

    let connected = Receiver::new(&mut channel).connected_count().ok();
    let mut devices = Vec::new();
    for slot in 1..=MAX_SLOTS {
        let Some(pairing) = Receiver::new(&mut channel).paired_device(slot)? else {
            continue;
        };
        let presence = ping(&mut channel, slot)?;
        devices.push(SlotDevice { pairing, presence });
    }
    Ok(Node::Receiver {
        interface,
        kind,
        connected,
        devices,
    })
}
