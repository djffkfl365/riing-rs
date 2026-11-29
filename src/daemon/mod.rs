// SPDX-License-Identifier: GPL-3.0-or-later

//! riingd internals (docs/design/0005). Lives in the library so it can be
//! tested against `sim::FakeHub`.

pub mod config;
pub mod controller;
pub mod curve;
pub mod log;
pub mod sensors;
pub mod server;
pub mod worker;
