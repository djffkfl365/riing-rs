// SPDX-License-Identifier: GPL-3.0-or-later

//! G3 hub commands on top of any [`Transport`] (docs/design/0002).
//!
//! [`Hub`] turns "read fan 2" into the right bytes, picks our reply out of
//! whatever else is on the wire, re-initializes the hub when it says it is
//! not initialized, and retries lost replies.

use std::fmt;

use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::error::{Error, Header, Result};
use crate::lighting::Effect;
use crate::transport::{self, Report, Transport, report};

const GET: u8 = 0x33;
const SET: u8 = 0x32;
const FAN: u8 = 0x51;
const LIGHT: u8 = 0x52;
const FIRMWARE: u8 = 0x50;
const INIT: [u8; 2] = [0xfe, 0x33];
/// Status byte (`reply[2]`) of an accepted SET or init.
const OK: u8 = 0xfc;
/// Reply to any command sent before init.
const NOT_INITIALIZED: [u8; 2] = [0x33, 0xfe];
/// Fan mode byte of `32 51`: fixed speed in percent.
const FAN_MODE_FIXED: u8 = 0x01;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(250);
pub const DEFAULT_RETRIES: u32 = 2;
/// Re-inits allowed per command. More than one because a `33 fe` meant for
/// another program can look like ours (design 0001, section 3).
const MAX_REINITS: u32 = 2;

/// A hub port, 1 to 5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Port(u8);

impl TryFrom<u8> for Port {
    type Error = String;

    fn try_from(n: u8) -> std::result::Result<Self, String> {
        Port::new(n).ok_or_else(|| format!("port {n}: ports are 1 to 5"))
    }
}

impl From<Port> for u8 {
    fn from(p: Port) -> u8 {
        p.0
    }
}

impl Port {
    pub const ALL: [Port; 5] = [Port(1), Port(2), Port(3), Port(4), Port(5)];

