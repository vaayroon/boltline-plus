//! Receiver-side discovery through HID++ 1.0 registers.
//!
//! Register reads are sent to device index [`RECEIVER_INDEX`] with sub-ID
//! `0x81` (short register) or `0x83` (long register). See
//! `docs/protocolo.md` for the observed reply layouts.

use std::time::Duration;

use crate::channel::Channel;
use crate::error::{Error, Hidpp10ErrorCode, ProtocolError};
use crate::message::{Message, READ_LONG_REGISTER, RECEIVER_INDEX, REG_RECEIVER_INFO, ReportKind};
use crate::notification::parse_connection;
use crate::transport::Transport;

const READ_SHORT_REGISTER: u8 = 0x81;
const WRITE_SHORT_REGISTER: u8 = 0x80;
const REG_CONNECTION_STATE: u8 = 0x02;
/// Written to the connection state register: announce every paired device.
const ANNOUNCE_DEVICES: u8 = 0x02;
/// How long to wait for announcements still coming after the reply.
const ANNOUNCE_WAIT: Duration = Duration::from_millis(30);
const BOLT_PAIRING_INFO: u8 = 0x50;
const BOLT_DEVICE_NAME: u8 = 0x60;

/// Highest paired-device slot on a Bolt receiver.
pub const MAX_SLOTS: u8 = 6;

/// Known receiver models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverKind {
    Bolt,
}

impl ReceiverKind {
    /// Identifies a receiver by its USB product ID.
    pub fn from_product_id(pid: u16) -> Option<Self> {
        match pid {
            0xC548 => Some(Self::Bolt),
            _ => None,
        }
    }
}

/// Device kind reported in the pairing information (low nibble).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Keyboard,
    Mouse,
    Other(u8),
}

impl From<u8> for DeviceKind {
    fn from(v: u8) -> Self {
        match v & 0x0F {
            0x01 => Self::Keyboard,
            0x02 => Self::Mouse,
            other => Self::Other(other),
        }
    }
}

/// A device paired with a receiver slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedDevice {
    /// Slot, also the HID++ device index (`1..=6`).
    pub slot: u8,
    pub kind: DeviceKind,
    /// Wireless product ID.
    pub wpid: u16,
    /// Serial number as reported by the receiver (hex).
    pub serial: String,
    /// Name stored in the receiver, if readable.
    pub name: Option<String>,
}

/// Parses a Bolt pairing-information reply (`0xB5`, sub-register `0x5N`).
///
/// Layout: `[0x5N, kind, wpid_lo, wpid_hi, serial(4), ...]`.
pub fn parse_bolt_pairing_info(slot: u8, params: &[u8]) -> Option<PairedDevice> {
    if params.len() < 8 || params[0] != BOLT_PAIRING_INFO + slot {
        return None;
    }
    Some(PairedDevice {
        slot,
        kind: DeviceKind::from(params[1]),
        wpid: u16::from_le_bytes([params[2], params[3]]),
        serial: params[4..8].iter().map(|b| format!("{b:02X}")).collect(),
        name: None,
    })
}

/// Parses the first Bolt name chunk (`0xB5`, sub-register `0x6N`, chunk 1).
///
/// Layout: `[0x6N, chunk, total_len, bytes...]`. Returns the total length and
/// the bytes carried by this chunk.
pub fn parse_bolt_name_first_chunk(slot: u8, params: &[u8]) -> Option<(usize, &[u8])> {
    if params.len() < 3 || params[0] != BOLT_DEVICE_NAME + slot || params[1] != 1 {
        return None;
    }
    let total = usize::from(params[2]);
    let data = &params[3..];
    Some((total, &data[..total.min(data.len())]))
}

/// Parses a following Bolt name chunk: `[0x6N, chunk, bytes...]`.
pub fn parse_bolt_name_next_chunk(slot: u8, chunk: u8, params: &[u8]) -> Option<&[u8]> {
    if params.len() < 2 || params[0] != BOLT_DEVICE_NAME + slot || params[1] != chunk {
        return None;
    }
    Some(&params[2..])
}

/// HID++ 1.0 view of a receiver.
pub struct Receiver<'a, T> {
    channel: &'a mut Channel<T>,
}

impl<'a, T: Transport> Receiver<'a, T> {
    pub fn new(channel: &'a mut Channel<T>) -> Self {
        Self { channel }
    }

