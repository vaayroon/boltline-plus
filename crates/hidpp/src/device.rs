//! HID++ 2.0 device access: ping, feature discovery and common features.

use std::collections::HashMap;

use crate::channel::Channel;
use crate::error::{Error, Hidpp10ErrorCode, ProtocolError};
use crate::feature::{FeatureFlags, FeatureInfo, id};
use crate::message::{FunctionCall, Message};
use crate::transport::Transport;

/// Root feature is always at index 0.
pub const ROOT_FEATURE_INDEX: u8 = 0x00;
const ROOT_GET_FEATURE: u8 = 0;
const ROOT_GET_PROTOCOL_VERSION: u8 = 1;
const PING_DATA: u8 = 0x5A;
/// Software ID for a channel that does not rotate them (see
/// [`Channel::with_sw_id`]); channels take `1..=15` from a process-wide
/// counter by default.
pub const SW_ID: u8 = 0x0A;

/// HID++ protocol version reported by a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolVersion {
    pub major: u8,
    pub minor: u8,
}

impl std::fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// Result of pinging a device index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// The device answered: it speaks HID++ 2.0 or later.
    Online(ProtocolVersion),
    /// Nothing answered at that index (empty slot, device off or out of range).
    Unreachable,
    /// The target only speaks HID++ 1.0 (e.g. the receiver itself).
    Hidpp10Only,
}

fn call(function: u8, sw_id: u8) -> FunctionCall {
    FunctionCall::new(function, sw_id).expect("function IDs used by this crate are < 16")
}

/// Pings `device_index`. A device that is asleep may miss the first ping
/// while it reconnects, so a timeout is retried once.
pub fn ping<T: Transport>(channel: &mut Channel<T>, device_index: u8) -> Result<Presence, Error> {
    let req = Message::feature_request(
        device_index,
        ROOT_FEATURE_INDEX,
        call(ROOT_GET_PROTOCOL_VERSION, channel.next_sw_id()),
        &[0, 0, PING_DATA],
    )?;
    let mut retried = false;
    loop {
        return match channel.request(&req) {
            Ok(reply) => Ok(Presence::Online(ProtocolVersion {
                major: reply.params()[0],
                minor: reply.params()[1],
            })),
            Err(Error::Protocol(ProtocolError::Hidpp10 { code, .. })) => Ok(match code {
                Hidpp10ErrorCode::InvalidSubId => Presence::Hidpp10Only,
                _ => Presence::Unreachable,
            }),
            Err(Error::Timeout(_)) if !retried => {
                tracing::debug!(
                    device_index,
                    "ping timed out, retrying (device may be asleep)"
                );
                retried = true;
                continue;
            }
            Err(Error::Timeout(_)) => Ok(Presence::Unreachable),
            Err(e) => Err(e),
        };
    }
}

/// Battery state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// State of charge in percent, when the device reports it.
    pub percent: Option<u8>,
    pub charging: ChargingStatus,
}

/// Charging status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargingStatus {
    Discharging,
    Charging,
    Full,
    Error,
    Unknown(u8),
}

/// Easy-Switch host state from the Change Host feature (`0x1814`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostInfo {
    /// Number of host channels.
    pub count: u8,
    /// Current channel, 0-based.
    pub current: u8,
}

/// Pairing state of one host channel from Hosts Info (`0x1815`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostSlot {
    /// Channel, 0-based.
    pub host: u8,
    pub paired: bool,
    /// Bus type code as reported by the device (observed `5` for Bolt).
    pub bus: u8,
    /// Identity of the receiver this channel was paired with (6 bytes from
    /// the host descriptor), `None` if empty or not readable.
    pub receiver: Option<[u8; 6]>,
}

/// Parses a Hosts Info `getHostInfo(host)` reply:
/// `[host, status, bus, pages, name_len, name_max_len]`.
pub fn parse_host_slot(params: &[u8]) -> HostSlot {
    HostSlot {
        host: params[0],
        paired: params[1] == 1,
        bus: params[2],
        receiver: None,
    }
}

