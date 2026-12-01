//! Request/reply exchange over a [`Transport`].

use std::time::{Duration, Instant};

use crate::error::Error;
use crate::message::{Message, ReportKind};
use crate::transport::Transport;

/// Default time to wait for a reply.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

/// Sends HID++ requests and waits for their matching replies, skipping
/// unrelated reports (notifications, input reports, other replies).
pub struct Channel<T> {
    transport: T,
    timeout: Duration,
}

impl<T: Transport> Channel<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            timeout: DEFAULT_TIMEOUT,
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
                tracing::trace!(?reply, "skipping unrelated report");
                continue;
            }
            tracing::debug!(?reply, "reply");
            return match reply.protocol_error() {
                Some(err) => Err(err.into()),
                None => Ok(reply),
            };
        }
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
    fn times_out_without_reply() {
        let mut ch = Channel::new(MockTransport::default()).with_timeout(Duration::from_millis(20));
        let req = Message::new(ReportKind::Short, RECEIVER_INDEX, 0x81, 0x02, &[]).unwrap();
        assert!(matches!(ch.request(&req), Err(Error::Timeout(_))));
    }
}
