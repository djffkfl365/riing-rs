// SPDX-License-Identifier: GPL-3.0-or-later

//! What a front end (riingctl, later riingd's socket) can ask of one hub,
//! independent of how it gets there (docs/design/0004, "Access").

use std::path::PathBuf;
use std::str::FromStr;

use crate::discovery::HubInfo;
use crate::error::{Error, Result};
use crate::hidraw::HidrawDevice;
use crate::lighting::{Effect, Rgb};
use crate::protocol::{FanStatus, FirmwareVersion, Hub, Percent, Port};
use crate::transport::Transport;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubStatus {
    pub unit: u8,
    pub devnode: PathBuf,
    pub firmware: FirmwareVersion,
    /// One entry per port, in port order.
    pub fans: Vec<FanStatus>,
}

/// One hub, reached directly or (step 6) through riingd.
pub trait Backend {
    fn status(&mut self) -> Result<HubStatus>;
    fn set_fan_speed(&mut self, port: Port, speed: Percent) -> Result<()>;
    fn set_lighting(&mut self, port: Port, effect: &Effect) -> Result<()>;
}

/// Talks to the hub itself, holding the riing lock (design 0001).
pub struct Direct<T: Transport = HidrawDevice> {
    info: HubInfo,
    hub: Hub<T>,
}

impl Direct {
    /// Open and lock the hub. Fails with [`Error::Busy`] if riingd or
    /// another riingctl has it.
    pub fn open(info: HubInfo) -> Result<Self> {
        let dev = HidrawDevice::open_exclusive(&info.devnode)?;
        Ok(Self::new(info, dev))
    }
}

impl<T: Transport> Direct<T> {
    pub fn new(info: HubInfo, transport: T) -> Self {
        Self {
            info,
            hub: Hub::new(transport),
        }
    }
}

impl<T: Transport> Backend for Direct<T> {
    fn status(&mut self) -> Result<HubStatus> {
        let firmware = self.hub.firmware_version()?;
        let fans = Port::ALL
            .iter()
            .map(|&p| self.hub.fan_status(p))
            .collect::<Result<_>>()?;
        Ok(HubStatus {
            unit: self.info.unit,
            devnode: self.info.devnode.clone(),
            firmware,
            fans,
        })
    }

    fn set_fan_speed(&mut self, port: Port, speed: Percent) -> Result<()> {
        self.hub.set_fan_speed(port, speed)
    }

    fn set_lighting(&mut self, port: Port, effect: &Effect) -> Result<()> {
        self.hub.set_lighting(port, effect)
    }
}

/// A set of ports from the command line: `2`, `1,3`, `1-3`, `all`.
/// Sorted, without duplicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortList(pub Vec<Port>);

impl FromStr for PortList {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        const BAD: Error = Error::InvalidArgument("ports are 1 to 5: e.g. 2, 1,3, 1-3 or all");
        if s == "all" {
            return Ok(PortList(Port::ALL.to_vec()));
        }
        let port = |t: &str| t.parse().ok().and_then(Port::new).ok_or(BAD);
        let mut ports = Vec::new();
        for part in s.split(',') {
            match part.split_once('-') {
                Some((a, b)) => {
                    let (a, b) = (port(a)?, port(b)?);
                    if a > b {
                        return Err(BAD);
                    }
                    ports.extend(Port::ALL.into_iter().filter(|p| (a..=b).contains(p)));
                }
                None => ports.push(port(part)?),
            }
        }
        ports.sort();
        ports.dedup();
        Ok(PortList(ports))
    }
}

/// Comma-separated colors: `ff0000,00ff00`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorList(pub Vec<Rgb>);

impl FromStr for ColorList {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        s.split(',')
            .map(str::parse)
            .collect::<Result<_>>()
            .map(ColorList)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::FakeHub;

    fn ports(s: &str) -> Vec<u8> {
        s.parse::<PortList>()
            .unwrap()
            .0
            .into_iter()
            .map(Port::get)
            .collect()
    }

    #[test]
    fn parses_port_lists() {
        assert_eq!(ports("2"), [2]);
        assert_eq!(ports("3,1"), [1, 3]);
        assert_eq!(ports("1-3"), [1, 2, 3]);
        assert_eq!(ports("1-2,2,5"), [1, 2, 5]);
        assert_eq!(ports("all"), [1, 2, 3, 4, 5]);
        for bad in ["", "0", "6", "3-1", "1-", "a", "1,,2", "1-6"] {
            assert!(bad.parse::<PortList>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parses_color_lists() {
        let c: ColorList = "ff0000,#00ff00".parse().unwrap();
        assert_eq!(c.0, [Rgb::new(0xff, 0, 0), Rgb::new(0, 0xff, 0)]);
        assert!("ff0000,".parse::<ColorList>().is_err());
    }

    #[test]
    fn direct_status_reads_every_port() {
        let info = HubInfo {
            devnode: "/dev/hidraw9".into(),
            product_id: 0x1fa5,
            unit: 1,
        };
        let mut b = Direct::new(info, FakeHub::default());
        let s = b.status().unwrap();
        assert_eq!(s.firmware.to_string(), "2.0.3");
        assert_eq!(s.fans.len(), 5);
        assert_eq!(s.fans[3].rpm, 0);

        b.set_fan_speed(Port::new(2).unwrap(), Percent::new(40).unwrap())
            .unwrap();
        assert_eq!(b.status().unwrap().fans[1].speed.get(), 40);
    }
}