/// Descriptor type observed for channels paired with a Bolt receiver.
const DESCRIPTOR_RECEIVER: [u8; 2] = [0xa0, 0x01];

/// Parses a Hosts Info `getHostDescriptor(host, 0)` reply:
/// `[host, 0xa0, 0x01, 6 receiver bytes, ...]`. Returns the 6 bytes that
/// identify the receiver the channel was paired with, or `None` for another
/// descriptor type.
pub fn parse_host_descriptor(params: &[u8]) -> Option<[u8; 6]> {
    if params.get(1..3)? != DESCRIPTOR_RECEIVER {
        return None;
    }
    params.get(3..9)?.try_into().ok()
}

/// A device reachable at a given index, with a cache of resolved features.
pub struct Device<'a, T> {
    channel: &'a mut Channel<T>,
    index: u8,
    features: HashMap<u16, Option<u8>>,
}

impl<'a, T: Transport> Device<'a, T> {
    pub fn new(channel: &'a mut Channel<T>, index: u8) -> Self {
        Self {
            channel,
            index,
            features: HashMap::new(),
        }
    }

    /// Like [`Device::new`], reusing feature indexes resolved earlier (see
    /// [`Device::into_features`]).
    pub fn with_features(
        channel: &'a mut Channel<T>,
        index: u8,
        features: HashMap<u16, Option<u8>>,
    ) -> Self {
        Self {
            channel,
            index,
            features,
        }
    }

    /// Returns the feature indexes resolved so far.
    pub fn into_features(self) -> HashMap<u16, Option<u8>> {
        self.features
    }

    /// Device index used to address this device.
    pub fn index(&self) -> u8 {
        self.index
    }

    /// Calls `function` of the feature at `feature_index`.
    pub fn call(
        &mut self,
        feature_index: u8,
        function: u8,
        params: &[u8],
    ) -> Result<Message, Error> {
        let sw_id = self.channel.next_sw_id();
        let req =
            Message::feature_request(self.index, feature_index, call(function, sw_id), params)?;
        self.channel.request(&req)
    }

    /// Resolves a feature ID to its index on this device through the root
    /// feature. Returns `None` if the device does not support it.
    pub fn feature_index(&mut self, feature_id: u16) -> Result<Option<u8>, Error> {
        if feature_id == id::ROOT {
            return Ok(Some(ROOT_FEATURE_INDEX));
        }
        if let Some(cached) = self.features.get(&feature_id) {
            return Ok(*cached);
        }
        let reply = self.call(
            ROOT_FEATURE_INDEX,
            ROOT_GET_FEATURE,
            &feature_id.to_be_bytes(),
        )?;
        let index = match reply.params()[0] {
            0 => None,
            i => Some(i),
        };
        self.features.insert(feature_id, index);
        Ok(index)
    }

    fn require(&mut self, feature_id: u16) -> Result<u8, Error> {
        self.feature_index(feature_id)?
            .ok_or(Error::UnsupportedFeature(feature_id))
    }

    /// Lists every feature through the Feature Set feature (`0x0001`).
    pub fn features(&mut self) -> Result<Vec<FeatureInfo>, Error> {
        let fs = self.require(id::FEATURE_SET)?;
        let count = self.call(fs, 0, &[])?.params()[0];
        let mut out = vec![FeatureInfo {
            index: ROOT_FEATURE_INDEX,
            id: id::ROOT,
            flags: FeatureFlags::default(),
            version: 0,
        }];
        for index in 1..=count {
            let p = self.call(fs, 1, &[index])?;
            let info = parse_feature_set_entry(index, p.params());
            self.features.insert(info.id, Some(index));
            out.push(info);
        }
        Ok(out)
    }

