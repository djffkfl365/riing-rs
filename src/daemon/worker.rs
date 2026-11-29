// SPDX-License-Identifier: GPL-3.0-or-later

//! One thread per hub: the only code that touches that hub
//! (docs/design/0005, "Architecture").
//!
//! The worker keeps the *wanted* state (fan speed and lighting per port)
//! and makes the hub match it. When the hub is missing or unplugged it
//! keeps the wanted state, retries every [`RETRY`], and applies
//! everything again once the hub is back.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::control::HubStatus;
use crate::discovery::{self, HubInfo};
use crate::error::Error;
use crate::hidraw::HidrawDevice;
use crate::lighting::Effect;
use crate::protocol::{Hub, Percent, Port};
use crate::transport::Transport;

use super::config::{FanMode, FanOwner, HubConfig};
use super::log;

/// How often a missing or busy hub is looked for again.
pub const RETRY: Duration = Duration::from_secs(5);

/// Result per port, errors as messages (they travel over the socket).
pub type PortReport = Vec<(Port, Result<(), String>)>;

/// Finds and opens one hub.
pub trait Connect: Send + 'static {
    type T: Transport + Send;
    /// `Ok(None)` while the hub is not plugged in.
    fn connect(&mut self) -> crate::Result<Option<(HubInfo, Self::T)>>;
}

/// The real thing: look the unit up in sysfs and open it with the lock.
pub struct HidrawConnector {
    pub unit: u8,
}

impl Connect for HidrawConnector {
    type T = HidrawDevice;

    fn connect(&mut self) -> crate::Result<Option<(HubInfo, HidrawDevice)>> {
        let Some(info) = discovery::find_hubs()?
            .into_iter()
            .find(|h| h.unit == self.unit)
        else {
            return Ok(None);
        };
        let dev = HidrawDevice::open_exclusive(&info.devnode)?;
        Ok(Some((info, dev)))
    }
}

enum Msg {
    /// Speed from the control loop (curve or fixed). No reply.
    Auto(Port, Percent),
    /// Manual override from riingctl; `None` = back to auto.
    Manual(Vec<Port>, Option<Percent>, Sender<PortReport>),
    Light(Vec<Port>, Effect, Sender<PortReport>),
    Status(Sender<Result<HubStatus, String>>),
    /// Set riingd-owned fans to this speed (if any), then stop.
    Shutdown(Option<Percent>, Sender<()>),
}

/// Talk to a worker thread.
#[derive(Clone)]
pub struct WorkerHandle {
    pub unit: u8,
    tx: Sender<Msg>,
}

fn gone(unit: u8) -> String {
    format!("hub {unit}: worker stopped")
}

impl WorkerHandle {
    pub fn set_auto(&self, port: Port, speed: Percent) {
        // A stopped worker only happens during shutdown; nothing to do.
        let _ = self.tx.send(Msg::Auto(port, speed));
    }

    pub fn set_manual(&self, ports: Vec<Port>, speed: Option<Percent>) -> PortReport {
        self.ask(|tx| Msg::Manual(ports.clone(), speed, tx))
            .unwrap_or_else(|e| ports.iter().map(|&p| (p, Err(e.clone()))).collect())
    }

    pub fn set_light(&self, ports: Vec<Port>, effect: Effect) -> PortReport {
        self.ask(|tx| Msg::Light(ports.clone(), effect, tx))
            .unwrap_or_else(|e| ports.iter().map(|&p| (p, Err(e.clone()))).collect())
    }

    pub fn status(&self) -> Result<HubStatus, String> {
        self.ask(Msg::Status)?
    }

    /// Apply `exit_speed` and wait for the worker to finish that.
    pub fn shutdown(&self, exit_speed: Option<Percent>) {
        let _ = self.ask(|tx| Msg::Shutdown(exit_speed, tx));
    }

    fn ask<R>(&self, msg: impl FnOnce(Sender<R>) -> Msg) -> Result<R, String> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(msg(tx)).map_err(|_| gone(self.unit))?;
        rx.recv().map_err(|_| gone(self.unit))
    }
}

/// Wanted and applied state of one port's fan.
#[derive(Default)]
struct FanState {
    auto: Option<Percent>,
    manual: Option<Percent>,
    /// What the hub has now, as far as we know. `None` after (re)connect.
    applied: Option<Percent>,
    /// riingd set this fan at some point (config or override), so
    /// `exit_speed` applies to it.
    owned: bool,
}

impl FanState {
    fn wanted(&self) -> Option<Percent> {
        self.manual.or(self.auto)
    }
}

