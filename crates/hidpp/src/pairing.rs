//! Bolt receiver pairing: discovery, pairing and unpairing.
//!
//! Message layouts are described in `docs/protocolo.md` ("Bolt pairing").
//! The parsers and builders do no I/O; [`Session`] drives them over a
//! [`Channel`]. Byte positions in comments count the whole frame (byte 3 is
//! the address/status byte, `params()[0]` is byte 4).

use std::time::Duration;

use crate::channel::Channel;
use crate::error::Error;
use crate::message::{Message, RECEIVER_INDEX, ReportKind};
use crate::receiver::DeviceKind;
use crate::transport::Transport;

/// HID++ 1.0 sub-ID for a short register write.
const WRITE_SHORT: u8 = 0x80;
/// HID++ 1.0 sub-ID for a long register write.
const WRITE_LONG: u8 = 0x82;
/// Register that starts and stops device discovery.
const REG_DISCOVERY: u8 = 0xC0;
/// Register that pairs, cancels pairing and unpairs.
const REG_PAIRING: u8 = 0xC1;

pub const DISCOVERY_STATUS_SUB_ID: u8 = 0x53;
pub const DEVICE_DISCOVERED_SUB_ID: u8 = 0x4F;
pub const PASSKEY_SUB_ID: u8 = 0x4D;
pub const PASSKEY_PRESSED_SUB_ID: u8 = 0x4E;
pub const PAIRING_STATUS_SUB_ID: u8 = 0x54;

/// Name bytes carried by one discovery name chunk.
const NAME_CHUNK_LEN: usize = 13;
/// Name bytes carried by each later chunk (no length byte).
const NAME_NEXT_CHUNK_LEN: usize = 14;
/// Authentication bit set when the passkey is typed on a keyboard.
const AUTH_KEYBOARD: u8 = 0x01;

/// Error reported by a discovery or pairing status notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingError {
    DeviceTimeout,
    Failed,
    Other(u8),
}

impl PairingError {
    fn from_code(code: u8) -> Option<Self> {
        match code {
            0x00 => None,
            0x01 => Some(Self::DeviceTimeout),
            0x02 => Some(Self::Failed),
            other => Some(Self::Other(other)),
        }
    }
}

/// Discovery status notification (`0x53`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoveryStatus {
    pub running: bool,
    pub error: Option<PairingError>,
}

/// First part of a device discovered notification (`0x4F`, byte 5 = 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoveredInfo {
    /// Sequence number tying the info and name parts together.
    pub sequence: u8,
    pub kind: DeviceKind,
    pub wpid: u16,
    /// Radio address, passed back unchanged when pairing.
    pub address: [u8; 6],
    /// Authentication method, passed back unchanged when pairing.
    pub authentication: u8,
}

/// Name part of a device discovered notification (`0x4F`, byte 5 >= 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameChunk {
    pub sequence: u8,
    /// Chunk number, from 1.
    pub chunk: u8,
    /// Total name length in bytes; only the first chunk carries it.
    pub total_len: Option<usize>,
    pub bytes: Vec<u8>,
}

/// One discovery notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Discovered {
    Info(DiscoveredInfo),
    Name(NameChunk),
}

/// State reported by a pairing status notification (`0x54`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingState {
    InProgress,
    /// Pairing succeeded; the device got this receiver slot.
    Paired {
        slot: u8,
    },
    /// Pairing ended without success (cancelled, timed out or failed).
    Ended(u8),
}

/// Pairing status notification (`0x54`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingStatus {
    pub state: PairingState,
    pub error: Option<PairingError>,
}

/// Parses a discovery status notification.
pub fn parse_discovery_status(msg: &Message) -> Option<DiscoveryStatus> {
    if msg.sub_id() != DISCOVERY_STATUS_SUB_ID {
        return None;
    }
    Some(DiscoveryStatus {
        running: msg.address() == 0x00,
        error: status_error(msg.params()),
    })
}

