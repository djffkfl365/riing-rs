// SPDX-License-Identifier: GPL-3.0-or-later
//
// riing - Linux driver for Thermaltake TT RGB Plus fan hubs.
//
// A Rust rewrite of linux_thermaltake_riing
// (https://github.com/chestm007/linux_thermaltake_riing),
// Copyright (C) 2018 Max Chesterfield, licensed GPL-2.0-or-later.

//! Protocol and device drivers for Thermaltake TT RGB Plus hubs.
//!
//! Layers, bottom up: [`hidraw`] and [`discovery`] (the kernel),
//! [`transport`] (reports), [`protocol`] and [`lighting`] (the hub's
//! commands), [`control`] and [`ipc`] (what riingctl uses), [`daemon`]
//! (riingd). Design notes: `docs/design/`.

pub mod control;
pub mod daemon;
pub mod device;
pub mod discovery;
pub mod error;
pub mod hidraw;
pub mod ipc;
pub mod lighting;
pub mod protocol;
#[cfg(test)]
pub(crate) mod sim;
pub mod transport;

pub use error::{Error, Result};