struct Worker<C: Connect> {
    config: HubConfig,
    connector: C,
    hub: Option<(HubInfo, Hub<C::T>)>,
    fans: BTreeMap<Port, FanState>,
    lights: BTreeMap<Port, (Effect, bool)>,
    next_connect: Instant,
    retry: Duration,
    /// Last connection problem, to log it once instead of every retry.
    last_problem: Option<String>,
}

pub fn spawn<C: Connect>(config: HubConfig, connector: C) -> (WorkerHandle, JoinHandle<()>) {
    spawn_with_retry(config, connector, RETRY)
}

fn spawn_with_retry<C: Connect>(
    config: HubConfig,
    connector: C,
    retry: Duration,
) -> (WorkerHandle, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let unit = config.unit;
    let mut fans = BTreeMap::new();
    let mut lights = BTreeMap::new();
    for (&port, p) in &config.ports {
        if p.fan != FanMode::None {
            fans.insert(
                port,
                FanState {
                    owned: true,
                    ..FanState::default()
                },
            );
        }
        if let Some(effect) = &p.light {
            lights.insert(port, (effect.clone(), false));
        }
    }
    let worker = Worker {
        config,
        connector,
        hub: None,
        fans,
        lights,
        next_connect: Instant::now(),
        retry,
        last_problem: None,
    };
    let join = thread::Builder::new()
        .name(format!("hub{unit}"))
        .spawn(move || worker.run(rx))
        .expect("spawning a thread");
    (WorkerHandle { unit, tx }, join)
}

impl<C: Connect> Worker<C> {
    fn unit(&self) -> u8 {
        self.config.unit
    }

