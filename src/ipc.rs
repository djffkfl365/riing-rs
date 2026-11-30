// SPDX-License-Identifier: GPL-3.0-or-later

//! riingd's socket protocol (docs/design/0005, "Socket protocol"):
//! one JSON request per line, one JSON response per line.
//!
//! ```text
//! {"cmd":"status"}
//! {"cmd":"fan","hub":1,"ports":[1,2],"speed":80}
//! {"cmd":"fan","hub":1,"ports":[1,2],"speed":"auto"}
//! {"cmd":"light","hub":1,"ports":[1],"effect":{"effect":"full","color":"ff0000"}}
//! ```

use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::control::{Backend, HubStatus, PortResults};
use crate::daemon::config::LightSpec;
use crate::error::{Error, Result};
use crate::lighting::{Effect, Rgb, Speed};
use crate::protocol::{Percent, Port};

pub const DEFAULT_SOCKET: &str = "/run/riing/riingd.sock";

/// How long a client waits for riingd. A request can take a few hub
/// round trips (with retries), so this is generous.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub: Option<u8>,
    },
    Fan {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub: Option<u8>,
        ports: Vec<Port>,
        speed: FanSpeed,
    },
    Light {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hub: Option<u8>,
        ports: Vec<Port>,
        effect: LightSpec,
    },
}

/// A manual speed, or `"auto"` to go back to the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FanSpeed {
    Percent(Percent),
    Auto(Auto),
}

/// The string `"auto"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auto {
    Auto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hubs: Vec<HubReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<PortReport>,
}

impl Response {
    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
            hubs: Vec::new(),
            ports: Vec::new(),
        }
    }
}

/// One hub in a status response: its status, or why there is none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubReport {
    pub unit: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<HubStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Who sets each fan's speed, for ports riingd controls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub control: Vec<PortControl>,
}

/// What sets one fan's speed in riingd.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortControl {
    pub port: Port,
    /// `"curve"`, `"fixed"` or `"manual"` (a riingctl override, until
    /// `riingctl fan <port> auto`).
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve: Option<String>,
}

