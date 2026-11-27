// SPDX-License-Identifier: GPL-3.0-or-later

//! [`Transport`] over a Linux `/dev/hidrawN` node.
//!
//! - Writes are one `write()` of 65 bytes: report ID `0x00` + 64-byte report.
//!   The hub uses unnumbered reports, so the kernel strips the ID byte.
//! - Reads return the 64-byte report without an ID byte.
//! - The kernel never splits a report, so one `write()`/`read()` is always
//!   exactly one report, even with other programs on the same node.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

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

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Take an exclusive advisory lock on the node without waiting.
    ///
    /// Only riing processes check this lock (OpenRGB does not), see
    /// docs/design/0001. Released automatically when the device is dropped
    /// or the process exits.
    pub fn try_lock_exclusive(&self) -> Result<()> {
        match flock(&self.file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(()),
            Err(Errno::WOULDBLOCK) => Err(Error::Busy(self.path.clone())),
            Err(e) => Err(Error::Io(e.into())),
        }
    }
}

impl Transport for HidrawDevice {
    fn write_report(&mut self, report: &Report) -> Result<()> {
        let mut buf = [0u8; REPORT_LEN + 1];
        buf[1..].copy_from_slice(report);
        // Plain write(), not write_all(): a partial write must be reported,
        // never completed by a second write that the hub would see as a new report.
        let written = self.file.write(&buf)?;
        if written != buf.len() {
            return Err(Error::ShortWrite {
                written,
                expected: buf.len(),
            });
        }
        Ok(())
    }

    fn read_report(&mut self, timeout: Duration) -> Result<Option<Report>> {
        let timeout = Timespec::try_from(timeout).map_err(|_| Error::Io(Errno::INVAL.into()))?;
        let mut fds = [PollFd::new(&self.file, PollFlags::IN)];
        if poll(&mut fds, Some(&timeout)).map_err(std::io::Error::from)? == 0 {
            return Ok(None);
        }
        let mut report = [0u8; REPORT_LEN];
        // Shorter reports (if any) stay zero-padded. Unplugged hub -> ENODEV.
        match self.file.read(&mut report)? {
            0 => Ok(None),
            _ => Ok(Some(report)),
        }
    }
}