/// Discovery status error: sources disagree on byte 4 or 5 (both were `00`
/// in our captures); take the first non-zero one. The short `0x53` frame
/// carries nothing else there.
fn status_error(p: &[u8]) -> Option<PairingError> {
    PairingError::from_code(p[0]).or_else(|| PairingError::from_code(p[1]))
}

/// Parses a device discovered notification (info or name part).
pub fn parse_discovered(msg: &Message) -> Option<Discovered> {
    if msg.sub_id() != DEVICE_DISCOVERED_SUB_ID || msg.kind() == ReportKind::Short {
        return None;
    }
    let p = msg.params();
    let sequence = msg.address();
    // p[1] is frame byte 5: 0 = device info, >= 1 = name chunk number.
    if p[1] == 0 {
        let mut address = [0u8; 6];
        address.copy_from_slice(&p[6..12]);
        return Some(Discovered::Info(DiscoveredInfo {
            sequence,
            kind: DeviceKind::from(p[3]),
            wpid: u16::from_le_bytes([p[4], p[5]]),
            address,
            authentication: p[14],
        }));
    }
    // Chunk 1: frame byte 6 is the total length, name bytes follow.
    // Later chunks: name bytes start at frame byte 6.
    let (total_len, bytes) = if p[1] == 1 {
        (Some(usize::from(p[2])), &p[3..3 + NAME_CHUNK_LEN])
    } else {
        (None, &p[2..2 + NAME_NEXT_CHUNK_LEN])
    };
    Some(Discovered::Name(NameChunk {
        sequence,
        chunk: p[1],
        total_len,
        bytes: bytes.to_vec(),
    }))
}

/// Parses a passkey notification: six ASCII digits.
pub fn parse_passkey(msg: &Message) -> Option<String> {
    if msg.sub_id() != PASSKEY_SUB_ID || msg.kind() == ReportKind::Short {
        return None;
    }
    let digits = &msg.params()[..6];
    digits
        .iter()
        .all(u8::is_ascii_digit)
        .then(|| String::from_utf8_lossy(digits).into_owned())
}

/// Parses a pairing status notification.
pub fn parse_pairing_status(msg: &Message) -> Option<PairingStatus> {
    if msg.sub_id() != PAIRING_STATUS_SUB_ID {
        return None;
    }
    let p = msg.params();
    let state = match msg.address() {
        0x00 => PairingState::InProgress,
        // The new slot is in frame byte 11, only present in long reports.
        0x02 if p.len() > 7 => PairingState::Paired { slot: p[7] },
        other => PairingState::Ended(other),
    };
    // Frame byte 4 is the error; bytes 5-10 are the device address.
    Some(PairingStatus {
        state,
        error: PairingError::from_code(p[0]),
    })
}

/// Turns a passkey into the clicks to enter on a mouse: the decimal value
/// as 10 bits, most significant first, `R` = right click (1), `L` = left
/// click (0). Returns `None` if the passkey is not a number below 1024.
pub fn mouse_clicks(passkey: &str) -> Option<String> {
    let value: u16 = passkey.parse().ok()?;
    if value >= 1 << 10 {
        return None;
    }
    Some(
        (0..10)
            .rev()
            .map(|bit| if value >> bit & 1 == 1 { 'R' } else { 'L' })
            .collect(),
    )
}

/// Whether the passkey of a discovered device is typed on a keyboard.
pub fn is_keyboard_auth(authentication: u8) -> bool {
    authentication & AUTH_KEYBOARD != 0
}

/// Write that starts discovery for `timeout_s` seconds.
pub fn start_discovery(timeout_s: u8) -> Result<Message, Error> {
    Ok(Message::new(
        ReportKind::Short,
        RECEIVER_INDEX,
        WRITE_SHORT,
        REG_DISCOVERY,
        &[timeout_s, 0x01],
    )?)
}

/// Write that cancels discovery.
pub fn cancel_discovery() -> Result<Message, Error> {
    Ok(Message::new(
        ReportKind::Short,
        RECEIVER_INDEX,
        WRITE_SHORT,
        REG_DISCOVERY,
        &[0x00, 0x02],
    )?)
}

