// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal logging to stderr; under systemd it ends up in the journal.

use std::fmt::Display;

pub fn info(msg: impl Display) {
    eprintln!("riingd: {msg}");
}

pub fn warn(msg: impl Display) {
    eprintln!("riingd: warning: {msg}");
}
