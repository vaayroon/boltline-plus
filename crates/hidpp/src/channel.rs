//! Request/reply exchange over a [`Transport`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::error::Error;
use crate::message::{Message, ReportKind};
use crate::transport::Transport;

/// Default time to wait for a reply.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

/// Unrelated HID++ messages kept while waiting for a reply. When full, the
/// oldest is dropped.
const MAX_PENDING: usize = 64;

/// Software IDs a channel puts in its HID++ 2.0 requests.
#[derive(Debug, Clone, Copy)]
enum SwIds {
    /// Always the same one.
    Fixed(u8),
    /// The next of `1..=15` at each request, after the last one used.
    Rotating { last: u8 },
    /// The next of `1..=15` from a counter that other channels draw from
    /// too, shifted by the process ID.
    Shared(&'static AtomicU32),
}

/// Counter behind the software IDs of every channel of this process. Every
/// program reading a device sees every reply, and a reply carries only the
/// software ID to tell whose request it answers (a name chunk does not even
/// say which offset it is). One counter for the whole process means two
/// channels reading at the same moment (the daemon's watcher and a Flow
/// lookup) never use the same software ID; the process ID shifts it between
/// processes, so two programs rarely do.
static PROCESS_SW_IDS: AtomicU32 = AtomicU32::new(0);

fn shared_sw_id(counter: &AtomicU32) -> u8 {
    let n = counter.fetch_add(1, Ordering::Relaxed);
    u8::try_from(n.wrapping_add(std::process::id()) % 15).unwrap_or(0) + 1
}

/// Sends HID++ requests and waits for their matching replies. Unrelated
/// HID++ messages received meanwhile (notifications, other replies) are
/// kept for [`Channel::next_message`]; non-HID++ reports are skipped.
pub struct Channel<T> {
    transport: T,
    timeout: Duration,
    pending: VecDeque<Message>,
    sw_ids: SwIds,
}

impl<T: Transport> Channel<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            timeout: DEFAULT_TIMEOUT,
            pending: VecDeque::new(),
            sw_ids: SwIds::Shared(&PROCESS_SW_IDS),
        }
    }

    /// Underlying transport.
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Changes the reply timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Uses always `sw_id` (`1..=15`; out of range becomes `1`) instead of
    /// rotating software IDs.
    pub fn with_sw_id(mut self, sw_id: u8) -> Self {
        let sw_id = if (1..=15).contains(&sw_id) { sw_id } else { 1 };
        self.sw_ids = SwIds::Fixed(sw_id);
        self
    }

    /// Rotates software IDs starting after `last` (`0` starts at `1`).
    pub fn with_sw_id_seed(mut self, last: u8) -> Self {
        self.sw_ids = SwIds::Rotating { last };
        self
    }

    /// Draws software IDs from `counter` instead of the process-wide one.
    #[cfg(test)]
    fn with_shared_sw_ids(mut self, counter: &'static AtomicU32) -> Self {
        self.sw_ids = SwIds::Shared(counter);
        self
    }

    /// Software ID for the next HID++ 2.0 request (`1..=15`; `0` is for
    /// device notifications).
    pub fn next_sw_id(&mut self) -> u8 {
        match &mut self.sw_ids {
            SwIds::Fixed(id) => *id,
            SwIds::Rotating { last } => {
                *last = *last % 15 + 1;
                *last
            }
            SwIds::Shared(counter) => shared_sw_id(counter),
        }
    }

    /// Sends a message without waiting for a reply. Used for commands after
    /// which the device may disconnect (e.g. changing host).
    pub fn send(&mut self, message: &Message) -> Result<(), Error> {
        tracing::debug!(?message, "send (no reply expected)");
        self.transport.write_report(&message.encode())
    }

    /// Sends `request` and returns its reply. Error replies become
    /// [`Error::Protocol`].
    pub fn request(&mut self, request: &Message) -> Result<Message, Error> {
        tracing::debug!(?request, "request");
        self.transport.write_report(&request.encode())?;
        let deadline = Instant::now() + self.timeout;
        let mut buf = [0u8; ReportKind::VeryLong.report_len()];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::Timeout(self.timeout));
            }
            let n = self.transport.read_report(&mut buf, remaining)?;
            if n == 0 {
                continue;
            }
            let Ok(reply) = Message::decode(&buf[..n]) else {
                continue;
            };
            if !reply.answers(request) {
                tracing::trace!(?reply, "keeping unrelated message");
                self.keep(reply);
                continue;
            }
            tracing::debug!(?reply, "reply");
            return match reply.protocol_error() {
                Some(err) => Err(err.into()),
                None => Ok(reply),
            };
        }
    }

    /// Returns the next HID++ message: first those kept by
    /// [`Channel::request`], then new ones read within `timeout`. Returns
    /// `None` on timeout.
    pub fn next_message(&mut self, timeout: Duration) -> Result<Option<Message>, Error> {
        if let Some(m) = self.pending.pop_front() {
            return Ok(Some(m));
        }
        let deadline = Instant::now() + timeout;
        let mut buf = [0u8; ReportKind::VeryLong.report_len()];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            let n = self.transport.read_report(&mut buf, remaining)?;
            if n == 0 {
                continue;
            }
            if let Ok(m) = Message::decode(&buf[..n]) {
                return Ok(Some(m));
            }
        }
    }

    fn keep(&mut self, message: Message) {
        if self.pending.len() == MAX_PENDING {
            self.pending.pop_front();
        }
        self.pending.push_back(message);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::error::{Hidpp10ErrorCode, ProtocolError};
    use crate::message::{FunctionCall, RECEIVER_INDEX};

    /// Scripted transport: records writes and replays queued reads.
    #[derive(Default)]
    pub(crate) struct MockTransport {
        pub written: Vec<Vec<u8>>,
        pub reads: VecDeque<Vec<u8>>,
        /// When set, reading fails once `reads` is empty (device unplugged).
        pub fail_when_empty: bool,
    }

    impl Transport for MockTransport {
        fn write_report(&mut self, report: &[u8]) -> Result<(), Error> {
            self.written.push(report.to_vec());
            Ok(())
        }

        fn read_report(&mut self, buf: &mut [u8], _timeout: Duration) -> Result<usize, Error> {
            match self.reads.pop_front() {
                Some(r) => {
                    buf[..r.len()].copy_from_slice(&r);
                    Ok(r.len())
                }
                None if self.fail_when_empty => {
                    Err(Error::transport(std::io::Error::other("device unplugged")))
                }
                None => Ok(0),
            }
        }
    }

    fn long(bytes: &[u8]) -> Vec<u8> {
        let mut v = bytes.to_vec();
        v.resize(20, 0);
        v
    }

    #[test]
    fn returns_matching_reply_after_skipping_unrelated_reports() {
        let mut mock = MockTransport::default();
        mock.reads.push_back(vec![0x01, 0x02, 0x03]); // keyboard input report
        mock.reads.push_back(long(&[0x11, 0x02, 0x00, 0x0A])); // other device
        mock.reads
            .push_back(long(&[0x11, 0x01, 0x00, 0x0A, 0x04, 0x05]));
        let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(50));
        let req = Message::feature_request(1, 0, FunctionCall::new(0, 0xA).unwrap(), &[]).unwrap();

        let reply = ch.request(&req).unwrap();

        assert_eq!(&reply.params()[..2], &[0x04, 0x05]);
        assert_eq!(ch.transport.written, vec![req.encode()]);
    }

    #[test]
    fn maps_error_reply_to_protocol_error() {
        let mut mock = MockTransport::default();
        mock.reads
            .push_back(vec![0x10, 0xFF, 0x8F, 0x81, 0x02, 0x02, 0x00]);
        let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(50));
        let req = Message::new(ReportKind::Short, RECEIVER_INDEX, 0x81, 0x02, &[]).unwrap();

        let err = ch.request(&req).unwrap_err();

        assert!(matches!(
            err,
            Error::Protocol(ProtocolError::Hidpp10 {
                code: Hidpp10ErrorCode::InvalidAddress,
                ..
            })
        ));
    }

    #[test]
    fn keeps_unrelated_messages_for_next_message() {
        let mut mock = MockTransport::default();
        let event = long(&[0x11, 0x01, 0x0a, 0x00, 0x00, 0x01]);
        mock.reads.push_back(event.clone());
        mock.reads
            .push_back(long(&[0x11, 0x03, 0x00, 0x0A, 0x04, 0x05]));
        let mut ch = Channel::new(mock).with_timeout(Duration::from_millis(50));
        let req = Message::feature_request(3, 0, FunctionCall::new(0, 0xA).unwrap(), &[]).unwrap();

        ch.request(&req).unwrap();

        let next = ch.next_message(Duration::from_millis(10)).unwrap();
        assert_eq!(next, Some(Message::decode(&event).unwrap()));
        assert_eq!(ch.next_message(Duration::from_millis(10)).unwrap(), None);
    }

    #[test]
    fn next_message_skips_non_hidpp_reports() {
        let mut mock = MockTransport::default();
        mock.reads.push_back(vec![0x01, 0x02, 0x03]);
        let event = vec![0x10, 0x01, 0x41, 0x10, 0x41, 0x78, 0xb3];
        mock.reads.push_back(event.clone());
        let mut ch = Channel::new(mock);

        let next = ch.next_message(Duration::from_millis(10)).unwrap();

        assert_eq!(next, Some(Message::decode(&event).unwrap()));
    }

    #[test]
    fn software_ids_rotate_through_1_to_15() {
        let mut ch = Channel::new(MockTransport::default()).with_sw_id_seed(14);
        let ids: Vec<u8> = (0..3).map(|_| ch.next_sw_id()).collect();
        assert_eq!(ids, vec![15, 1, 2]);
        let mut fresh = Channel::new(MockTransport::default());
        assert!((0..40).all(|_| (1..=15).contains(&fresh.next_sw_id())));
        let mut fixed = Channel::new(MockTransport::default()).with_sw_id(0x0A);
        assert_eq!((fixed.next_sw_id(), fixed.next_sw_id()), (0x0A, 0x0A));
    }

    /// Two channels reading at the same time (the daemon's watcher and a
    /// Flow lookup) must not hand out the same software ID: 15 requests in
    /// a row, from either channel, all get different ones.
    #[test]
    fn channels_of_one_process_do_not_share_software_ids() {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let mut a = Channel::new(MockTransport::default()).with_shared_sw_ids(&COUNTER);
        let mut b = Channel::new(MockTransport::default()).with_shared_sw_ids(&COUNTER);
        let mut ids: Vec<u8> = (0..8).map(|_| a.next_sw_id()).collect();
        ids.extend((0..7).map(|_| b.next_sw_id()));
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 15, "{ids:?}");
        assert!(ids.iter().all(|id| (1..=15).contains(id)));
    }

    /// Verifier probe: a fixed software ID out of range is never used.
    #[test]
    fn fixed_sw_id_is_always_valid() {
        for bad in [0, 16, 0xFF] {
            let mut ch = Channel::new(MockTransport::default()).with_sw_id(bad);
            assert!((1..=15).contains(&ch.next_sw_id()));
        }
    }

    #[test]
    fn times_out_without_reply() {
        let mut ch = Channel::new(MockTransport::default()).with_timeout(Duration::from_millis(20));
        let req = Message::new(ReportKind::Short, RECEIVER_INDEX, 0x81, 0x02, &[]).unwrap();
        assert!(matches!(ch.request(&req), Err(Error::Timeout(_))));
    }
}
