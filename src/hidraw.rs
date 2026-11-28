// SPDX-License-Identifier: GPL-3.0-or-later

//! [`Transport`] over a Linux `/dev/hidrawN` node.
//!
//! - Writes are one `write()` of 65 bytes: report ID `0x00` + 64-byte report.
//!   The hub uses unnumbered reports, so the kernel strips the ID byte.
//! - Reads return the 64-byte report without an ID byte.
//! - The kernel never splits a report, so one `write()`/`read()` is always
//!   exactly one report, even with other programs on the same node.
//!
//! When the hub is unplugged, the kernel keeps our file descriptor but
//! `read()` fails with `EIO`, `write()` with `ENODEV`, and `poll()` reports
//! `POLLERR | POLLHUP` (drivers/hid/hidraw.c). All of these become
//! [`Error::Disconnected`].
//!
//! A `write()` waits for the USB transfer; usbhid gives up after about 5 s,
//! so a stuck hub can block a write that long.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

use crate::error::{Error, Result};
use crate::transport::{REPORT_LEN, Report, Transport};

pub struct HidrawDevice {
    file: File,
    path: PathBuf,
}

impl HidrawDevice {
    /// Open the node without locking it. Most callers want
    /// [`open_exclusive`](Self::open_exclusive) instead.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|source| Error::Open {
                path: path.clone(),
                source,
            })?;
        Ok(Self { file, path })
    }

    /// Open the node and take the riing lock on it, failing with
    /// [`Error::Busy`] if another riing process has it.
    pub fn open_exclusive(path: impl AsRef<Path>) -> Result<Self> {
        let dev = Self::open(path)?;
        dev.try_lock_exclusive()?;
        Ok(dev)
    }

    /// Wrap an already open file (tests use sockets in place of a hub).
    #[cfg(test)]
    pub(crate) fn from_file(file: File, path: impl Into<PathBuf>) -> Self {
        Self {
            file,
            path: path.into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Take an exclusive advisory lock on the node without waiting.
    ///
    /// Only riing processes check this lock (OpenRGB does not), see
    /// docs/design/0001. Released automatically when the device is dropped
    /// or the process exits.
    pub fn try_lock_exclusive(&self) -> Result<()> {
        loop {
            match flock(&self.file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(()),
                Err(Errno::INTR) => continue,
                Err(Errno::WOULDBLOCK) => return Err(Error::Busy(self.path.clone())),
                Err(e) => return Err(Error::Io(e.into())),
            }
        }
    }

    /// Turn an I/O error into [`Error::Disconnected`] when it means the hub
    /// is gone.
    fn classify(&self, e: io::Error) -> Error {
        if is_disconnect(&e) {
            Error::Disconnected(self.path.clone())
        } else {
            Error::Io(e)
        }
    }
}

/// `EIO` from read, `ENODEV` from write; `ESHUTDOWN` if the USB transfer
/// was cut off by the unplug.
fn is_disconnect(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error().map(Errno::from_raw_os_error),
        Some(Errno::IO | Errno::NODEV | Errno::SHUTDOWN)
    )
}

