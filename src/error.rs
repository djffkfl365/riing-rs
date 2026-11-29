// SPDX-License-Identifier: GPL-3.0-or-later

//! Error type shared by all modules.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// The first bytes of a request, kept in errors so logs say which request
/// failed. Displayed as hex, without trailing zero padding: `33 51 01`,
/// `33 50`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header(pub [u8; 3]);

impl Header {
    pub fn of(request: &[u8]) -> Self {
        let mut h = [0u8; 3];
        let n = request.len().min(3);
        h[..n].copy_from_slice(&request[..n]);
        Header(h)
    }
}

impl fmt::Display for Header {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Commands are at least 2 bytes; a zero third byte is padding.
        let len = if self.0[2] == 0 { 2 } else { 3 };
        for (i, b) in self.0[..len].iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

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
    #[error("no reply to {request} from the hub")]
    Timeout { request: Header },

    /// The hub answered a SET or init with a status other than `fc`.
    #[error("hub rejected {request} (status {status:#04x})")]
    Rejected { request: Header, status: u8 },

    /// The hub still answered "not initialized" right after a successful init.
    #[error("hub stays uninitialized after init")]
    NotInitialized,

    /// riingd answered with an error (see `riing::ipc`).
    #[error("riingd: {0}")]
    Daemon(String),

    /// The caller asked for something the hub cannot do (checked before
    /// anything is sent).
    #[error("{0}")]
    InvalidArgument(&'static str),

    /// The reply matched the request but its contents make no sense.
    #[error("unexpected reply to {request}: {reason}")]
    BadReply {
        request: Header,
        reason: &'static str,
    },

    #[error(transparent)]
    Io(#[from] io::Error),
}

impl Error {
    /// Worth trying again later with the same handle: the hub is there but
    /// did not answer as expected this time. `Disconnected`, `Busy`, `Open`
    /// and other I/O errors need a new handle or a human instead.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Error::Timeout { .. }
                | Error::NotInitialized
                | Error::Rejected { .. }
                | Error::BadReply { .. }
        )
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_display_drops_padding() {
        assert_eq!(
            Header::of(&[0x33, 0x51, 0x01, 0xff]).to_string(),
            "33 51 01"
        );
        assert_eq!(Header::of(&[0x33, 0x50, 0x00]).to_string(), "33 50");
        assert_eq!(Header::of(&[0xfe, 0x33]).to_string(), "fe 33");
    }
}
