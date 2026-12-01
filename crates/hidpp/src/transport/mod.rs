//! Raw HID report transport.
//!
//! The protocol layer only needs to write and read raw reports; everything
//! platform specific (hidraw on Linux, HID collections on Windows) lives
//! behind this trait so a daemon, a GUI or tests can plug their own.

use std::time::Duration;

use crate::error::Error;

#[cfg(feature = "hidapi")]
pub mod hidapi;

/// A bidirectional raw HID report pipe to one HID++ interface.
pub trait Transport {
    /// Writes one report, report ID included.
    fn write_report(&mut self, report: &[u8]) -> Result<(), Error>;

    /// Reads one report into `buf`, waiting at most `timeout`.
    /// Returns the number of bytes read, or `0` on timeout.
    fn read_report(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, Error>;
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn write_report(&mut self, report: &[u8]) -> Result<(), Error> {
        (**self).write_report(report)
    }

    fn read_report(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, Error> {
        (**self).read_report(buf, timeout)
    }
}