impl Transport for HidrawDevice {
    fn write_report(&mut self, report: &Report) -> Result<()> {
        let mut buf = [0u8; REPORT_LEN + 1];
        buf[1..].copy_from_slice(report);
        // Plain write(), not write_all(): a partial write must be reported,
        // never completed by a second write that the hub would see as a new
        // report. EINTR means nothing was written, so retrying is safe.
        let written = loop {
            match self.file.write(&buf) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.classify(e)),
            }
        };
        if written != buf.len() {
            return Err(Error::ShortWrite {
                written,
                expected: buf.len(),
            });
        }
        Ok(())
    }

    fn read_report(&mut self, timeout: Duration) -> Result<Option<Report>> {
        // A deadline too far away to represent just means "wait forever".
        let deadline = Instant::now().checked_add(timeout);
        loop {
            let remaining = match deadline {
                Some(d) => d.saturating_duration_since(Instant::now()),
                None => timeout,
            };
            // Too long for a timespec: wait without a timeout.
            let ts = Timespec::try_from(remaining).ok();
            let mut fds = [PollFd::new(&self.file, PollFlags::IN)];
            match poll(&mut fds, ts.as_ref()) {
                Ok(0) => return Ok(None),
                Ok(_) => {}
                // A signal cut the wait short: wait again for what is left.
                Err(Errno::INTR) => continue,
                Err(e) => return Err(Error::Io(e.into())),
            }
            let revents = fds[0].revents();
            // Queued reports stay readable after an unplug, so only give up
            // when there is nothing left to read.
            if !revents.contains(PollFlags::IN)
                && revents.intersects(PollFlags::ERR | PollFlags::HUP)
            {
                return Err(Error::Disconnected(self.path.clone()));
            }

            let mut report = [0u8; REPORT_LEN];
            // Shorter reports (if any) stay zero-padded.
            match self.file.read(&mut report) {
                // hidraw never returns 0 for a live device; treat it as EOF.
                Ok(0) => return Err(Error::Disconnected(self.path.clone())),
                Ok(_) => return Ok(Some(report)),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.classify(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::report;
    use rustix::net::{AddressFamily, SocketFlags, SocketType, recv, send, socketpair};
    use rustix::net::{RecvFlags, SendFlags};
    use std::os::fd::OwnedFd;

    /// A device whose "hub" end is the returned socket. SEQPACKET keeps
    /// message boundaries like hidraw does, and gives EOF/HUP on close.
    fn fake_hub() -> (HidrawDevice, OwnedFd) {
        let (ours, hub) = socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        (HidrawDevice::from_file(File::from(ours), "/dev/fake"), hub)
    }

    #[test]
    fn write_prepends_report_id() {
        let (mut dev, hub) = fake_hub();
        dev.write_report(&report(&[0x33, 0x51, 0x01])).unwrap();

        let mut buf = [0xaau8; 128];
        let (n, _) = recv(&hub, &mut buf, RecvFlags::empty()).unwrap();
        assert_eq!(n, REPORT_LEN + 1);
        assert_eq!(&buf[..4], &[0x00, 0x33, 0x51, 0x01]);
    }

    #[test]
    fn read_returns_one_report() {
        let (mut dev, hub) = fake_hub();
        send(&hub, &report(&[0x33, 0x51, 0x01, 0xff]), SendFlags::empty()).unwrap();

        let got = dev
            .read_report(Duration::from_millis(100))
            .unwrap()
            .unwrap();
        assert_eq!(&got[..4], &[0x33, 0x51, 0x01, 0xff]);
    }

    #[test]
    fn short_report_is_zero_padded() {
        let (mut dev, hub) = fake_hub();
        send(&hub, &[0x33, 0xfe], SendFlags::empty()).unwrap();

        let got = dev
            .read_report(Duration::from_millis(100))
            .unwrap()
            .unwrap();
        assert_eq!(got, report(&[0x33, 0xfe]));
    }

    #[test]
    fn read_times_out_with_none() {
        let (mut dev, _hub) = fake_hub();
        assert!(
            dev.read_report(Duration::from_millis(20))
                .unwrap()
                .is_none()
        );
        assert!(dev.read_report(Duration::ZERO).unwrap().is_none());
    }

    #[test]
    fn queued_report_survives_disconnect_then_errors() {
        let (mut dev, hub) = fake_hub();
        send(&hub, &report(&[0x33, 0x50]), SendFlags::empty()).unwrap();
        drop(hub);

        assert!(
            dev.read_report(Duration::from_millis(100))
                .unwrap()
                .is_some()
        );
        let err = dev.read_report(Duration::from_millis(100)).unwrap_err();
        assert!(matches!(err, Error::Disconnected(_)), "{err:?}");
    }

    #[test]
    fn disconnect_errnos_are_classified() {
        let errno = |e: Errno| io::Error::from_raw_os_error(e.raw_os_error());
        assert!(is_disconnect(&errno(Errno::IO)));
        assert!(is_disconnect(&errno(Errno::NODEV)));
        assert!(is_disconnect(&errno(Errno::SHUTDOWN)));
        assert!(!is_disconnect(&errno(Errno::ACCESS)));
        assert!(!is_disconnect(&io::Error::other("not an errno")));
    }

    #[test]
    fn second_lock_is_busy_until_first_is_dropped() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let first = HidrawDevice::open_exclusive(tmp.path()).unwrap();

        let err = HidrawDevice::open_exclusive(tmp.path()).err().unwrap();
        assert!(matches!(err, Error::Busy(_)), "{err:?}");

        drop(first);
        HidrawDevice::open_exclusive(tmp.path()).unwrap();
    }
}