    fn read_short(&mut self, register: u8) -> Result<Message, Error> {
        let req = Message::new(
            ReportKind::Short,
            RECEIVER_INDEX,
            READ_SHORT_REGISTER,
            register,
            &[],
        )?;
        self.channel.request(&req)
    }

    fn read_long(&mut self, register: u8, params: &[u8]) -> Result<Message, Error> {
        let req = Message::new(
            ReportKind::Short,
            RECEIVER_INDEX,
            READ_LONG_REGISTER,
            register,
            params,
        )?;
        self.channel.request(&req)
    }

    /// Asks the receiver to announce every paired device and returns each
    /// one's slot and whether its link is up. Asking a device that is not
    /// connected waits for a timeout (seconds); this takes milliseconds.
    /// Every program reading the receiver also sees these announcements.
    pub fn link_states(&mut self) -> Result<Vec<(u8, bool)>, Error> {
        let req = Message::new(
            ReportKind::Short,
            RECEIVER_INDEX,
            WRITE_SHORT_REGISTER,
            REG_CONNECTION_STATE,
            &[ANNOUNCE_DEVICES, 0, 0],
        )?;
        self.channel.request(&req)?;
        let mut out = Vec::new();
        let mut seen = 0;
        // Bounded: other reports may keep coming.
        while seen < 64 {
            let Some(m) = self.channel.next_message(ANNOUNCE_WAIT)? else {
                break;
            };
            seen += 1;
            if let Some(c) = parse_connection(&m) {
                out.retain(|(slot, _)| *slot != c.index);
                out.push((c.index, c.link_up));
            }
        }
        Ok(out)
    }

    /// Number of devices currently connected to the receiver.
    pub fn connected_count(&mut self) -> Result<u8, Error> {
        Ok(self.read_short(REG_CONNECTION_STATE)?.params()[1])
    }