/// Write that pairs a discovered device into a slot chosen by the receiver.
pub fn pair(device: &DiscoveredInfo) -> Result<Message, Error> {
    let entropy = if is_keyboard_auth(device.authentication) {
        20
    } else {
        10
    };
    let mut params = vec![0x01, 0x00];
    params.extend_from_slice(&device.address);
    params.push(device.authentication);
    params.push(entropy);
    long_pairing_write(&params)
}

/// Write that cancels a pairing in progress.
pub fn cancel_pairing() -> Result<Message, Error> {
    long_pairing_write(&[0x02])
}

/// Write that unpairs the device in `slot`.
pub fn unpair(slot: u8) -> Result<Message, Error> {
    long_pairing_write(&[0x03, slot])
}

fn long_pairing_write(params: &[u8]) -> Result<Message, Error> {
    Ok(Message::new(
        ReportKind::Long,
        RECEIVER_INDEX,
        WRITE_LONG,
        REG_PAIRING,
        params,
    )?)
}

/// Collects discovery notifications into complete devices (info + name).
#[derive(Debug, Default)]
pub struct DiscoveryCollector {
    pending: Vec<(DiscoveredInfo, Vec<u8>, Option<usize>)>,
}

/// The name comes over the radio from any device in pairing mode: drop
/// control characters (terminal escapes) and trailing padding before it is
/// shown to anyone.
fn printable_name(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// A discovered device ready to be paired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub info: DiscoveredInfo,
    pub name: String,
}

impl DiscoveryCollector {
    /// Feeds one notification. Returns the device once its info and full
    /// name have arrived.
    pub fn feed(&mut self, discovered: Discovered) -> Option<DiscoveredDevice> {
        match discovered {
            Discovered::Info(info) => {
                self.pending.retain(|(i, _, _)| i.sequence != info.sequence);
                self.pending.push((info, Vec::new(), None));
                None
            }
            Discovered::Name(chunk) => {
                let pos = self
                    .pending
                    .iter()
                    .position(|(i, _, _)| i.sequence == chunk.sequence)?;
                let (_, name, total) = &mut self.pending[pos];
                if chunk.total_len.is_some() {
                    *total = chunk.total_len;
                }
                let offset = match chunk.chunk {
                    1 => 0,
                    n => NAME_CHUNK_LEN + usize::from(n - 2) * NAME_NEXT_CHUNK_LEN,
                };
                let end = offset + chunk.bytes.len();
                if name.len() < end {
                    name.resize(end, 0);
                }
                name[offset..end].copy_from_slice(&chunk.bytes);
                let total = (*total)?;
                if name.len() < total {
                    return None;
                }
                let (info, mut name, _) = self.pending.remove(pos);
                name.truncate(total);
                Some(DiscoveredDevice {
                    info,
                    name: printable_name(&name),
                })
            }
        }
    }
}

/// Something a pairing [`Session`] observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    DiscoveryRunning,
    DiscoveryEnded(Option<PairingError>),
    /// A device in pairing mode was found.
    Found(DiscoveredDevice),
    PairingInProgress,
    /// The passkey the user must enter on the device being paired.
    Passkey(String),
    /// The user pressed a passkey key (layout of the notification unknown).
    PasskeyPressed,
    Paired {
        slot: u8,
    },
    PairingEnded {
        state: u8,
        error: Option<PairingError>,
    },
}

/// Drives discovery and pairing on one Bolt receiver.
pub struct Session<'a, T> {
    channel: &'a mut Channel<T>,
    collector: DiscoveryCollector,
}

impl<'a, T: Transport> Session<'a, T> {
    pub fn new(channel: &'a mut Channel<T>) -> Self {
        Self {
            channel,
            collector: DiscoveryCollector::default(),
        }
    }

    /// Starts discovery for `timeout_s` seconds.
    pub fn start_discovery(&mut self, timeout_s: u8) -> Result<(), Error> {
        self.collector = DiscoveryCollector::default();
        self.channel.request(&start_discovery(timeout_s)?).map(drop)
    }

