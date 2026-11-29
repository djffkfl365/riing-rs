// SPDX-License-Identifier: GPL-3.0-or-later

//! A software G3 hub for tests (docs/design/0002, "Verifying without
//! hardware").
//!
//! It answers like the real hub as far as we know it: `33 fe` until it
//! gets `fe 33`, `fc` on accepted SETs, fan status with an RPM derived from
//! the set speed. Knobs inject the trouble a real system has: replies to
//! other programs (OpenRGB), lost replies, a hub that resets itself.

use std::collections::VecDeque;
use std::time::Duration;

use crate::error::Result;
use crate::transport::{Report, Transport, report};

pub const PORTS: usize = 5;

pub struct FakeHub {
    pub initialized: bool,
    /// If true, `fe 33` is answered with `fc` but the hub stays
    /// uninitialized (a broken hub; must not make us loop).
    pub init_does_nothing: bool,
    /// Set speed per port (index 0 = port 1), in percent.
    pub speeds: [u8; PORTS],
    /// Which ports have a fan connected; empty ports report 0 RPM.
    pub connected: [bool; PORTS],
    pub firmware: [u8; 3],
    /// Replies from "another program", queued before each of our replies.
    pub noise: Vec<Report>,
    /// One-off foreign replies: batch N is queued before the reply to
    /// request N (0-based) only.
    pub noise_per_write: VecDeque<Vec<Report>>,
    /// Number of upcoming requests whose reply gets lost.
    pub drop_replies: u32,
    /// Indexes (0-based, in `requests`) of requests whose reply gets lost.
    pub drop_reply_to: Vec<usize>,
    /// Status byte of the init reply (`fc` = accepted).
    pub init_status: u8,
    /// Answer SETs with this status instead of `fc`.
    pub set_status: u8,
    /// Last lighting packet per port (index 0 = port 1).
    pub lighting: [Option<Report>; PORTS],
    /// Every request received, in order.
    pub requests: Vec<Report>,
    pub(crate) queued: VecDeque<Report>,
}

impl Default for FakeHub {
    fn default() -> Self {
        Self {
            initialized: false,
            init_does_nothing: false,
            speeds: [60; PORTS],
            connected: [true, true, true, false, false],
            firmware: [2, 0, 3],
            noise: Vec::new(),
            noise_per_write: VecDeque::new(),
            drop_replies: 0,
            drop_reply_to: Vec::new(),
            init_status: 0xfc,
            set_status: 0xfc,
            lighting: [None; PORTS],
            requests: Vec::new(),
            queued: VecDeque::new(),
        }
    }
}

impl FakeHub {
    /// A hub that has already been initialized (by us or by OpenRGB).
    pub fn initialized() -> Self {
        Self {
            initialized: true,
            ..Self::default()
        }
    }

    /// Simulated RPM: about 1750 RPM at 100 %, like a Pure Plus 12.
    pub fn rpm(&self, port_index: usize) -> u16 {
        if self.connected[port_index] {
            u16::from(self.speeds[port_index]) * 175 / 10
        } else {
            0
        }
    }

    fn reply_to(&mut self, req: &Report) -> Option<Report> {
        match (req[0], req[1]) {
            (0xfe, 0x33) => {
                if !self.init_does_nothing && self.init_status == 0xfc {
                    self.initialized = true;
                }
                return Some(report(&[0xfe, 0x33, self.init_status]));
            }
            (0x32, 0x53) => panic!("riing must never send save-profile (32 53)"),
            _ if !self.initialized => return Some(report(&[0x33, 0xfe])),
            _ => {}
        }

        let port = usize::from(req[2]);
        let port_index = (1..=PORTS).contains(&port).then(|| port - 1);
        match (req[0], req[1], port_index) {
            (0x33, 0x50, _) => {
                let [a, b, c] = self.firmware;
                Some(report(&[0x33, 0x50, a, b, c]))
            }
            (0x33, 0x51, Some(i)) => {
                let [lo, hi] = self.rpm(i).to_le_bytes();
                Some(report(&[0x33, 0x51, req[2], 0xff, self.speeds[i], lo, hi]))
            }
            (0x32, 0x51, Some(i)) if req[3] == 0x01 && req[4] <= 100 => {
                if self.set_status == 0xfc {
                    self.speeds[i] = req[4];
                }
                Some(report(&[0x32, 0x51, self.set_status]))
            }
            (0x32, 0x52, Some(i)) => {
                if self.set_status == 0xfc {
                    self.lighting[i] = Some(*req);
                }
                Some(report(&[0x32, 0x52, self.set_status]))
            }
            // Unknown command or bad argument: real hub behavior unknown
            // (Hub never sends these), stay silent.
            _ => None,
        }
    }
}

impl Transport for FakeHub {
    fn write_report(&mut self, report: &Report) -> Result<()> {
        let index = self.requests.len();
        self.requests.push(*report);
        self.queued.extend(self.noise.iter().copied());
        if let Some(batch) = self.noise_per_write.pop_front() {
            self.queued.extend(batch);
        }
        let reply = self.reply_to(report);
        if self.drop_reply_to.contains(&index) {
            // lost
        } else if self.drop_replies > 0 {
            self.drop_replies -= 1;
        } else if let Some(r) = reply {
            self.queued.push_back(r);
        }
        Ok(())
    }

    /// Never waits: what is queued is all that will ever arrive.
    fn read_report(&mut self, _timeout: Duration) -> Result<Option<Report>> {
        Ok(self.queued.pop_front())
    }
}