    pub fn new(n: u8) -> Option<Self> {
        (1..=5).contains(&n).then_some(Port(n))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

impl fmt::Display for Port {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A fan speed, 0 to 100 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Percent(u8);

impl TryFrom<u8> for Percent {
    type Error = String;

    fn try_from(n: u8) -> std::result::Result<Self, String> {
        Percent::new(n).ok_or_else(|| format!("{n}%: must be 0 to 100"))
    }
}

impl From<Percent> for u8 {
    fn from(p: Percent) -> u8 {
        p.0
    }
}

impl Percent {
    pub fn new(n: u8) -> Option<Self> {
        (n <= 100).then_some(Percent(n))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanStatus {
    pub port: Port,
    /// Speed the hub was told to run at.
    pub speed: Percent,
    /// Measured speed. 0 when no fan is connected.
    pub rpm: u16,
    /// `reply[3]`: always `ff` so far, meaning unknown.
    pub unknown: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareVersion {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
}

impl fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// One G3 hub. Sends nothing until the first command (lazy init).
pub struct Hub<T: Transport> {
    transport: T,
    timeout: Duration,
    retries: u32,
    init_count: u64,
}

impl<T: Transport> Hub<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            timeout: DEFAULT_TIMEOUT,
            retries: DEFAULT_RETRIES,
            init_count: 0,
        }
    }

    /// How long to wait for each reply.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// How many times to resend a request whose reply never came.
    pub fn with_retries(mut self, retries: u32) -> Self {
        self.retries = retries;
        self
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    /// How many times this `Hub` has initialized the hub, including the
    /// automatic re-inits. If init turns out to reset fan speeds (design
    /// 0001, open question 1), the daemon re-applies its state when this
    /// changes.
    pub fn init_count(&self) -> u64 {
        self.init_count
    }

    /// Send `fe 33`. Normally not needed: every command does it on demand.
    pub fn init(&mut self) -> Result<()> {
        let reply = self.retrying(&INIT, |hub| hub.exchange(&INIT, 2, false))?;
        check_status(&INIT, &reply)?;
        self.init_count += 1;
        Ok(())
    }

    pub fn firmware_version(&mut self) -> Result<FirmwareVersion> {
        let reply = self.request(&[GET, FIRMWARE], 2)?;
        Ok(FirmwareVersion {
            major: reply[2],
            minor: reply[3],
            patch: reply[4],
        })
    }

    pub fn fan_status(&mut self, port: Port) -> Result<FanStatus> {
        let req = [GET, FAN, port.0];
        let reply = self.request(&req, 3)?;
        let speed = Percent::new(reply[4]).ok_or(Error::BadReply {
            request: Header::of(&req),
            reason: "speed above 100%",
        })?;
        Ok(FanStatus {
            port,
            speed,
            rpm: u16::from_le_bytes([reply[5], reply[6]]),
            unknown: reply[3],
        })
    }

    pub fn set_fan_speed(&mut self, port: Port, speed: Percent) -> Result<()> {
        let req = [SET, FAN, port.0, FAN_MODE_FIXED, speed.0];
        // The reply (`32 51 fc`) does not echo the port, see design 0002.
        let reply = self.request(&req, 2)?;
        check_status(&req, &reply)
    }

    /// Show `effect` on the LEDs of `port` (design 0003). Not saved on the
    /// hub: a power cycle brings back the hub's own profile.
    pub fn set_lighting(&mut self, port: Port, effect: &Effect) -> Result<()> {
        let (mode, colors) = effect.encode()?;
        let mut req = vec![SET, LIGHT, port.0, mode];
        req.extend_from_slice(&colors);
        // Like `32 51`, the reply (`32 52 fc`) does not echo the port.
        let reply = self.request(&req, 2)?;
        check_status(&req, &reply)
    }

    /// Send a command: init on `33 fe` (at most [`MAX_REINITS`] times),
    /// resend on timeout.
    ///
    /// Worst case with the defaults: 3 sends, then 2 × (3 init sends + 3
    /// sends), 15 timeouts in total (~3.75 s at 250 ms). Only a hub that is
    /// gone or broken gets there.
    fn request(&mut self, req: &[u8], header_len: usize) -> Result<Report> {
        let mut reinits = 0;
        loop {
            let reply = self.retrying(req, |hub| hub.exchange(req, header_len, true))?;
            if !reply.starts_with(&NOT_INITIALIZED) {
                return Ok(reply);
            }
            if reinits == MAX_REINITS {
                return Err(Error::NotInitialized);
            }
            self.init()?;
            reinits += 1;
        }
    }

    /// Run `op`, running it again up to `self.retries` times on timeout.
    fn retrying<F>(&mut self, req: &[u8], mut op: F) -> Result<Report>
    where
        F: FnMut(&mut Self) -> Result<Report>,
    {
        let mut attempts_left = self.retries;
        loop {
            match op(self) {
                Err(Error::Timeout { .. }) if attempts_left > 0 => attempts_left -= 1,
                Err(Error::Timeout { .. }) => {
                    return Err(Error::Timeout {
                        request: Header::of(req),
                    });
                }
                other => return other,
            }
        }
    }

    /// One write and the matching reply. `33 fe` counts as a match when
    /// `accept_not_initialized`, so we notice an uninitialized hub at once
    /// instead of timing out (design 0001, section 3).
    fn exchange(
        &mut self,
        req: &[u8],
        header_len: usize,
        accept_not_initialized: bool,
    ) -> Result<Report> {
        let header = &req[..header_len];
        transport::transact(&mut self.transport, &report(req), self.timeout, |r| {
            r.starts_with(header) || (accept_not_initialized && r.starts_with(&NOT_INITIALIZED))
        })
    }
}

fn check_status(req: &[u8], reply: &Report) -> Result<()> {
    match reply[2] {
        OK => Ok(()),
        status => Err(Error::Rejected {
            request: Header::of(req),
            status,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::FakeHub;

    fn port(n: u8) -> Port {
        Port::new(n).unwrap()
    }

    fn pct(n: u8) -> Percent {
        Percent::new(n).unwrap()
    }

    /// First two bytes of every request the hub saw.
    fn sent(hub: &Hub<FakeHub>) -> Vec<[u8; 2]> {
        hub.transport()
            .requests
            .iter()
            .map(|r| [r[0], r[1]])
            .collect()
    }

    #[test]
    fn port_and_percent_ranges() {
        assert!(Port::new(0).is_none());
        assert!(Port::new(6).is_none());
        assert_eq!(Port::ALL.map(Port::get), [1, 2, 3, 4, 5]);
        assert!(Percent::new(100).is_some());
        assert!(Percent::new(101).is_none());
    }

    #[test]
    fn new_sends_nothing() {
        let hub = Hub::new(FakeHub::default());
        assert!(hub.transport().requests.is_empty());
    }

    #[test]
    fn reads_fan_status() {
        let mut hub = Hub::new(FakeHub::initialized());
        let s = hub.fan_status(port(1)).unwrap();
        assert_eq!(s.port, port(1));
        assert_eq!(s.speed, pct(60));
        assert_eq!(s.rpm, 1050);
        assert_eq!(s.unknown, 0xff);
        assert_eq!(hub.fan_status(port(4)).unwrap().rpm, 0);
    }

    #[test]
    fn decodes_real_reply_bytes() {
        // Captured from our hub: 33 51 01 ff 3c 1e 04 -> 60 %, 1054 RPM.
        let mut t = crate::transport::mock::MockTransport::default();
        t.on_write
            .push_back(vec![report(&[0x33, 0x51, 0x01, 0xff, 0x3c, 0x1e, 0x04])]);
        let s = Hub::new(t).fan_status(port(1)).unwrap();
        assert_eq!((s.speed, s.rpm), (pct(60), 1054));
    }

    #[test]
    fn reads_firmware_version() {
        let mut hub = Hub::new(FakeHub::initialized());
        assert_eq!(hub.firmware_version().unwrap().to_string(), "2.0.3");
    }

    #[test]
    fn lazy_init_on_not_initialized_reply() {
        let mut hub = Hub::new(FakeHub::default());
        let s = hub.fan_status(port(2)).unwrap();
        assert_eq!(s.speed, pct(60));
        assert_eq!(sent(&hub), [[0x33, 0x51], [0xfe, 0x33], [0x33, 0x51]]);
        assert_eq!(hub.init_count(), 1);

        // Initialized now: no more init.
        hub.fan_status(port(2)).unwrap();
        assert_eq!(sent(&hub).len(), 4);
        assert_eq!(hub.init_count(), 1);
    }

    #[test]
    fn reinitializes_after_hub_reset() {
        let mut hub = Hub::new(FakeHub::initialized());
        hub.fan_status(port(1)).unwrap();
        hub.transport.initialized = false; // hub lost power / was reset
        hub.fan_status(port(1)).unwrap();
        assert_eq!(sent(&hub)[1..], [[0x33, 0x51], [0xfe, 0x33], [0x33, 0x51]]);
    }

    #[test]
    fn hub_that_never_initializes_is_an_error_not_a_loop() {
        let mut hub = Hub::new(FakeHub {
            init_does_nothing: true,
            ..FakeHub::default()
        });
        let err = hub.fan_status(port(1)).unwrap_err();
        assert!(matches!(err, Error::NotInitialized), "{err:?}");
        // request, init, request, init, request
        assert_eq!(sent(&hub).len(), 5);
    }

    #[test]
    fn set_then_read_speed() {
        let mut hub = Hub::new(FakeHub::default());
        hub.set_fan_speed(port(3), pct(80)).unwrap();
        assert_eq!(hub.fan_status(port(3)).unwrap().speed, pct(80));

        let set = hub.transport().requests[2]; // after 33 fe -> init
        assert_eq!(&set[..5], &[0x32, 0x51, 0x03, 0x01, 80]);
    }

    #[test]
    fn rejected_set_is_an_error() {
        let mut hub = Hub::new(FakeHub {
            set_status: 0xfe,
            ..FakeHub::initialized()
        });
        let err = hub.set_fan_speed(port(1), pct(50)).unwrap_err();
        assert!(
            matches!(err, Error::Rejected { status: 0xfe, .. }),
            "{err:?}"
        );
        assert_eq!(err.to_string(), "hub rejected 32 51 01 (status 0xfe)");
    }

    #[test]
    fn foreign_replies_are_ignored() {
        // OpenRGB is setting lighting, and someone else reads fan 2 at a
        // speed we would notice. (A foreign reply to the *same* request,
        // e.g. OpenRGB's `33 50`, comes from the same hub and carries the
        // same data, so taking it instead of ours is harmless.)
        let mut hub = Hub::new(FakeHub {
            noise: vec![
                report(&[0x32, 0x52, 0xfc]),
                report(&[0x33, 0x51, 0x02, 0xff, 0x00]),
            ],
            ..FakeHub::initialized()
        });
        let s = hub.fan_status(port(1)).unwrap();
        assert_eq!((s.port, s.speed), (port(1), pct(60)));
        assert_eq!(hub.firmware_version().unwrap().to_string(), "2.0.3");
    }

    #[test]
    fn lost_replies_are_retried() {
        let mut hub = Hub::new(FakeHub {
            drop_replies: 2,
            ..FakeHub::initialized()
        })
        .with_timeout(Duration::ZERO);
        hub.fan_status(port(1)).unwrap();
        assert_eq!(sent(&hub).len(), 3);
    }

    #[test]
    fn gives_up_after_retries() {
        let mut hub = Hub::new(FakeHub {
            drop_replies: 3,
            ..FakeHub::initialized()
        })
        .with_timeout(Duration::ZERO);
        let err = hub.fan_status(port(5)).unwrap_err();
        assert_eq!(err.to_string(), "no reply to 33 51 05 from the hub");
        assert_eq!(sent(&hub).len(), 3);
    }

    #[test]
    fn bad_speed_in_reply_is_reported() {
        let mut t = crate::transport::mock::MockTransport::default();
        t.on_write
            .push_back(vec![report(&[0x33, 0x51, 0x01, 0xff, 200, 0, 0])]);
        let err = Hub::new(t).fan_status(port(1)).unwrap_err();
        assert!(matches!(err, Error::BadReply { .. }), "{err:?}");
    }

    #[test]
    fn foreign_not_initialized_replies_cost_only_reinits() {
        // OpenRGB starts at the same time on a fresh hub: its `33 fe`
        // replies land in our first request and in our first resend.
        let mut hub = Hub::new(FakeHub {
            noise_per_write: vec![
                vec![report(&[0x33, 0xfe])],
                vec![],
                vec![report(&[0x33, 0xfe])],
            ]
            .into(),
            ..FakeHub::initialized()
        });
        assert_eq!(hub.fan_status(port(1)).unwrap().speed, pct(60));
        assert_eq!(hub.init_count(), 2);
    }

    #[test]
    fn rejected_init_is_an_error() {
        let mut hub = Hub::new(FakeHub {
            init_status: 0x00,
            ..FakeHub::default()
        });
        let err = hub.fan_status(port(1)).unwrap_err();
        assert!(
            matches!(err, Error::Rejected { status: 0x00, .. }),
            "{err:?}"
        );
        assert_eq!(hub.init_count(), 0);
    }

    #[test]
    fn lost_init_reply_is_retried() {
        // Reply to the first request arrives, the init reply is lost once.
        let mut hub = Hub::new(FakeHub {
            drop_reply_to: vec![1],
            ..FakeHub::default()
        })
        .with_timeout(Duration::ZERO);
        hub.fan_status(port(1)).unwrap();
        assert_eq!(
            sent(&hub),
            [[0x33, 0x51], [0xfe, 0x33], [0xfe, 0x33], [0x33, 0x51]]
        );
    }

    #[test]
    fn sets_lighting() {
        use crate::lighting::{Rgb, Speed};
        let mut hub = Hub::new(FakeHub::initialized());
        let red = Rgb::new(0xff, 0, 0);
        hub.set_lighting(port(2), &Effect::PerLed(vec![red; 9]))
            .unwrap();

        let req = hub.transport().requests[0];
        assert_eq!(&req[..7], &[0x32, 0x52, 0x02, 0x18, 0x00, 0xff, 0x00]);
        assert_eq!(hub.transport().lighting[1], Some(req));

        hub.set_lighting(port(1), &Effect::Spectrum(Speed::Normal))
            .unwrap();
        assert_eq!(
            &hub.transport().requests[1][..5],
            &[0x32, 0x52, 0x01, 0x06, 0x00]
        );
    }

    #[test]
    fn invalid_lighting_sends_nothing() {
        use crate::lighting::Rgb;
        let mut hub = Hub::new(FakeHub::initialized());
        let err = hub
            .set_lighting(port(1), &Effect::PerLed(vec![Rgb::OFF; 21]))
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
        assert!(!err.is_transient());
        assert!(hub.transport().requests.is_empty());
    }

    #[test]
    fn lighting_edge_cases() {
        use crate::lighting::{MAX_LEDS, Rgb};
        // Uninitialized hub: lighting is re-sent after init.
        let mut hub = Hub::new(FakeHub::default());
        let blue = Rgb::new(0, 0, 0xff);
        hub.set_lighting(port(5), &Effect::PerLed(vec![blue; MAX_LEDS]))
            .unwrap();
        assert_eq!(sent(&hub), [[0x32, 0x52], [0xfe, 0x33], [0x32, 0x52]]);
        // 20 colors fill the 64-byte report exactly.
        let req = hub.transport().lighting[4].unwrap();
        assert_eq!(&req[61..], &[0x00, 0x00, 0xff]);

        // Rejected by the hub.
        hub.transport.set_status = 0xfe;
        let err = hub.set_lighting(port(1), &Effect::Full(blue)).unwrap_err();
        assert!(
            matches!(err, Error::Rejected { status: 0xfe, .. }),
            "{err:?}"
        );
    }
}
