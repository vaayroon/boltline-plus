//! System-wide discovery of receivers and devices.

use std::sync::Mutex;

use crate::channel::Channel;
use crate::device::{Battery, Device, HostInfo, Presence, ping};
use crate::error::{Error, ProtocolError};
use crate::message::RECEIVER_INDEX;
use crate::receiver::{MAX_SLOTS, PairedDevice, Receiver, ReceiverKind};
use crate::transport::hidapi::{Bus, HidBackend, InterfaceInfo};

/// Information read from an online HID++ 2.0 device. Each field is `None`
/// when the device does not support it or the read failed (logged).
#[derive(Debug, Clone, Default)]
pub struct DeviceDetails {
    pub name: Option<String>,
    pub battery: Option<Battery>,
    pub host: Option<HostInfo>,
}

/// A device reachable through a receiver slot.
#[derive(Debug, Clone)]
pub struct SlotDevice {
    pub pairing: PairedDevice,
    pub presence: Presence,
    pub details: Option<DeviceDetails>,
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
        details: Option<DeviceDetails>,
    },
}

/// Where a device can be reached: an HID++ interface plus a device index.
#[derive(Debug, Clone)]
pub struct DeviceAddress {
    pub interface: InterfaceInfo,
    pub index: u8,
}

/// A discovered device with a display name, flattened from [`Node`]s.
#[derive(Debug, Clone)]
pub struct DeviceEntry {
    pub address: DeviceAddress,
    pub name: String,
    pub presence: Presence,
    pub details: Option<DeviceDetails>,
}

/// Flattens discovered nodes into a list of devices (receivers excluded).
pub fn devices(nodes: &[Node]) -> Vec<DeviceEntry> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            Node::Receiver {
                interface, devices, ..
            } => {
                for d in devices {
                    let name = d
                        .details
                        .as_ref()
                        .and_then(|x| x.name.clone())
                        .or_else(|| d.pairing.name.clone())
                        .unwrap_or_else(|| format!("{:?} {:04X}", d.pairing.kind, d.pairing.wpid));
                    out.push(DeviceEntry {
                        address: DeviceAddress {
                            interface: interface.clone(),
                            index: d.pairing.slot,
                        },
                        name,
                        presence: d.presence,
                        details: d.details.clone(),
                    });
                }
            }
            Node::Direct {
                interface,
                presence,
                details,
            } => out.push(DeviceEntry {
                address: DeviceAddress {
                    interface: interface.clone(),
                    index: RECEIVER_INDEX,
                },
                name: details
                    .as_ref()
                    .and_then(|x| x.name.clone())
                    .or_else(|| interface.product.clone())
                    .unwrap_or_else(|| {
                        format!("{:04x}:{:04x}", interface.vendor_id, interface.product_id)
                    }),
                presence: *presence,
                details: details.clone(),
            }),
        }
    }
    out
}

/// Reads name, battery and current host from an online device.
pub fn read_details<T: crate::transport::Transport>(
    channel: &mut Channel<T>,
    index: u8,
) -> DeviceDetails {
    let mut dev = Device::new(channel, index);
    DeviceDetails {
        name: log_err(index, "name", dev.name()),
        battery: log_err(index, "battery", dev.battery()),
        host: log_err(index, "host", dev.host_info()),
    }
}

fn log_err<V>(index: u8, what: &str, r: Result<V, Error>) -> Option<V> {
    r.map_err(|e| tracing::debug!(index, what, error = %e, "read failed"))
        .ok()
}

fn details_if_online<T: crate::transport::Transport>(
    channel: &mut Channel<T>,
    index: u8,
    presence: Presence,
) -> Option<DeviceDetails> {
    matches!(presence, Presence::Online(_)).then(|| read_details(channel, index))
}

/// A device the receiver announced with its link down is away: pinging it
/// would only wait for a timeout (2 s, retried once). Devices announced
/// connected, or not announced, are pinged.
fn known_away(links: &[(u8, bool)], slot: u8) -> Option<Presence> {
    links
        .iter()
        .any(|&(s, up)| s == slot && !up)
        .then_some(Presence::Unreachable)
}

/// Enumerates every Logitech HID++ interface and what is behind it.
/// Interfaces that cannot be opened are logged and skipped.
pub fn discover(backend: &HidBackend) -> Vec<Node> {
    // Every program reading a receiver sees every reply, and an error reply
    // ("empty slot") does not say which slot it is about: two lookups at
    // once can make each other miss devices. One lookup at a time in this
    // process (the daemon looks up from several threads); other programs
    // reading at the same moment can still collide.
    static LOOKUP: Mutex<()> = Mutex::new(());
    let _one_at_a_time = LOOKUP.lock().unwrap_or_else(|e| e.into_inner());
    backend
        .enumerate()
        .into_iter()
        .filter_map(|info| match probe(backend, info.clone()) {
            Ok(node) => Some(node),
            Err(e) => {
                // An HID++ 1.0 error reply means something answered that is not
                // a receiver or device we handle (e.g. a gaming receiver):
                // normal, and repeated at every lookup.
                if matches!(e, Error::Protocol(ProtocolError::Hidpp10 { .. })) {
                    tracing::debug!(path = %info.path(), error = %e, "skipping interface");
                } else {
                    tracing::warn!(path = %info.path(), error = %e, "skipping interface");
                }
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
        let details = details_if_online(&mut channel, RECEIVER_INDEX, presence);
        return Ok(Node::Direct {
            interface,
            presence,
            details,
        });
    }

    let connected = Receiver::new(&mut channel).connected_count().ok();
    let links = Receiver::new(&mut channel)
        .link_states()
        .map_err(|e| tracing::debug!(error = %e, "receiver did not announce its devices"))
        .unwrap_or_default();
    let mut devices = Vec::new();
    for slot in 1..=MAX_SLOTS {
        let Some(pairing) = Receiver::new(&mut channel).paired_device(slot)? else {
            continue;
        };
        let presence = match known_away(&links, slot) {
            Some(away) => away,
            None => ping(&mut channel, slot)?,
        };
        let details = details_if_online(&mut channel, slot, presence);
        devices.push(SlotDevice {
            pairing,
            presence,
            details,
        });
    }
    Ok(Node::Receiver {
        interface,
        kind,
        connected,
        devices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a device announced with its link down is skipped; a device
    /// announced connected, or not announced at all, is still pinged.
    #[test]
    fn only_devices_announced_away_skip_the_ping() {
        let links = [(1, true), (3, false)];
        assert_eq!(known_away(&links, 3), Some(Presence::Unreachable));
        assert_eq!(known_away(&links, 1), None);
        assert_eq!(known_away(&links, 2), None);
        assert_eq!(known_away(&[], 3), None);
    }
}