    /// Device marketing name through Device Name (`0x0005`).
    pub fn name(&mut self) -> Result<String, Error> {
        let fi = self.require(id::DEVICE_NAME)?;
        let len = usize::from(self.call(fi, 0, &[])?.params()[0]);
        let mut name = Vec::with_capacity(len);
        while name.len() < len {
            let offset = u8::try_from(name.len()).unwrap_or(u8::MAX);
            let reply = self.call(fi, 1, &[offset])?;
            let chunk = reply.params();
            let take = (len - name.len()).min(chunk.len());
            if take == 0 {
                break;
            }
            name.extend_from_slice(&chunk[..take]);
        }
        Ok(String::from_utf8_lossy(&name)
            .trim_end_matches('\0')
            .to_owned())
    }

    /// Battery through Unified Battery (`0x1004`), falling back to Battery
    /// Status (`0x1000`).
    pub fn battery(&mut self) -> Result<Battery, Error> {
        if let Some(fi) = self.feature_index(id::UNIFIED_BATTERY)? {
            let reply = self.call(fi, 1, &[])?;
            return Ok(parse_unified_battery(reply.params()));
        }
        if let Some(fi) = self.feature_index(id::BATTERY_STATUS)? {
            let reply = self.call(fi, 0, &[])?;
            return Ok(parse_battery_status(reply.params()));
        }
        Err(Error::UnsupportedFeature(id::UNIFIED_BATTERY))
    }

    /// Current Easy-Switch channel through Change Host (`0x1814`).
    pub fn host_info(&mut self) -> Result<HostInfo, Error> {
        let fi = self.require(id::CHANGE_HOST)?;
        let p = self.call(fi, 0, &[])?;
        Ok(HostInfo {
            count: p.params()[0],
            current: p.params()[1],
        })
    }
}

impl<T: Transport> Device<'_, T> {
    /// Pairing state of every host channel through Hosts Info (`0x1815`).
    pub fn host_slots(&mut self) -> Result<Vec<HostSlot>, Error> {
        let count = self.host_info()?.count;
        let fi = self.require(id::HOSTS_INFO)?;
        (0..count)
            .map(|host| {
                let mut slot = parse_host_slot(self.call(fi, 1, &[host])?.params());
                if slot.host != host {
                    return Err(Error::UnexpectedReply(format!(
                        "asked for channel slot {host}, got slot {}",
                        slot.host
                    )));
                }
                if slot.paired {
                    // Not every device may offer descriptors: unknown, not fatal.
                    slot.receiver = match self.call(fi, 2, &[host, 0]) {
                        // The receiver of another channel would mislead the
                        // switch checks: refuse it like a wrong slot reply.
                        Ok(reply) if reply.params()[0] != host => {
                            return Err(Error::UnexpectedReply(format!(
                                "asked for the descriptor of channel slot {host}, got slot {}",
                                reply.params()[0]
                            )));
                        }
                        Ok(reply) => parse_host_descriptor(reply.params()),
                        Err(e) => {
                            tracing::debug!(host, error = %e, "no host descriptor");
                            None
                        }
                    };
                }
                Ok(slot)
            })
            .collect()
    }

    /// Switches the device to `host` (0-based) through Change Host
    /// (`0x1814`). The device leaves this host immediately, so no reply is
    /// awaited. Callers must check the target host first, see
    /// [`crate::switch::plan`].
    pub fn set_current_host(&mut self, host: u8) -> Result<(), Error> {
        let fi = self.require(id::CHANGE_HOST)?;
        let sw_id = self.channel.next_sw_id();
        let req = Message::feature_request(self.index, fi, call(1, sw_id), &[host])?;
        self.channel.send(&req)
    }
}

/// Parses a Feature Set `getFeatureID` reply: `[id_hi, id_lo, flags, version]`.
pub fn parse_feature_set_entry(index: u8, params: &[u8]) -> FeatureInfo {
    FeatureInfo {
        index,
        id: u16::from_be_bytes([params[0], params[1]]),
        flags: FeatureFlags(params[2]),
        version: params[3],
    }
}

/// Parses a Unified Battery `get_status` reply:
/// `[state_of_charge, level_flags, charging_status, external_power]`.
pub fn parse_unified_battery(params: &[u8]) -> Battery {
    Battery {
        percent: (params[0] <= 100 && params[0] > 0).then_some(params[0]),
        charging: match params[2] {
            0 => ChargingStatus::Discharging,
            1 | 2 => ChargingStatus::Charging,
            3 => ChargingStatus::Full,
            4 => ChargingStatus::Error,
            other => ChargingStatus::Unknown(other),
        },
    }
}

