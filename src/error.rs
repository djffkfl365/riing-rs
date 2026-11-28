// SPDX-License-Identifier: GPL-3.0-or-later

//! Error type shared by all modules.

use std::io;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The reason is in [`std::error::Error::source`], not in the message,
    /// so error-chain printers do not show it twice.
    #[error("cannot open {}", path.display())]
    Open {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// Another riing process holds the lock on this hub (see docs/design/0001).
    #[error("{} is in use by another riing process", .0.display())]
    Busy(PathBuf),

    /// The hub was unplugged (or its driver unbound). The handle is dead;
    /// reopen the device once it comes back.
    #[error("{} was disconnected", .0.display())]
    Disconnected(PathBuf),

    /// The kernel accepted fewer bytes than one full report.
    #[error("short write: {written} of {expected} bytes")]
    ShortWrite { written: usize, expected: usize },

    /// No matching reply arrived before the deadline.
    #[error("timed out waiting for a reply from the hub")]
    Timeout,

    #[error(transparent)]
    Io(#[from] io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
