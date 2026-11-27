// SPDX-License-Identifier: GPL-3.0-or-later

//! Error type shared by all modules.

use std::io;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot open {}: {source}", path.display())]
    Open {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// Another riing process holds the lock on this hub (see docs/design/0001).
    #[error("{} is in use by another riing process", .0.display())]
    Busy(PathBuf),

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