impl std::fmt::Display for PortControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.curve {
            Some(c) => write!(f, "{} {c}", self.by),
            None => f.write_str(&self.by),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortReport {
    pub port: Port,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The same words `riingctl light` and the config use.
pub fn light_spec(effect: &Effect) -> LightSpec {
    let list = |c: &[Rgb]| c.iter().map(Rgb::to_string).collect::<Vec<_>>().join(",");
    let speed = |s: &Speed| Some(format!("{s:?}").to_lowercase());
    let (name, color, colors, speed) = match effect {
        Effect::Full(c) if *c == Rgb::OFF => ("off", None, None, None),
        Effect::Full(c) => ("full", Some(c.to_string()), None, None),
        Effect::PerLed(c) => ("leds", None, Some(list(c)), None),
        Effect::Flow(s) => ("flow", None, None, speed(s)),
        Effect::Spectrum(s) => ("spectrum", None, None, speed(s)),
        Effect::Ripple(s, c) => ("ripple", None, Some(list(c)), speed(s)),
        Effect::Blink(s, c) => ("blink", None, Some(list(c)), speed(s)),
        Effect::Pulse(s, c) => ("pulse", None, Some(list(c)), speed(s)),
        Effect::Wave(s, c) => ("wave", None, Some(list(c)), speed(s)),
    };
    LightSpec {
        effect: name.into(),
        color,
        colors,
        speed,
    }
}

/// A connection to riingd.
pub struct Client {
    reader: BufReader<UnixStream>,
}

impl Client {
    /// `Ok(None)` when riingd is not running (no socket, or nobody
    /// listening on it).
    pub fn connect(path: &Path) -> io::Result<Option<Self>> {
        match UnixStream::connect(path) {
            Ok(stream) => {
                stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
                stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
                Ok(Some(Self {
                    reader: BufReader::new(stream),
                }))
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn call(&mut self, req: &Request) -> Result<Response> {
        let mut line = serde_json::to_string(req).expect("requests always serialize");
        line.push('\n');
        self.reader.get_mut().write_all(line.as_bytes())?;
        let mut reply = String::new();
        if self.reader.read_line(&mut reply)? == 0 {
            return Err(Error::Daemon("closed the connection".into()));
        }
        serde_json::from_str(&reply).map_err(|e| Error::Daemon(format!("bad response: {e}")))
    }

    /// Status of one hub or all of them.
    pub fn status(&mut self, hub: Option<u8>) -> Result<Vec<HubReport>> {
        let r = self.call(&Request::Status { hub })?;
        match r.error {
            Some(e) if !r.ok => Err(Error::Daemon(e)),
            _ => Ok(r.hubs),
        }
    }

    fn ports(&mut self, req: Request, ports: &[Port]) -> PortResults {
        match self.call(&req) {
            Ok(r) if r.ok || !r.ports.is_empty() => r
                .ports
                .into_iter()
                .map(|p| (p.port, p.error.map_or(Ok(()), |e| Err(Error::Daemon(e)))))
                .collect(),
            Ok(r) => {
                let e = r.error.unwrap_or_else(|| "request failed".into());
                ports
                    .iter()
                    .map(|&p| (p, Err(Error::Daemon(e.clone()))))
                    .collect()
            }
            Err(e) => {
                let e = e.to_string();
                ports
                    .iter()
                    .map(|&p| (p, Err(Error::Daemon(e.clone()))))
                    .collect()
            }
        }
    }

    /// Set (or with `None`, release) a manual fan speed.
    pub fn set_fan(
        &mut self,
        hub: Option<u8>,
        ports: &[Port],
        speed: Option<Percent>,
    ) -> PortResults {
        let speed = speed.map_or(FanSpeed::Auto(Auto::Auto), FanSpeed::Percent);
        self.ports(
            Request::Fan {
                hub,
                ports: ports.to_vec(),
                speed,
            },
            ports,
        )
    }
}

/// [`Backend`] through riingd, for one hub (`None`: riingd's only hub).
pub struct Socket {
    pub client: Client,
    pub hub: Option<u8>,
}

impl Backend for Socket {
    fn status(&mut self) -> Result<HubStatus> {
        let mut hubs = self.client.status(self.hub)?;
        if hubs.len() != 1 {
            return Err(Error::Daemon(format!(
                "{} hubs; pick one with --hub",
                hubs.len()
            )));
        }
        let h = hubs.remove(0);
        match (h.status, h.error) {
            (Some(s), _) => Ok(s),
            (None, e) => Err(Error::Daemon(e.unwrap_or_else(|| "no status".into()))),
        }
    }

    fn set_fan_speed(&mut self, ports: &[Port], speed: Percent) -> PortResults {
        self.client.set_fan(self.hub, ports, Some(speed))
    }

    fn set_lighting(&mut self, ports: &[Port], effect: &Effect) -> PortResults {
        let req = Request::Light {
            hub: self.hub,
            ports: ports.to_vec(),
            effect: light_spec(effect),
        };
        self.client.ports(req, ports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(n: u8) -> Port {
        Port::new(n).unwrap()
    }

    #[test]
    fn requests_match_the_documented_format() {
        let cases = [
            (r#"{"cmd":"status"}"#, Request::Status { hub: None }),
            (
                r#"{"cmd":"fan","hub":1,"ports":[1,2],"speed":80}"#,
                Request::Fan {
                    hub: Some(1),
                    ports: vec![port(1), port(2)],
                    speed: FanSpeed::Percent(Percent::new(80).unwrap()),
                },
            ),
            (
                r#"{"cmd":"fan","ports":[3],"speed":"auto"}"#,
                Request::Fan {
                    hub: None,
                    ports: vec![port(3)],
                    speed: FanSpeed::Auto(Auto::Auto),
                },
            ),
        ];
        for (json, req) in cases {
            assert_eq!(
                serde_json::from_str::<Request>(json).unwrap(),
                req,
                "{json}"
            );
            assert_eq!(serde_json::to_string(&req).unwrap(), json);
        }
    }

    #[test]
    fn rejects_bad_requests() {
        for json in [
            r#"{"cmd":"fan","ports":[6],"speed":50}"#,
            r#"{"cmd":"fan","ports":[1],"speed":101}"#,
            r#"{"cmd":"fan","ports":[1],"speed":"fast"}"#,
            r#"{"cmd":"reboot"}"#,
            r#"{"cmd":"status","hub":1,"extra":true}"#,
        ] {
            assert!(serde_json::from_str::<Request>(json).is_err(), "{json}");
        }
    }

    #[test]
    fn light_specs_round_trip_through_effects() {
        let effects = [
            Effect::Full(Rgb::OFF),
            Effect::Full(Rgb::new(0x39, 0xc5, 0xbb)),
            Effect::PerLed(vec![Rgb::new(1, 2, 3), Rgb::new(4, 5, 6)]),
            Effect::Spectrum(Speed::Slow),
            Effect::Wave(Speed::Extreme, vec![Rgb::new(0xff, 0, 0)]),
        ];
        for e in effects {
            assert_eq!(light_spec(&e).to_effect(9).unwrap(), e);
        }
    }
}