    /// Reads the device paired in `slot`, or `None` if the slot is empty.
    pub fn paired_device(&mut self, slot: u8) -> Result<Option<PairedDevice>, Error> {
        let info = match self.read_long(REG_RECEIVER_INFO, &[BOLT_PAIRING_INFO + slot]) {
            Ok(m) => m,
            Err(e) if is_empty_slot(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(mut device) = parse_bolt_pairing_info(slot, info.params()) else {
            tracing::warn!(slot, reply = ?info, "unexpected pairing info layout");
            return Ok(None);
        };
        device.name = match self.read_name(slot) {
            Ok(name) => name,
            Err(e) => {
                tracing::debug!(slot, error = %e, "could not read device name");
                None
            }
        };
        Ok(Some(device))
    }

    /// Lists every paired slot.
    pub fn paired_devices(&mut self) -> Result<Vec<PairedDevice>, Error> {
        let mut out = Vec::new();
        for slot in 1..=MAX_SLOTS {
            if let Some(d) = self.paired_device(slot)? {
                out.push(d);
            }
        }
        Ok(out)
    }

    fn read_name(&mut self, slot: u8) -> Result<Option<String>, Error> {
        let first = self.read_long(REG_RECEIVER_INFO, &[BOLT_DEVICE_NAME + slot, 1])?;
        let Some((total, bytes)) = parse_bolt_name_first_chunk(slot, first.params()) else {
            return Ok(None);
        };
        let mut name = bytes.to_vec();
        let mut chunk = 2u8;
        while name.len() < total && chunk <= 4 {
            let next = self.read_long(REG_RECEIVER_INFO, &[BOLT_DEVICE_NAME + slot, chunk])?;
            let Some(bytes) = parse_bolt_name_next_chunk(slot, chunk, next.params()) else {
                break;
            };
            let take = (total - name.len()).min(bytes.len());
            name.extend_from_slice(&bytes[..take]);
            chunk += 1;
        }
        Ok(Some(String::from_utf8_lossy(&name).trim_end().to_owned()))
    }
}

fn is_empty_slot(err: &Error) -> bool {
    matches!(
        err,
        Error::Protocol(ProtocolError::Hidpp10 {
            code: Hidpp10ErrorCode::UnknownDevice | Hidpp10ErrorCode::ResourceError,
            ..
        })
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::channel::tests::MockTransport;

    // Real replies from a Bolt receiver (see docs/protocolo.md).
    const MX_KEYS_S_INFO: [u8; 16] = [
        0x51, 0x01, 0x78, 0xB3, 0x88, 0x70, 0xD3, 0x16, 0x01, 0x01, 0x80, 0x14, 0x01, 0, 0, 0,
    ];
    const MX_MASTER_3S_INFO: [u8; 16] = [
        0x53, 0x02, 0x34, 0xB0, 0x23, 0x16, 0xAB, 0x08, 0x01, 0x03, 0x02, 0x0A, 0x01, 0, 0, 0,
    ];

    fn long_reply(params: &[u8]) -> Vec<u8> {
        let mut v = vec![0x11, 0xFF, 0x83, 0xB5];
        v.extend_from_slice(params);
        v.resize(20, 0);
        v
    }

    /// The receiver announces every paired device when asked (real reply
    /// from PC1's Bolt receiver, 12 ms); the mouse here is away.
    #[test]
    fn link_states_come_from_the_receiver_announcements() {
        let mut mock = MockTransport::default();
        mock.reads
            .push_back(vec![0x10, 0x01, 0x41, 0x10, 0x01, 0x78, 0xB3]);
        mock.reads
            .push_back(vec![0x10, 0x03, 0x41, 0x10, 0x42, 0x34, 0xB0]);
        mock.reads
            .push_back(vec![0x10, 0xFF, 0x80, 0x02, 0x00, 0x00, 0x00]);
        let mut ch = Channel::new(mock);

        let states = Receiver::new(&mut ch).link_states().unwrap();

        assert_eq!(states, vec![(1, true), (3, false)]);
        assert_eq!(
            ch_written(&ch),
            vec![vec![0x10, 0xFF, 0x80, 0x02, 0x02, 0x00, 0x00]]
        );
    }

    #[test]
    fn parses_real_bolt_pairing_info() {
        let kb = parse_bolt_pairing_info(1, &MX_KEYS_S_INFO).unwrap();
        assert_eq!(kb.kind, DeviceKind::Keyboard);
        assert_eq!(kb.wpid, 0xB378);
        assert_eq!(kb.serial, "8870D316");

        let mouse = parse_bolt_pairing_info(3, &MX_MASTER_3S_INFO).unwrap();
        assert_eq!(mouse.kind, DeviceKind::Mouse);
        assert_eq!(mouse.wpid, 0xB034);
        assert_eq!(mouse.serial, "2316AB08");
    }

    #[test]
    fn rejects_pairing_info_for_other_slot() {
        assert_eq!(parse_bolt_pairing_info(2, &MX_KEYS_S_INFO), None);
    }

    #[test]
    fn identifies_bolt_receiver() {
        assert_eq!(
            ReceiverKind::from_product_id(0xC548),
            Some(ReceiverKind::Bolt)
        );
        assert_eq!(ReceiverKind::from_product_id(0xC52B), None);
    }

    #[test]
    fn reads_paired_device_with_multi_chunk_name() {
        let mut mock = MockTransport::default();
        mock.reads.push_back(long_reply(&MX_MASTER_3S_INFO));
        mock.reads.push_back(long_reply(&[
            0x63, 0x01, 0x0E, b'M', b'X', b' ', b'M', b'a', b's', b't', b'e', b'r', b' ', b'3',
            b'S', b' ',
        ]));
        mock.reads.push_back(long_reply(&[0x63, 0x02, b'M']));
        let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(20));

        let dev = Receiver::new(&mut ch).paired_device(3).unwrap().unwrap();

        assert_eq!(dev.name.as_deref(), Some("MX Master 3S M"));
        assert_eq!(dev.kind, DeviceKind::Mouse);
    }

    #[test]
    fn empty_slot_is_none() {
        let mut mock = MockTransport::default();
        mock.reads
            .push_back(vec![0x10, 0xFF, 0x8F, 0x83, 0xB5, 0x08, 0x00]);
        let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(20));
        assert_eq!(Receiver::new(&mut ch).paired_device(2).unwrap(), None);
    }

    #[test]
    fn reads_connected_count() {
        let mut mock = MockTransport::default();
        mock.reads
            .push_back(vec![0x10, 0xFF, 0x81, 0x02, 0x00, 0x02, 0x00]);
        let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(20));
        assert_eq!(Receiver::new(&mut ch).connected_count().unwrap(), 2);
        assert_eq!(ch_written(&ch), vec![vec![0x10, 0xFF, 0x81, 0x02, 0, 0, 0]]);
    }

    fn ch_written(ch: &Channel<MockTransport>) -> Vec<Vec<u8>> {
        ch.transport().written.clone()
    }
}
