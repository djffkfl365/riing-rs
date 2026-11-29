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

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HubStatus {
    pub unit: u8,
    pub devnode: PathBuf,
    pub firmware: FirmwareVersion,
    /// One entry per port, in port order.
    pub fans: Vec<FanStatus>,
}

/// Outcome per port of a command sent to several ports. Every port is
/// tried, so one failing port does not leave the others unchanged.
pub type PortResults = Vec<(Port, Result<()>)>;

/// One hub, reached directly or (step 6) through riingd.
///
/// Commands take a list of ports so that the socket backend can send one
/// request for all of them and report per port.
pub trait Backend {
    fn status(&mut self) -> Result<HubStatus>;
    fn set_fan_speed(&mut self, ports: &[Port], speed: Percent) -> PortResults;
    fn set_lighting(&mut self, ports: &[Port], effect: &Effect) -> PortResults;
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

    fn set_fan_speed(&mut self, ports: &[Port], speed: Percent) -> PortResults {
        ports
            .iter()
            .map(|&p| (p, self.hub.set_fan_speed(p, speed)))
            .collect()
    }

    fn set_lighting(&mut self, ports: &[Port], effect: &Effect) -> PortResults {
        ports
            .iter()
            .map(|&p| (p, self.hub.set_lighting(p, effect)))
            .collect()
    }
}

/// Pick the hubs a command applies to from the discovered ones.
/// `several_ok`: without `unit`, more than one hub is fine (status shows
/// them all). Errors are messages for the user.
pub fn choose_hubs(
    hubs: Vec<HubInfo>,
    unit: Option<u8>,
    several_ok: bool,
) -> std::result::Result<Vec<HubInfo>, String> {
    if hubs.is_empty() {
        return Err("no Thermaltake G3 hub found".into());
    }
    let units = || {
        let u: Vec<String> = hubs.iter().map(|h| h.unit.to_string()).collect();
        u.join(", ")
    };
    let chosen = match unit {
        Some(u) => {
            let found: Vec<_> = hubs.iter().filter(|h| h.unit == u).cloned().collect();
            if found.is_empty() {
                return Err(format!("no hub with unit {u} (found: {})", units()));
            }
            found
        }
        None if several_ok || hubs.len() == 1 => return Ok(hubs),
        None => {
            return Err(format!(
                "several hubs found (units {}); pick one with --hub",
                units()
            ));
        }
    };
    if chosen.len() > 1 && !several_ok {
        return Err(format!(
            "{} hubs share unit {}; give them different DIP switch settings",
            chosen.len(),
            chosen[0].unit
        ));
    }
    Ok(chosen)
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
        // One digit only: rejects "+1", "01" and "".
        let port = |t: &str| match t.as_bytes() {
            [d @ b'1'..=b'5'] => Port::new(d - b'0').ok_or(BAD),
            _ => Err(BAD),
        };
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
        for bad in ["", "0", "6", "3-1", "1-", "a", "1,,2", "1-6", "+1", "01"] {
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

        let res = b.set_fan_speed(&[Port::new(2).unwrap()], Percent::new(40).unwrap());
        assert!(res.iter().all(|(_, r)| r.is_ok()));
        assert_eq!(b.status().unwrap().fans[1].speed.get(), 40);
    }

    #[test]
    fn every_port_is_tried_when_one_fails() {
        let info = HubInfo {
            devnode: "/dev/hidraw9".into(),
            product_id: 0x1fa5,
            unit: 1,
        };
        // The reply to the second set (port 2) is lost every time.
        let mut b = Direct::new(
            info,
            FakeHub {
                drop_reply_to: vec![1, 2, 3],
                ..FakeHub::initialized()
            },
        );
        let res = b.set_fan_speed(&Port::ALL[..3], Percent::new(50).unwrap());
        let ok: Vec<bool> = res.iter().map(|(_, r)| r.is_ok()).collect();
        assert_eq!(ok, [true, false, true]);
    }

    fn hub(unit: u8, n: u8) -> HubInfo {
        HubInfo {
            devnode: format!("/dev/hidraw{n}").into(),
            product_id: 0x1fa5 + u16::from(unit) - 1,
            unit,
        }
    }

    #[test]
    fn chooses_hubs() {
        assert!(choose_hubs(vec![], None, true).is_err());
        assert_eq!(choose_hubs(vec![hub(1, 1)], None, false).unwrap().len(), 1);
        assert_eq!(
            choose_hubs(vec![hub(1, 1), hub(2, 3)], None, true)
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            choose_hubs(vec![hub(1, 1), hub(2, 3)], None, false).unwrap_err(),
            "several hubs found (units 1, 2); pick one with --hub"
        );
        assert_eq!(
            choose_hubs(vec![hub(1, 1), hub(2, 3)], Some(2), false).unwrap()[0].unit,
            2
        );
        assert_eq!(
            choose_hubs(vec![hub(1, 1)], Some(2), true).unwrap_err(),
            "no hub with unit 2 (found: 1)"
        );
        // Same DIP switch setting on two hubs.
        assert_eq!(
            choose_hubs(vec![hub(1, 1), hub(1, 3)], Some(1), true)
                .unwrap()
                .len(),
            2
        );
        assert!(choose_hubs(vec![hub(1, 1), hub(1, 3)], Some(1), false).is_err());
    }
}
