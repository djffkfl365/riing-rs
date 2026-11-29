// SPDX-License-Identifier: GPL-3.0-or-later

//! riingd's TOML config (docs/design/0005, "Config").
//!
//! Parsed in two steps: serde reads the file into `Raw*` structs (syntax
//! and type errors come with line numbers from the toml crate), then
//! [`Config::from_toml`] checks the meaning and builds typed values.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::control::{ColorList, PortList};
use crate::device::Model;
use crate::lighting::{Effect, Rgb, Speed};
use crate::protocol::{Percent, Port};

use super::curve::Curve;

pub const DEFAULT_PATH: &str = "/etc/riing/riingd.toml";

/// A config problem, as a message for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn err<T>(msg: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(msg.into()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub interval: Duration,
    /// Speed for riingd-owned fans at shutdown; `None` = leave as is.
    pub exit_speed: Option<Percent>,
    pub hubs: Vec<HubConfig>,
    pub curves: BTreeMap<String, Curve>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanOwner {
    Riingd,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightingOwner {
    Riingd,
    External,
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HubConfig {
    pub unit: u8,
    pub fans: FanOwner,
    pub lighting: LightingOwner,
    pub ports: BTreeMap<Port, PortConfig>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortConfig {
    pub model: Model,
    pub fan: FanMode,
    /// Only set when the hub's `lighting = "riingd"`.
    pub light: Option<Effect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FanMode {
    None,
    Fixed(Percent),
    /// Name of a `[curve.<name>]`.
    Curve(String),
}

// ---- raw file format -------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    interval: Option<String>,
    exit_speed: Option<RawExitSpeed>,
    #[serde(default)]
    hub: Vec<RawHub>,
    #[serde(default)]
    curve: BTreeMap<String, RawCurve>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawExitSpeed {
    Percent(u8),
    Word(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHub {
    unit: Option<u8>,
    fans: Option<String>,
    lighting: Option<String>,
    #[serde(default)]
    port: Vec<RawPort>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPort {
    port: RawPortSpec,
    model: String,
    fan: Option<String>,
    light: Option<LightSpec>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawPortSpec {
    One(u8),
    List(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCurve {
    sensors: Vec<String>,
    points: Vec<(f32, u8)>,
    hysteresis: Option<f32>,
    fail_speed: Option<u8>,
}

/// A lighting effect as written in the config (and, later, sent over the
/// socket): `{ effect = "full", color = "39c5bb" }`. Same words as
/// `riingctl light`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LightSpec {
    pub effect: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
}

impl LightSpec {
    /// Build the effect, checking it fits a device with `leds` LEDs.
    pub fn to_effect(&self, leds: usize) -> Result<Effect, String> {
        let speed = || -> Result<Speed, String> {
            self.speed
                .as_deref()
                .map_or(Ok(Speed::Normal), str::parse)
                .map_err(|e: crate::Error| e.to_string())
        };
        let colors = || -> Result<Vec<Rgb>, String> {
            let list = self
                .colors
                .as_deref()
                .or(self.color.as_deref())
                .ok_or(format!("effect {} needs colors", self.effect))?;
            let c = list.parse::<ColorList>().map_err(|e| e.to_string())?.0;
            if c.len() > leds {
                return Err(format!("{} colors for a device with {leds} LEDs", c.len()));
            }
            Ok(c)
        };
        let color = || -> Result<Rgb, String> {
            self.color
                .as_deref()
                .ok_or(format!("effect {} needs color", self.effect))?
                .parse()
                .map_err(|e: crate::Error| e.to_string())
        };
        let effect = match self.effect.as_str() {
            "off" => Effect::Full(Rgb::OFF),
            "full" => Effect::Full(color()?),
            "leds" => Effect::PerLed(colors()?),
            "flow" => Effect::Flow(speed()?),
            "spectrum" => Effect::Spectrum(speed()?),
            "ripple" => Effect::Ripple(speed()?, colors()?),
            "blink" => Effect::Blink(speed()?, colors()?),
            "pulse" => Effect::Pulse(speed()?, colors()?),
            "wave" => Effect::Wave(speed()?, colors()?),
            other => return Err(format!("unknown effect {other:?}")),
        };
        effect.encode().map_err(|e| e.to_string())?;
        Ok(effect)
    }
}

// ---- validation -------------------------------------------------------

/// `"2s"`, `"500ms"`.
fn parse_duration(s: &str) -> Option<Duration> {
    if let Some(ms) = s.strip_suffix("ms") {
        return ms.parse().ok().map(Duration::from_millis);
    }
    s.strip_suffix('s')?
        .parse::<f64>()
        .ok()
        .and_then(|v| Duration::try_from_secs_f64(v).ok())
}

impl Config {
    pub fn from_toml(text: &str) -> Result<Config, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| ConfigError(e.to_string()))?;

        let interval = match raw.interval.as_deref() {
            None => Duration::from_secs(2),
            Some(s) => match parse_duration(s) {
                // Fans react to temperature only once per interval, so a
                // typo like "2000s" must not pass.
                Some(d) if (Duration::from_millis(100)..=Duration::from_secs(30)).contains(&d) => d,
                _ => {
                    return err(format!(
                        "interval {s:?}: use e.g. \"2s\" or \"500ms\" (100ms to 30s)"
                    ));
                }
            },
        };
        let exit_speed = match raw.exit_speed {
            None => Some(Percent::new(100).expect("100 is valid")),
            Some(RawExitSpeed::Percent(n)) => match Percent::new(n) {
                Some(p) => Some(p),
                None => return err("exit_speed must be 0 to 100 or \"keep\""),
            },
            Some(RawExitSpeed::Word(w)) if w == "keep" => None,
            Some(RawExitSpeed::Word(_)) => return err("exit_speed must be 0 to 100 or \"keep\""),
        };

        let mut curves = BTreeMap::new();
        for (name, c) in raw.curve {
            curves.insert(name.clone(), curve(&name, c)?);
        }

        let mut hubs: Vec<HubConfig> = Vec::new();
        for h in raw.hub {
            let hub = hub(h, &curves)?;
            if hubs.iter().any(|o| o.unit == hub.unit) {
                return err(format!("hub {} is configured twice", hub.unit));
            }
            hubs.push(hub);
        }

        Ok(Config {
            interval,
            exit_speed,
            hubs,
            curves,
        })
    }
}

fn curve(name: &str, c: RawCurve) -> Result<Curve, ConfigError> {
    let at = |m: &str| ConfigError(format!("curve {name}: {m}"));
    if c.sensors.is_empty() {
        return Err(at("needs at least one sensor"));
    }
    if c.points.is_empty() {
        return Err(at("needs at least one point"));
    }
    let mut points = Vec::new();
    for &(t, s) in &c.points {
        let s = Percent::new(s).ok_or_else(|| at("speeds must be 0 to 100"))?;
        if !t.is_finite() {
            return Err(at("temperatures must be numbers"));
        }
        if points.last().is_some_and(|&(prev, _)| t <= prev) {
            return Err(at("points must be sorted by temperature, without repeats"));
        }
        points.push((t, s));
    }
    let hysteresis = c.hysteresis.unwrap_or(3.0);
    if !(0.0..=30.0).contains(&hysteresis) {
        return Err(at("hysteresis must be 0 to 30 °C"));
    }
    let fail_speed = match c.fail_speed {
        None => Percent::new(100).expect("valid"),
        Some(n) => Percent::new(n).ok_or_else(|| at("fail_speed must be 0 to 100"))?,
    };
    Ok(Curve {
        sensors: c.sensors,
        points,
        hysteresis,
        fail_speed,
    })
}

fn hub(h: RawHub, curves: &BTreeMap<String, Curve>) -> Result<HubConfig, ConfigError> {
    let unit = h.unit.unwrap_or(1);
    let at = |m: String| ConfigError(format!("hub {unit}: {m}"));
    if !(1..=17).contains(&unit) {
        return Err(at("unit must be 1 to 17".into()));
    }
    let fans = match h.fans.as_deref() {
        None | Some("riingd") => FanOwner::Riingd,
        Some("none") => FanOwner::None,
        Some(o) => return Err(at(format!("fans = {o:?}: use \"riingd\" or \"none\""))),
    };
    let lighting = match h.lighting.as_deref() {
        None | Some("none") => LightingOwner::None,
        Some("riingd") => LightingOwner::Riingd,
        Some("external") => LightingOwner::External,
        Some(o) => {
            return Err(at(format!(
                "lighting = {o:?}: use \"riingd\", \"external\" or \"none\""
            )));
        }
    };

    let mut ports = BTreeMap::new();
    for p in h.port {
        let list = match &p.port {
            RawPortSpec::One(n) => {
                vec![Port::new(*n).ok_or_else(|| at(format!("port {n}: ports are 1 to 5")))?]
            }
            RawPortSpec::List(s) => {
                s.parse::<PortList>()
                    .map_err(|e| at(format!("port {s:?}: {e}")))?
                    .0
            }
        };
        for port in list {
            let at = |m: String| ConfigError(format!("hub {unit} port {port}: {m}"));
            let model: Model = p
                .model
                .parse()
                .map_err(|e| at(format!("{e} {:?} (see riingctl models)", p.model)))?;
            let fan = match p.fan.as_deref() {
                None | Some("none") => FanMode::None,
                Some(f) => {
                    if fans == FanOwner::None {
                        return Err(at("fan set, but the hub has fans = \"none\"".into()));
                    }
                    if !model.has_fan() {
                        return Err(at(format!("fan set, but {model} has no fan")));
                    }
                    if let Some(n) = f.strip_prefix("fixed:") {
                        FanMode::Fixed(
                            n.parse()
                                .ok()
                                .and_then(Percent::new)
                                .ok_or_else(|| at(format!("fan {f:?}: speed must be 0 to 100")))?,
                        )
                    } else if let Some(name) = f.strip_prefix("curve:") {
                        if !curves.contains_key(name) {
                            return Err(at(format!("fan {f:?}: no [curve.{name}]")));
                        }
                        FanMode::Curve(name.to_string())
                    } else {
                        return Err(at(format!(
                            "fan {f:?}: use \"fixed:<percent>\", \"curve:<name>\" or \"none\""
                        )));
                    }
                }
            };
            let light = match &p.light {
                None => None,
                Some(_) if lighting != LightingOwner::Riingd => {
                    return Err(at(
                        "light set, but the hub's lighting is not \"riingd\"".into()
                    ));
                }
                Some(spec) => Some(spec.to_effect(model.led_count()).map_err(at)?),
            };
            let config = PortConfig { model, fan, light };
            if ports.insert(port, config).is_some() {
                return Err(at("configured twice".into()));
            }
        }
    }
    Ok(HubConfig {
        unit,
        fans,
        lighting,
        ports,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
interval = "2s"
exit_speed = 100

[[hub]]
unit = 1
fans = "riingd"
lighting = "riingd"

  [[hub.port]]
  port = 1
  model = "pure-plus"
  fan = "curve:cpu"
  light = { effect = "full", color = "39c5bb" }

  [[hub.port]]
  port = "2-3"
  model = "pure-plus"
  fan = "fixed:40"

[curve.cpu]
sensors = ["coretemp:Package id 0"]
points = [[35, 30], [50, 45], [65, 70], [80, 100]]
"#;

    fn port(n: u8) -> Port {
        Port::new(n).unwrap()
    }

    fn load_err(text: &str) -> String {
        Config::from_toml(text).unwrap_err().0
    }

    #[test]
    fn parses_the_design_example() {
        let c = Config::from_toml(EXAMPLE).unwrap();
        assert_eq!(c.interval, Duration::from_secs(2));
        assert_eq!(c.exit_speed, Percent::new(100));
        let h = &c.hubs[0];
        assert_eq!(
            (h.unit, h.fans, h.lighting),
            (1, FanOwner::Riingd, LightingOwner::Riingd)
        );
        assert_eq!(h.ports.len(), 3);
        assert_eq!(h.ports[&port(1)].fan, FanMode::Curve("cpu".into()));
        assert_eq!(
            h.ports[&port(1)].light,
            Some(Effect::Full(Rgb::new(0x39, 0xc5, 0xbb)))
        );
        assert_eq!(
            h.ports[&port(3)].fan,
            FanMode::Fixed(Percent::new(40).unwrap())
        );
        assert_eq!(c.curves["cpu"].points.len(), 4);
        assert_eq!(c.curves["cpu"].hysteresis, 3.0);
    }

    #[test]
    fn empty_config_has_defaults() {
        let c = Config::from_toml("").unwrap();
        assert_eq!(c.interval, Duration::from_secs(2));
        assert_eq!(c.exit_speed, Percent::new(100));
        assert!(c.hubs.is_empty());
    }

    #[test]
    fn exit_speed_keep_and_intervals() {
        let c = Config::from_toml("exit_speed = \"keep\"\ninterval = \"500ms\"").unwrap();
        assert_eq!(c.exit_speed, None);
        assert_eq!(c.interval, Duration::from_millis(500));
        assert!(load_err("interval = \"50ms\"").contains("100ms to 30s"));
        assert!(load_err("interval = \"2000s\"").contains("100ms to 30s"));
        assert!(load_err("interval = \"1e30s\"").contains("interval"));
        assert!(load_err("interval = \"-1s\"").contains("interval"));
        assert!(load_err("interval = \"2\"").contains("interval"));
        assert!(load_err("exit_speed = 101").contains("exit_speed"));
    }

    #[test]
    fn syntax_errors_have_line_numbers() {
        let e = load_err("interval = \"2s\"\n[[hub]\n");
        assert!(e.contains("line 2"), "{e}");
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(load_err("intervall = \"2s\"").contains("intervall"));
    }

    #[test]
    fn rejects_bad_hubs_and_ports() {
        let hub = |body: &str| format!("[[hub]]\n{body}\n");
        let p = |extra: &str| {
            hub(&format!(
                "[[hub.port]]\nport = 1\nmodel = \"pure-plus\"\n{extra}"
            ))
        };
        assert!(load_err(&hub("unit = 0")).contains("unit"));
        assert!(load_err("[[hub]]\n[[hub]]\n").contains("twice"));
        assert!(load_err(&hub("fans = \"openrgb\"")).contains("fans"));
        assert!(load_err(&p("fan = \"curve:gpu\"")).contains("no [curve.gpu]"));
        assert!(load_err(&p("fan = \"fixed:120\"")).contains("0 to 100"));
        assert!(load_err(&p("fan = \"fast\"")).contains("use"));
        assert!(
            load_err(&p("light = { effect = \"full\", color = \"ff0000\" }"))
                .contains("not \"riingd\"")
        );
        assert!(load_err(&hub("[[hub.port]]\nport = 6\nmodel = \"pure-plus\"")).contains("1 to 5"));
        assert!(
            load_err(&hub("[[hub.port]]\nport = 1\nmodel = \"riing\"")).contains("riingctl models")
        );
        assert!(
            load_err(&hub("[[hub.port]]\nport = \"1-2\"\nmodel = \"pure-plus\"\n[[hub.port]]\nport = 2\nmodel = \"pure-plus\""))
                .contains("port 2: configured twice")
        );
        assert!(
            load_err(&hub(
                "fans = \"none\"\n[[hub.port]]\nport = 1\nmodel = \"pure-plus\"\nfan = \"fixed:50\""
            ))
            .contains("fans = \"none\"")
        );
        assert!(
            load_err(&hub(
                "[[hub.port]]\nport = 1\nmodel = \"lumi-plus\"\nfan = \"fixed:50\""
            ))
            .contains("has no fan")
        );
    }

    #[test]
    fn rejects_bad_curves() {
        let c = |body: &str| load_err(&format!("[curve.c]\n{body}\n"));
        assert!(c("sensors = []\npoints = [[30, 30]]").contains("sensor"));
        assert!(c("sensors = [\"x\"]\npoints = []").contains("point"));
        assert!(c("sensors = [\"x\"]\npoints = [[50, 30], [40, 60]]").contains("sorted"));
        assert!(c("sensors = [\"x\"]\npoints = [[50, 101]]").contains("0 to 100"));
        assert!(
            c("sensors = [\"x\"]\npoints = [[50, 30]]\nhysteresis = -1").contains("hysteresis")
        );
    }

    #[test]
    fn light_specs() {
        let spec = |effect: &str, color: Option<&str>, colors: Option<&str>| LightSpec {
            effect: effect.into(),
            color: color.map(Into::into),
            colors: colors.map(Into::into),
            speed: None,
        };
        assert_eq!(
            spec("off", None, None).to_effect(9).unwrap(),
            Effect::Full(Rgb::OFF)
        );
        assert_eq!(
            spec("spectrum", None, None).to_effect(9).unwrap(),
            Effect::Spectrum(Speed::Normal)
        );
        assert!(spec("full", None, None).to_effect(9).is_err());
        assert!(
            spec("leds", None, Some(&["ff0000"; 10].join(",")))
                .to_effect(9)
                .is_err()
        );
        assert_eq!(
            spec("pulse", Some("ff0000"), None).to_effect(9).unwrap(),
            Effect::Pulse(Speed::Normal, vec![Rgb::new(0xff, 0, 0)])
        );
        assert!(spec("sparkle", None, None).to_effect(9).is_err());
    }
}