/// Parses a Battery Status `getBatteryLevelStatus` reply:
/// `[level, next_level, status]`.
pub fn parse_battery_status(params: &[u8]) -> Battery {
    Battery {
        percent: (params[0] <= 100 && params[0] > 0).then_some(params[0]),
        charging: match params[2] {
            0 => ChargingStatus::Discharging,
            1 | 2 => ChargingStatus::Charging,
            3 => ChargingStatus::Full,
            other => ChargingStatus::Unknown(other),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::channel::tests::MockTransport;

    fn channel(reads: Vec<Vec<u8>>) -> Channel<MockTransport> {
        let mut mock = MockTransport::default();
        mock.reads.extend(reads);
        Channel::new(mock)
            .with_timeout(Duration::from_millis(10))
            .with_sw_id(SW_ID)
    }

    fn long(dev: u8, feat: u8, addr: u8, params: &[u8]) -> Vec<u8> {
        let mut v = vec![0x11, dev, feat, addr];
        v.extend_from_slice(params);
        v.resize(20, 0);
        v
    }

    #[test]
    fn online_device_reports_protocol_version() {
        let mut ch = channel(vec![long(1, 0, 0x1A, &[0x04, 0x05, 0x5A])]);

        assert_eq!(
            ping(&mut ch, 1).unwrap(),
            Presence::Online(ProtocolVersion { major: 4, minor: 5 })
        );
        assert_eq!(
            ch.transport().written,
            vec![vec![0x10, 0x01, 0x00, 0x1A, 0x00, 0x00, 0x5A]]
        );
    }

    #[test]
    fn empty_slot_is_unreachable() {
        let mut ch = channel(vec![vec![0x10, 0x02, 0x8F, 0x00, 0x1A, 0x09, 0x00]]);
        assert_eq!(ping(&mut ch, 2).unwrap(), Presence::Unreachable);
    }

    #[test]
    fn receiver_is_hidpp10_only() {
        let mut ch = channel(vec![vec![0x10, 0xFF, 0x8F, 0x00, 0x1A, 0x01, 0x00]]);
        assert_eq!(ping(&mut ch, 0xFF).unwrap(), Presence::Hidpp10Only);
    }

    #[test]
    fn timeout_is_retried_once_then_unreachable() {
        let mut ch = channel(vec![]);
        assert_eq!(ping(&mut ch, 1).unwrap(), Presence::Unreachable);
        assert_eq!(ch.transport().written.len(), 2);
    }

    #[test]
    fn resolves_feature_index_via_root_and_caches_it() {
        let mut ch = channel(vec![long(1, 0, 0x0A, &[0x09, 0x00, 0x01])]);
        let mut dev = Device::new(&mut ch, 1);

        assert_eq!(dev.feature_index(id::CHANGE_HOST).unwrap(), Some(0x09));
        assert_eq!(dev.feature_index(id::CHANGE_HOST).unwrap(), Some(0x09));
        assert_eq!(
            ch.transport().written,
            vec![vec![0x10, 0x01, 0x00, 0x0A, 0x18, 0x14, 0x00]]
        );
    }

    #[test]
    fn unsupported_feature_resolves_to_none_and_errors_when_required() {
        let mut ch = channel(vec![long(1, 0, 0x0A, &[0x00])]);
        let mut dev = Device::new(&mut ch, 1);

        assert!(matches!(
            dev.host_info().unwrap_err(),
            Error::UnsupportedFeature(id::CHANGE_HOST)
        ));
        assert_eq!(dev.feature_index(id::CHANGE_HOST).unwrap(), None);
    }

    #[test]
    fn lists_features_through_feature_set() {
        let mut ch = channel(vec![
            long(1, 0, 0x0A, &[0x01]),                   // root: feature set at index 1
            long(1, 1, 0x0A, &[0x02]),                   // getCount = 2
            long(1, 1, 0x1A, &[0x00, 0x01, 0, 0]),       // index 1: 0x0001
            long(1, 1, 0x1A, &[0x18, 0x14, 0x00, 0x01]), // index 2: 0x1814
        ]);
        let mut dev = Device::new(&mut ch, 1);

        let features = dev.features().unwrap();

        let ids: Vec<u16> = features.iter().map(|f| f.id).collect();
        assert_eq!(ids, vec![0x0000, 0x0001, 0x1814]);
        assert_eq!(features[2].index, 2);
        assert_eq!(features[2].version, 1);
        // Learned indexes are cached: no extra root lookup needed.
        assert_eq!(dev.feature_index(id::CHANGE_HOST).unwrap(), Some(2));
    }

    #[test]
    fn reads_multi_chunk_device_name() {
        let mut ch = channel(vec![
            long(3, 0, 0x0A, &[0x02]),             // root: device name at index 2
            long(3, 2, 0x0A, &[20]),               // length 20
            long(3, 2, 0x1A, b"Wireless Mouse M"), // 16 bytes per chunk
            long(3, 2, 0x1A, b"X Ma"),
        ]);
        let mut dev = Device::new(&mut ch, 3);
        assert_eq!(dev.name().unwrap(), "Wireless Mouse MX Ma");
    }

    #[test]
    fn reply_to_another_reader_is_not_taken() {
        // Another program reads the same name: its replies carry its own
        // software ID. Ours rotate: 1, 2, 3.
        let mut ch = channel(vec![
            long(3, 2, 0x01, &[20]),               // our length (sw 1)
            long(3, 2, 0x11, b"MX Master 3S For"), // other reader (sw 1)
            long(3, 2, 0x12, b"MX Master 3S For"), // our offset 0 (sw 2)
            long(3, 2, 0x13, b" Mac"),             // our offset 16 (sw 3)
        ])
        .with_sw_id_seed(0);
        let features = HashMap::from([(id::DEVICE_NAME, Some(2))]);
        let mut dev = Device::with_features(&mut ch, 3, features);
        assert_eq!(dev.name().unwrap(), "MX Master 3S For Mac");
    }

    #[test]
    fn host_slot_reply_for_another_slot_is_refused() {
        let mut ch = channel(vec![
            long(1, 9, 0x0A, &[2, 0]),     // two channels, current 0
            long(1, 10, 0x1A, &[0, 0, 5]), // slot 0: not paired
            long(1, 10, 0x1A, &[0, 1, 5]), // asked slot 1, says slot 0
        ]);
        let features = HashMap::from([(id::CHANGE_HOST, Some(9)), (id::HOSTS_INFO, Some(10))]);
        let mut dev = Device::with_features(&mut ch, 1, features);
        assert!(matches!(
            dev.host_slots().unwrap_err(),
            Error::UnexpectedReply(_)
        ));
    }

    /// Verifier probe (S1): a descriptor for another channel is refused.
    #[test]
    fn host_descriptor_for_another_slot_is_refused() {
        let mut ch = channel(vec![
            long(1, 9, 0x0A, &[2, 0]),     // two channels, current 0
            long(1, 10, 0x1A, &[0, 1, 5]), // slot 0 paired
            long(1, 10, 0x2A, &[1, 0xa0, 0x01, 1, 2, 3, 4, 5, 6]), // says host 1
        ]);
        let features = HashMap::from([(id::CHANGE_HOST, Some(9)), (id::HOSTS_INFO, Some(10))]);
        let mut dev = Device::with_features(&mut ch, 1, features);
        assert!(matches!(
            dev.host_slots().unwrap_err(),
            Error::UnexpectedReply(_)
        ));
    }

    #[test]
    fn parses_battery_replies() {
        assert_eq!(
            parse_unified_battery(&[85, 0x04, 0x00, 0x00]),
            Battery {
                percent: Some(85),
                charging: ChargingStatus::Discharging
            }
        );
        assert_eq!(
            parse_unified_battery(&[0, 0x08, 0x03, 0x01]).charging,
            ChargingStatus::Full
        );
        assert_eq!(parse_battery_status(&[50, 20, 1]).percent, Some(50));
    }

    #[test]
    fn parses_real_host_slots() {
        // Real MX Keys S replies: channels 1 and 2 paired, 3 empty.
        assert_eq!(
            parse_host_slot(&[0x00, 0x01, 0x05, 0x01, 0x09, 0x18]),
            HostSlot {
                host: 0,
                paired: true,
                bus: 5,
                receiver: None,
            }
        );
        assert!(!parse_host_slot(&[0x02, 0x00, 0x00, 0x00, 0x00, 0x18]).paired);
    }

    #[test]
    fn parses_real_host_descriptor() {
        // Real MX Keys S getHostDescriptor(0, 0) reply.
        assert_eq!(
            parse_host_descriptor(&[0x00, 0xa0, 0x01, 0x1b, 0xea, 0x03, 0x88, 0x54, 0xe8, 0x00]),
            Some([0x1b, 0xea, 0x03, 0x88, 0x54, 0xe8])
        );
        // Unknown descriptor type: no receiver identity.
        assert_eq!(
            parse_host_descriptor(&[0x00, 0xb0, 0x01, 1, 2, 3, 4, 5, 6]),
            None
        );
        assert_eq!(parse_host_descriptor(&[0x00, 0xa0]), None);
    }

    #[test]
    fn set_current_host_sends_without_waiting() {
        let mut ch = channel(vec![long(1, 0, 0x0A, &[0x0A])]); // root: 0x1814 at 10
        let mut dev = Device::new(&mut ch, 1);
        dev.set_current_host(1).unwrap();
        assert_eq!(
            ch.transport().written.last().unwrap(),
            &vec![0x10, 0x01, 0x0A, 0x1A, 0x01, 0x00, 0x00]
        );
    }

    #[test]
    fn reads_host_info() {
        let mut ch = channel(vec![
            long(1, 0, 0x0A, &[0x09]),
            long(1, 9, 0x0A, &[0x03, 0x00, 0x00]),
        ]);
        let mut dev = Device::new(&mut ch, 1);
        assert_eq!(
            dev.host_info().unwrap(),
            HostInfo {
                count: 3,
                current: 0
            }
        );
    }

    #[test]
    fn host_descriptor_error_is_not_fatal_and_unpaired_hosts_are_not_queried() {
        use crate::channel::tests::MockTransport;
        use std::time::Duration;
        fn long(feature: u8, address: u8, params: &[u8]) -> Vec<u8> {
            let mut v = vec![0x11, 0x01, feature, address];
            v.extend_from_slice(params);
            v.resize(20, 0);
            v
        }
        let mut mock = MockTransport::default();
        mock.reads.extend([
            long(0x00, 0x0A, &[0x09]),             // root: Change Host at index 9
            long(0x09, 0x0A, &[0x02, 0x00]),       // getHostInfo: 2 hosts, on host 0
            long(0x00, 0x0A, &[0x0B]),             // root: Hosts Info at index 11
            long(0x0B, 0x1A, &[0x00, 0x01, 0x05]), // host 0 paired
            long(0xFF, 0x0B, &[0x2A, 0x07]),       // getHostDescriptor: error
            long(0x0B, 0x1A, &[0x01, 0x00, 0x05]), // host 1 empty
        ]);
        let mut ch = Channel::new(mock)
            .with_timeout(Duration::from_millis(10))
            .with_sw_id(SW_ID);

        let slots = Device::new(&mut ch, 1).host_slots().unwrap();

        assert_eq!(slots.len(), 2);
        assert!(slots[0].paired && slots[0].receiver.is_none());
        assert!(!slots[1].paired && slots[1].receiver.is_none());
        let descriptor_reads = ch
            .transport()
            .written
            .iter()
            .filter(|w| w[2] == 0x0B && w[3] >> 4 == 2)
            .count();
        assert_eq!(descriptor_reads, 1);
    }
}