    fn run(mut self, rx: Receiver<Msg>) {
        self.sync();
        loop {
            let msg = if self.hub.is_some() {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                rx.recv_timeout(self.next_connect.saturating_duration_since(Instant::now()))
            };
            match msg {
                Ok(Msg::Shutdown(speed, done)) => {
                    self.shutdown(speed);
                    let _ = done.send(());
                    return;
                }
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.sync();
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Auto(port, speed) => self.fans.entry(port).or_default().auto = Some(speed),
            Msg::Manual(ports, speed, reply) => {
                let report = if self.config.fans == FanOwner::None {
                    let e = format!(
                        "fans on hub {} are not managed by riingd (fans = \"none\")",
                        self.unit()
                    );
                    ports.iter().map(|&p| (p, Err(e.clone()))).collect()
                } else {
                    for &p in &ports {
                        let f = self.fans.entry(p).or_default();
                        f.manual = speed;
                        f.owned |= speed.is_some();
                    }
                    self.sync();
                    ports.iter().map(|&p| (p, self.fan_result(p))).collect()
                };
                let _ = reply.send(report);
            }
            Msg::Light(ports, effect, reply) => {
                for &p in &ports {
                    self.lights.insert(p, (effect.clone(), false));
                }
                self.sync();
                let report = ports
                    .iter()
                    .map(|&p| {
                        let applied = self.lights.get(&p).is_some_and(|(_, a)| *a);
                        (
                            p,
                            if applied {
                                Ok(())
                            } else {
                                Err(self.not_applied())
                            },
                        )
                    })
                    .collect();
                let _ = reply.send(report);
            }
            Msg::Status(reply) => {
                let _ = reply.send(self.status());
            }
            Msg::Shutdown(..) => unreachable!("handled in run"),
        }
    }

    fn fan_result(&self, port: Port) -> Result<(), String> {
        let f = &self.fans[&port];
        if f.wanted().is_none() || f.applied == f.wanted() {
            Ok(())
        } else {
            Err(self.not_applied())
        }
    }

    fn not_applied(&self) -> String {
        match &self.last_problem {
            Some(p) => format!("not applied yet: {p}"),
            None => format!("hub {} not connected; will apply when it is", self.unit()),
        }
    }

    fn status(&mut self) -> Result<HubStatus, String> {
        let unit = self.unit();
        let Some((info, hub)) = &mut self.hub else {
            return Err(format!("hub {unit} not connected"));
        };
        let result = (|| {
            let firmware = hub.firmware_version()?;
            let fans = Port::ALL
                .iter()
                .map(|&p| hub.fan_status(p))
                .collect::<crate::Result<_>>()?;
            Ok(HubStatus {
                unit,
                devnode: info.devnode.clone(),
                firmware,
                fans,
            })
        })();
        result.map_err(|e| self.failed(e))
    }

    /// Note an error from the hub. A disconnect drops the device.
    fn failed(&mut self, e: Error) -> String {
        let msg = format!("hub {}: {e}", self.unit());
        if matches!(e, Error::Disconnected(_)) {
            log::warn(format!("{msg}; waiting for it to come back"));
            self.disconnected();
        } else {
            log::warn(&msg);
        }
        self.last_problem = Some(msg.clone());
        msg
    }

    fn disconnected(&mut self) {
        self.hub = None;
        self.next_connect = Instant::now() + self.retry;
        for f in self.fans.values_mut() {
            f.applied = None;
        }
        for l in self.lights.values_mut() {
            l.1 = false;
        }
    }

    /// Connect if needed and make the hub match the wanted state.
    fn sync(&mut self) {
        if self.hub.is_none() && Instant::now() >= self.next_connect {
            self.connect();
        }
        if self.hub.is_none() {
            return;
        }
        let pending: Vec<(Port, Percent)> = self
            .fans
            .iter()
            .filter_map(|(&p, f)| f.wanted().filter(|&w| f.applied != Some(w)).map(|w| (p, w)))
            .collect();
        for (port, speed) in pending {
            let Some((_, hub)) = &mut self.hub else {
                return;
            };
            match hub.set_fan_speed(port, speed) {
                Ok(()) => self.fans.get_mut(&port).expect("listed").applied = Some(speed),
                Err(e) => {
                    self.failed(e);
                }
            }
        }
        let pending: Vec<(Port, Effect)> = self
            .lights
            .iter()
            .filter(|(_, (_, applied))| !applied)
            .map(|(&p, (e, _))| (p, e.clone()))
            .collect();
        for (port, effect) in pending {
            let Some((_, hub)) = &mut self.hub else {
                return;
            };
            match hub.set_lighting(port, &effect) {
                Ok(()) => self.lights.get_mut(&port).expect("listed").1 = true,
                Err(e) => {
                    self.failed(e);
                }
            }
        }
    }

    fn connect(&mut self) {
        self.next_connect = Instant::now() + self.retry;
        let problem = match self.connector.connect() {
            Ok(Some((info, dev))) => {
                log::info(format!(
                    "hub {} connected at {}",
                    self.unit(),
                    info.devnode.display()
                ));
                self.hub = Some((info, Hub::new(dev)));
                self.last_problem = None;
                return;
            }
            Ok(None) => format!("hub {} not found; waiting for it", self.unit()),
            Err(Error::Busy(path)) => format!(
                "hub {} ({}) is locked by another riing process; retrying",
                self.unit(),
                path.display()
            ),
            Err(e) => format!("hub {}: {e}; retrying", self.unit()),
        };
        if self.last_problem.as_ref() != Some(&problem) {
            log::warn(&problem);
        }
        self.last_problem = Some(problem);
    }

    fn shutdown(&mut self, speed: Option<Percent>) {
        let Some(speed) = speed else { return };
        let Some((_, hub)) = &mut self.hub else {
            return;
        };
        for (&port, f) in &self.fans {
            if f.owned
                && let Err(e) = hub.set_fan_speed(port, speed)
            {
                log::warn(format!(
                    "hub {} port {port}: exit speed not set: {e}",
                    self.config.unit
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::config::{LightingOwner, PortConfig};
    use crate::device::Model;
    use crate::lighting::Rgb;
    use crate::sim::{FakeHub, SharedHub};
    use std::sync::{Arc, Mutex};

    /// Hands out the shared fake hub while `present` is true.
    struct FakeConnector {
        hub: SharedHub,
        present: Arc<Mutex<bool>>,
    }

    impl Connect for FakeConnector {
        type T = SharedHub;

        fn connect(&mut self) -> crate::Result<Option<(HubInfo, SharedHub)>> {
            if !*self.present.lock().unwrap() {
                return Ok(None);
            }
            self.hub.lock().unplugged = false;
            let info = HubInfo {
                devnode: "/dev/fake".into(),
                product_id: 0x1fa5,
                unit: 1,
            };
            Ok(Some((info, self.hub.clone())))
        }
    }

    const TEST_RETRY: Duration = Duration::from_millis(20);

    fn wait_retry() {
        thread::sleep(TEST_RETRY * 3);
    }

    fn port(n: u8) -> Port {
        Port::new(n).unwrap()
    }

    fn pct(n: u8) -> Percent {
        Percent::new(n).unwrap()
    }

    fn config(fans: FanOwner) -> HubConfig {
        let mut ports = BTreeMap::new();
        for n in 1..=2 {
            ports.insert(
                port(n),
                PortConfig {
                    model: Model::PurePlus,
                    fan: FanMode::Curve("cpu".into()),
                    light: (n == 1).then_some(Effect::Full(Rgb::new(0x39, 0xc5, 0xbb))),
                },
            );
        }
        HubConfig {
            unit: 1,
            fans,
            lighting: LightingOwner::Riingd,
            ports,
        }
    }

    fn start(present: bool) -> (WorkerHandle, JoinHandle<()>, SharedHub, Arc<Mutex<bool>>) {
        let hub = SharedHub::new(FakeHub::default());
        let flag = Arc::new(Mutex::new(present));
        let (h, j) = spawn_with_retry(
            config(FanOwner::Riingd),
            FakeConnector {
                hub: hub.clone(),
                present: flag.clone(),
            },
            TEST_RETRY,
        );
        (h, j, hub, flag)
    }

    /// A status round trip: the worker has handled everything sent before.
    fn settle(h: &WorkerHandle) {
        let _ = h.status();
    }

    #[test]
    fn applies_lighting_at_start_and_auto_speeds() {
        let (h, j, hub, _) = start(true);
        h.set_auto(port(1), pct(45));
        settle(&h);
        {
            let fake = hub.lock();
            assert_eq!(fake.speeds[0], 45);
            assert!(fake.lighting[0].is_some());
            assert!(fake.lighting[1].is_none()); // port 2 has no light config
        }
        // Same speed again: nothing sent.
        let before = hub.lock().requests.len();
        h.set_auto(port(1), pct(45));
        settle(&h);
        let sent: Vec<u8> = hub.lock().requests[before..].iter().map(|r| r[0]).collect();
        assert!(
            sent.iter().all(|&b| b == 0x33),
            "only status reads: {sent:x?}"
        );
        h.shutdown(None);
        j.join().unwrap();
    }

    #[test]
    fn manual_override_wins_until_auto() {
        let (h, j, hub, _) = start(true);
        h.set_auto(port(1), pct(45));
        let r = h.set_manual(vec![port(1)], Some(pct(90)));
        assert!(r[0].1.is_ok());
        h.set_auto(port(1), pct(50)); // curve moves, override holds
        settle(&h);
        assert_eq!(hub.lock().speeds[0], 90);
        h.set_manual(vec![port(1)], None);
        assert_eq!(hub.lock().speeds[0], 50);
        h.shutdown(None);
        j.join().unwrap();
    }

    #[test]
    fn manual_refused_when_fans_not_ours() {
        let hub = SharedHub::new(FakeHub::default());
        let (h, j) = spawn_with_retry(
            config(FanOwner::None),
            FakeConnector {
                hub: hub.clone(),
                present: Arc::new(Mutex::new(true)),
            },
            TEST_RETRY,
        );
        let r = h.set_manual(vec![port(1)], Some(pct(90)));
        assert!(r[0].1.as_ref().unwrap_err().contains("not managed"));
        assert_eq!(hub.lock().speeds[0], 60);
        h.shutdown(None);
        j.join().unwrap();
    }

    #[test]
    fn reapplies_everything_after_reconnect() {
        let (h, j, hub, present) = start(true);
        h.set_auto(port(1), pct(45));
        h.set_manual(vec![port(2)], Some(pct(70)));

        // Unplug and pretend the hub lost power: back to defaults.
        *present.lock().unwrap() = false;
        {
            let mut fake = hub.lock();
            fake.unplugged = true;
            fake.speeds = [60; 5];
            fake.lighting = [None; 5];
            fake.initialized = false;
        }
        let err = h.status().unwrap_err();
        assert!(err.contains("disconnected"), "{err}");
        assert!(h.status().unwrap_err().contains("not connected"));

        // Plugged back in: the next retry reconnects and re-applies.
        *present.lock().unwrap() = true;
        wait_retry();
        h.status().expect("reconnected");
        let fake = hub.lock();
        assert_eq!(&fake.speeds[..2], &[45, 70]);
        assert!(fake.lighting[0].is_some());
        drop(fake);
        h.shutdown(None);
        j.join().unwrap();
    }

    #[test]
    fn missing_hub_answers_and_applies_later() {
        let (h, j, hub, present) = start(false);
        assert!(h.status().unwrap_err().contains("not connected"));
        let r = h.set_light(vec![port(3)], Effect::Full(Rgb::OFF));
        assert!(r[0].1.is_err());
        assert!(hub.lock().requests.is_empty());

        *present.lock().unwrap() = true;
        wait_retry();
        h.status().expect("connected");
        assert!(hub.lock().lighting[2].is_some());
        h.shutdown(None);
        j.join().unwrap();
    }

    #[test]
    fn shutdown_sets_exit_speed_on_owned_fans_only() {
        let (h, j, hub, _) = start(true);
        h.set_auto(port(1), pct(40));
        h.set_auto(port(2), pct(40));
        settle(&h);
        h.shutdown(Some(pct(100)));
        j.join().unwrap();
        let fake = hub.lock();
        assert_eq!(&fake.speeds[..3], &[100, 100, 60]); // port 3 not configured
    }
}