    pub fn cancel_discovery(&mut self) -> Result<(), Error> {
        self.channel.request(&cancel_discovery()?).map(drop)
    }

    /// Pairs a device found by discovery. The receiver picks the slot.
    pub fn pair(&mut self, device: &DiscoveredDevice) -> Result<(), Error> {
        self.channel.request(&pair(&device.info)?).map(drop)
    }

    pub fn cancel_pairing(&mut self) -> Result<(), Error> {
        self.channel.request(&cancel_pairing()?).map(drop)
    }

    /// Removes the device in `slot` from the receiver. Returns once the
    /// receiver acknowledges the write.
    pub fn unpair(&mut self, slot: u8) -> Result<(), Error> {
        self.channel.request(&unpair(slot)?).map(drop)
    }

    /// Waits up to `timeout` for the next pairing-related event. Returns
    /// `None` on timeout; other messages are skipped.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            let Some(msg) = self.channel.next_message(remaining)? else {
                return Ok(None);
            };
            if msg.device_index() != RECEIVER_INDEX {
                continue;
            }
            if let Some(event) = self.event(&msg) {
                return Ok(Some(event));
            }
        }
    }

    fn event(&mut self, msg: &Message) -> Option<Event> {
        if let Some(s) = parse_discovery_status(msg) {
            return Some(if s.running {
                Event::DiscoveryRunning
            } else {
                Event::DiscoveryEnded(s.error)
            });
        }
        if let Some(d) = parse_discovered(msg) {
            return self.collector.feed(d).map(Event::Found);
        }
        if let Some(p) = parse_passkey(msg) {
            return Some(Event::Passkey(p));
        }
        if msg.sub_id() == PASSKEY_PRESSED_SUB_ID {
            return Some(Event::PasskeyPressed);
        }
        parse_pairing_status(msg).map(|s| match s.state {
            PairingState::InProgress => Event::PairingInProgress,
            PairingState::Paired { slot } => Event::Paired { slot },
            PairingState::Ended(state) => Event::PairingEnded {
                state,
                error: s.error,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a frame from its first bytes, padded to the report length.
    fn frame(bytes: &[u8]) -> Message {
        let mut v = bytes.to_vec();
        v.resize(if v[0] == 0x10 { 7 } else { 20 }, 0);
        Message::decode(&v).unwrap()
    }

    const ADDRESS: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];

    fn info_frame(sequence: u8, auth: u8) -> Message {
        let mut b = vec![
            0x11, 0xFF, 0x4F, sequence, 0x00, 0x00, 0x00, 0x02, 0x34, 0xB0,
        ];
        b.extend_from_slice(&ADDRESS);
        b.extend_from_slice(&[0x00, 0x00, auth]);
        frame(&b)
    }

    fn name_frame(sequence: u8, chunk: u8, total: u8, name: &[u8]) -> Message {
        // Only the first chunk carries the total length.
        let mut b = vec![0x11, 0xFF, 0x4F, sequence, 0x00, chunk];
        if chunk == 1 {
            b.push(total);
        }
        b.extend_from_slice(name);
        frame(&b)
    }

    #[test]
    fn parses_discovery_status() {
        assert_eq!(
            parse_discovery_status(&frame(&[0x10, 0xFF, 0x53, 0x00])),
            Some(DiscoveryStatus {
                running: true,
                error: None
            })
        );
        // Ended with a timeout; the error byte may sit in byte 4 or 5.
        for b in [
            [0x10, 0xFF, 0x53, 0x01, 0x01, 0x00],
            [0x10, 0xFF, 0x53, 0x01, 0x00, 0x01],
        ] {
            assert_eq!(
                parse_discovery_status(&frame(&b)),
                Some(DiscoveryStatus {
                    running: false,
                    error: Some(PairingError::DeviceTimeout)
                })
            );
        }
        assert_eq!(
            parse_discovery_status(&frame(&[0x10, 0xFF, 0x54, 0x00])),
            None
        );
    }

    #[test]
    fn parses_discovered_info_and_name() {
        assert_eq!(
            parse_discovered(&info_frame(7, 0x00)),
            Some(Discovered::Info(DiscoveredInfo {
                sequence: 7,
                kind: DeviceKind::Mouse,
                wpid: 0xB034,
                address: ADDRESS,
                authentication: 0x00,
            }))
        );
        // A name chunk always carries 13 bytes; the collector trims them.
        let Some(Discovered::Name(chunk)) = parse_discovered(&name_frame(7, 1, 4, b"MX M")) else {
            panic!("expected a name chunk");
        };
        assert_eq!(
            (chunk.sequence, chunk.chunk, chunk.total_len),
            (7, 1, Some(4))
        );
        assert_eq!(&chunk.bytes[..4], b"MX M");
        assert_eq!(chunk.bytes.len(), 13);
        assert_eq!(parse_discovered(&frame(&[0x11, 0xFF, 0x41, 0x00])), None);
    }

    #[test]
    fn parses_passkey_and_rejects_non_digits() {
        let ok = frame(&[0x11, 0xFF, 0x4D, 0x00, b'0', b'0', b'0', b'5', b'1', b'3']);
        assert_eq!(parse_passkey(&ok).as_deref(), Some("000513"));
        let bad = frame(&[0x11, 0xFF, 0x4D, 0x00, b'0', b'x', b'0', b'5', b'1', b'3']);
        assert_eq!(parse_passkey(&bad), None);
    }

    #[test]
    fn parses_pairing_status() {
        assert_eq!(
            parse_pairing_status(&frame(&[0x11, 0xFF, 0x54, 0x00])),
            Some(PairingStatus {
                state: PairingState::InProgress,
                error: None
            })
        );
        let mut paired = vec![0x11, 0xFF, 0x54, 0x02, 0, 0, 0, 0, 0, 0, 0, 0x04];
        paired.resize(20, 0);
        assert_eq!(
            parse_pairing_status(&frame(&paired)),
            Some(PairingStatus {
                state: PairingState::Paired { slot: 4 },
                error: None
            })
        );
        assert_eq!(
            parse_pairing_status(&frame(&[0x11, 0xFF, 0x54, 0x01, 0x02])),
            Some(PairingStatus {
                state: PairingState::Ended(1),
                error: Some(PairingError::Failed)
            })
        );
    }

    #[test]
    fn discovered_name_drops_control_characters() {
        let mut c = DiscoveryCollector::default();
        let name = b"Ev\x1b[2Jil\x07"; // fits one 13-byte chunk
        c.feed(parse_discovered(&info_frame(2, 0x00)).unwrap());
        let found = c
            .feed(parse_discovered(&name_frame(2, 1, name.len() as u8, name)).unwrap())
            .unwrap();
        assert_eq!(found.name, "Ev[2Jil");
    }

    #[test]
    fn pairing_status_error_is_byte_4_only() {
        // Real frames: bytes 5-10 carry the device address (docs/protocolo.md).
        let in_progress = [
            0x11, 0xFF, 0x54, 0x00, 0x00, 0x95, 0x8D, 0x20, 0x02, 0xF9, 0xD7, 0x00,
        ];
        assert_eq!(
            parse_pairing_status(&frame(&in_progress)).unwrap().error,
            None
        );
        let ended = [
            0x11, 0xFF, 0x54, 0x01, 0x00, 0xBF, 0xF3, 0xC4, 0x88, 0x7C, 0xDC, 0x00,
        ];
        assert_eq!(
            parse_pairing_status(&frame(&ended)),
            Some(PairingStatus {
                state: PairingState::Ended(1),
                error: None
            })
        );
        let failed = [
            0x11, 0xFF, 0x54, 0x01, 0x02, 0xBF, 0xF3, 0xC4, 0x88, 0x7C, 0xDC,
        ];
        assert_eq!(
            parse_pairing_status(&frame(&failed)).unwrap().error,
            Some(PairingError::Failed)
        );
    }

    #[test]
    fn converts_passkey_to_mouse_clicks() {
        // 513 = 0b10_0000_0001.
        assert_eq!(mouse_clicks("000513").as_deref(), Some("RLLLLLLLLR"));
        assert_eq!(mouse_clicks("000000").as_deref(), Some("LLLLLLLLLL"));
        assert_eq!(mouse_clicks("001024"), None);
        assert_eq!(mouse_clicks("abc"), None);
    }

    #[test]
    fn builds_register_writes() {
        assert_eq!(
            start_discovery(30).unwrap().encode(),
            vec![0x10, 0xFF, 0x80, 0xC0, 30, 0x01, 0x00]
        );
        assert_eq!(
            cancel_discovery().unwrap().encode(),
            vec![0x10, 0xFF, 0x80, 0xC0, 0x00, 0x02, 0x00]
        );
        let mouse = DiscoveredInfo {
            sequence: 1,
            kind: DeviceKind::Mouse,
            wpid: 0xB034,
            address: ADDRESS,
            authentication: 0x00,
        };
        let mut expected = vec![0x11, 0xFF, 0x82, 0xC1, 0x01, 0x00];
        expected.extend_from_slice(&ADDRESS);
        expected.extend_from_slice(&[0x00, 10]);
        expected.resize(20, 0);
        assert_eq!(pair(&mouse).unwrap().encode(), expected);
        let keyboard = DiscoveredInfo {
            authentication: 0x01,
            ..mouse
        };
        assert_eq!(pair(&keyboard).unwrap().encode()[13], 20);
        let mut unpair_expected = vec![0x11, 0xFF, 0x82, 0xC1, 0x03, 0x03];
        unpair_expected.resize(20, 0);
        assert_eq!(unpair(3).unwrap().encode(), unpair_expected);
    }

    #[test]
    fn collects_device_once_name_is_complete() {
        let mut c = DiscoveryCollector::default();
        let name = b"MX Master 3S For Mac"; // 20 bytes: two chunks
        let parts = [
            info_frame(5, 0x00),
            name_frame(9, 1, 3, b"Old"), // other sequence: ignored
            name_frame(5, 1, name.len() as u8, &name[..13]),
            name_frame(5, 2, 0, &name[13..]),
        ];
        let mut found = Vec::new();
        for p in &parts {
            if let Some(d) = c.feed(parse_discovered(p).unwrap()) {
                found.push(d);
            }
        }
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "MX Master 3S For Mac");
        assert_eq!(found[0].info.address, ADDRESS);
    }

    #[test]
    fn collects_real_mx_master_discovery() {
        // Captured from an MX Master 3S on a Bolt receiver (docs/protocolo.md).
        // Chunk 1 carries the length byte; chunk 2 starts with name bytes.
        let reports: [&[u8]; 3] = [
            &[
                0x11, 0xFF, 0x4F, 0x00, 0x00, 0x00, 0x10, 0x02, 0x34, 0xB0, 0x95, 0x8D, 0x20, 0x02,
                0xF9, 0xD7, 0x01, 0x03, 0x02, 0xDA,
            ],
            &[
                0x11, 0xFF, 0x4F, 0x00, 0x00, 0x01, 0x0E, 0x4D, 0x58, 0x20, 0x4D, 0x61, 0x73, 0x74,
                0x65, 0x72, 0x20, 0x33, 0x53, 0x20,
            ],
            &[
                0x11, 0xFF, 0x4F, 0x00, 0x00, 0x02, 0x4D, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ];
        let mut c = DiscoveryCollector::default();
        let found: Vec<_> = reports
            .iter()
            .filter_map(|r| c.feed(parse_discovered(&Message::decode(r).unwrap()).unwrap()))
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "MX Master 3S M");
        assert_eq!(found[0].info.kind, DeviceKind::Mouse);
        assert_eq!(found[0].info.wpid, 0xB034);
        assert_eq!(found[0].info.address, [0x95, 0x8D, 0x20, 0x02, 0xF9, 0xD7]);
        assert!(!is_keyboard_auth(found[0].info.authentication));
    }

    mod session {
        use super::*;
        use crate::channel::tests::MockTransport;

        fn raw(bytes: &[u8]) -> Vec<u8> {
            frame(bytes).encode()
        }

        #[test]
        fn discovers_pairs_and_reports_passkey_and_slot() {
            let mut mock = MockTransport::default();
            // Ack of the discovery write, then notifications.
            mock.reads.push_back(raw(&[0x10, 0xFF, 0x80, 0xC0]));
            mock.reads.push_back(raw(&[0x10, 0xFF, 0x53, 0x00]));
            mock.reads
                .push_back(raw(&[0x10, 0x01, 0x41, 0x10, 0x01, 0x78, 0xb3])); // unrelated
            mock.reads.push_back(info_frame(3, 0x00).encode());
            mock.reads.push_back(name_frame(3, 1, 4, b"Test").encode());
            // Ack of the pair write, then pairing notifications.
            mock.reads.push_back(raw(&[0x11, 0xFF, 0x82, 0xC1]));
            mock.reads.push_back(raw(&[0x11, 0xFF, 0x54, 0x00]));
            mock.reads.push_back(raw(&[
                0x11, 0xFF, 0x4D, 0x00, b'0', b'0', b'0', b'5', b'1', b'3',
            ]));
            let mut paired = vec![0x11, 0xFF, 0x54, 0x02, 0, 0, 0, 0, 0, 0, 0, 0x04];
            paired.resize(20, 0);
            mock.reads.push_back(paired);
            let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(50));
            let mut s = Session::new(&mut ch);
            let t = Duration::from_millis(20);

            s.start_discovery(30).unwrap();
            assert_eq!(s.next_event(t).unwrap(), Some(Event::DiscoveryRunning));
            let Some(Event::Found(device)) = s.next_event(t).unwrap() else {
                panic!("expected a device");
            };
            assert_eq!(device.name, "Test");
            s.pair(&device).unwrap();
            assert_eq!(s.next_event(t).unwrap(), Some(Event::PairingInProgress));
            assert_eq!(
                s.next_event(t).unwrap(),
                Some(Event::Passkey("000513".into()))
            );
            assert_eq!(s.next_event(t).unwrap(), Some(Event::Paired { slot: 4 }));
            assert_eq!(s.next_event(t).unwrap(), None);

            let written = &ch.transport().written;
            assert_eq!(written[0], start_discovery(30).unwrap().encode());
            assert_eq!(written[1], pair(&device.info).unwrap().encode());
        }

        #[test]
        fn receiver_error_on_write_is_returned() {
            let mut mock = MockTransport::default();
            // HID++ 1.0 error: invalid value for register 0xC0.
            mock.reads
                .push_back(raw(&[0x10, 0xFF, 0x8F, 0x80, 0xC0, 0x03]));
            let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(50));

            let err = Session::new(&mut ch).start_discovery(30).unwrap_err();

            assert!(matches!(err, Error::Protocol(_)));
        }

        #[test]
        fn unpairs_a_slot() {
            let mut mock = MockTransport::default();
            mock.reads.push_back(raw(&[0x11, 0xFF, 0x82, 0xC1]));
            let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(50));

            Session::new(&mut ch).unpair(2).unwrap();

            let mut expected = vec![0x11, 0xFF, 0x82, 0xC1, 0x03, 0x02];
            expected.resize(20, 0);
            assert_eq!(ch.transport().written, vec![expected]);
        }

        #[test]
        fn unpair_error_is_returned() {
            let mut mock = MockTransport::default();
            // HID++ 1.0 error on register 0xC1 (long write).
            mock.reads
                .push_back(raw(&[0x10, 0xFF, 0x8F, 0x82, 0xC1, 0x03]));
            let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(50));

            let err = Session::new(&mut ch).unpair(6).unwrap_err();

            assert!(matches!(err, Error::Protocol(_)));
        }
    }
}
