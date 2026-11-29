// SPDX-License-Identifier: GPL-3.0-or-later

//! The control loop: every tick, temperatures → curves → wanted speeds
//! for the hub workers (docs/design/0005, "Curves").

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use crate::protocol::{Percent, Port};

use super::config::{Config, ConfigError, FanMode};
use super::curve::CurveState;
use super::worker::WorkerHandle;
use super::{log, sensors};

pub struct Controller {
    config: Config,
    /// Resolved `temp*_input` files per curve.
    inputs: BTreeMap<String, Vec<PathBuf>>,
    states: BTreeMap<String, CurveState>,
    /// Curves whose sensors failed, so the warning is logged once.
    failing: BTreeSet<String>,
}

impl Controller {
    /// Resolve every curve's sensors under `hwmon` (normally
    /// [`sensors::HWMON`]). A sensor spec that matches nothing is a config
    /// error: better to refuse to start than to run fans blind.
    pub fn new(config: Config, hwmon: &Path) -> Result<Self, ConfigError> {
        let mut inputs = BTreeMap::new();
        for (name, curve) in &config.curves {
            let mut found = Vec::new();
            for spec in &curve.sensors {
                let matched = sensors::resolve(hwmon, spec);
                if matched.is_empty() {
                    return Err(ConfigError(format!(
                        "curve {name}: sensor {spec:?} not found in {}",
                        hwmon.display()
                    )));
                }
                found.extend(matched);
            }
            inputs.insert(name.clone(), found);
        }
        Ok(Self {
            config,
            inputs,
            states: BTreeMap::new(),
            failing: BTreeSet::new(),
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The sensor files each curve reads (for `riingd --check`).
    pub fn inputs(&self) -> &BTreeMap<String, Vec<PathBuf>> {
        &self.inputs
    }

    /// One tick: the speed every configured fan should run at now.
    /// `read` gives the hottest temperature of a set of inputs.
    pub fn tick(&mut self, read: impl Fn(&[PathBuf]) -> Option<f32>) -> Vec<(u8, Port, Percent)> {
        // Each curve once per tick, however many fans use it.
        let mut speeds = BTreeMap::new();
        for (name, curve) in &self.config.curves {
            let temp = read(&self.inputs[name]);
            match temp {
                None if self.failing.insert(name.clone()) => log::warn(format!(
                    "curve {name}: no sensor readable, fans at {}",
                    curve.fail_speed
                )),
                Some(_) if self.failing.remove(name) => {
                    log::info(format!("curve {name}: sensors back"));
                }
                _ => {}
            }
            let speed = self
                .states
                .entry(name.clone())
                .or_default()
                .update(curve, temp);
            speeds.insert(name.as_str(), speed);
        }

        let mut out = Vec::new();
        for hub in &self.config.hubs {
            for (&port, p) in &hub.ports {
                let speed = match &p.fan {
                    FanMode::None => continue,
                    FanMode::Fixed(s) => *s,
                    FanMode::Curve(name) => speeds[name.as_str()],
                };
                out.push((hub.unit, port, speed));
            }
        }
        out
    }

    /// Tick every `interval` until `stop` receives or is dropped.
    pub fn run(mut self, workers: &[WorkerHandle], stop: Receiver<()>) {
        let interval = self.config.interval;
        loop {
            for (unit, port, speed) in self.tick(sensors::read_max) {
                if let Some(w) = workers.iter().find(|w| w.unit == unit) {
                    w.set_auto(port, speed);
                }
            }
            match stop.recv_timeout(interval) {
                Err(RecvTimeoutError::Timeout) => {}
                _ => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::fs;

    const CONFIG: &str = r#"
[[hub]]
unit = 1
  [[hub.port]]
  port = 1
  model = "pure-plus"
  fan = "curve:cpu"
  [[hub.port]]
  port = 2
  model = "pure-plus"
  fan = "fixed:40"
  [[hub.port]]
  port = 3
  model = "pure-plus"

[curve.cpu]
sensors = ["coretemp:Package id 0"]
points = [[30, 30], [70, 100]]
"#;

    fn hwmon() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("hwmon1");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("name"), "coretemp\n").unwrap();
        fs::write(d.join("temp1_label"), "Package id 0\n").unwrap();
        fs::write(d.join("temp1_input"), "50000\n").unwrap();
        t
    }

    fn port(n: u8) -> Port {
        Port::new(n).unwrap()
    }

    fn pct(n: u8) -> Percent {
        Percent::new(n).unwrap()
    }

    #[test]
    fn computes_speeds_for_configured_fans() {
        let t = hwmon();
        let mut c = Controller::new(Config::from_toml(CONFIG).unwrap(), t.path()).unwrap();
        let out = c.tick(sensors::read_max);
        assert_eq!(out, [(1, port(1), pct(65)), (1, port(2), pct(40))]);
    }

    #[test]
    fn unknown_sensor_refuses_to_start() {
        let t = hwmon();
        let text = CONFIG.replace("Package id 0", "Package id 1");
        let err = Controller::new(Config::from_toml(&text).unwrap(), t.path())
            .err()
            .unwrap();
        assert!(err.0.contains("not found"), "{err}");
    }

    #[test]
    fn sensor_failure_runs_fail_speed() {
        let t = hwmon();
        let mut c = Controller::new(Config::from_toml(CONFIG).unwrap(), t.path()).unwrap();
        let temp = Cell::new(Some(30.0));
        let read = |_: &[PathBuf]| temp.get();
        assert_eq!(c.tick(read)[0].2, pct(30));
        temp.set(None);
        assert_eq!(c.tick(read)[0].2, pct(100));
        temp.set(Some(30.0));
        assert_eq!(c.tick(read)[0].2, pct(30));
    }
}
