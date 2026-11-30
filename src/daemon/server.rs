// SPDX-License-Identifier: GPL-3.0-or-later

//! The Unix socket riingctl talks to (docs/design/0005, "Socket protocol").

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::ipc::{FanSpeed, HubReport, PortControl, PortReport, Request, Response};
use crate::lighting::MAX_LEDS;
use crate::protocol::Port;

use super::config::{Config, FanMode};
use super::log;
use super::worker::WorkerHandle;

/// Total time a client gets to send its requests. riingctl sends one and
/// is done in milliseconds; this only stops a stuck or slow client from
/// holding its thread forever.
const CLIENT_BUDGET: Duration = Duration::from_secs(10);
/// Clients served at the same time. One that connects and sends nothing
/// must not block riingctl or a status bar, so each gets its own thread;
/// beyond this many, new ones are told to try again.
const MAX_CLIENTS: usize = 8;
/// Longest request line accepted.
const MAX_LINE: u64 = 64 * 1024;

/// Bind the socket, replacing a stale file from a riingd that died, but
/// refusing to start when another riingd is answering on it.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    if UnixStream::connect(path).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "another process answers on it: is riingd already running?",
        ));
    }
    match fs::symlink_metadata(path) {
        // A socket left behind by a riingd that died.
        Ok(m) if m.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "exists and is not a socket; not removing it",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    // Owner and group come from the systemd unit (riing:riing).
    fs::set_permissions(path, fs::Permissions::from_mode(0o660))?;
    Ok(listener)
}

/// Accept clients forever on a background thread, each served on its own
/// thread (at most `MAX_CLIENTS` (8) at once).
pub fn spawn(listener: UnixListener, config: Config, workers: Vec<WorkerHandle>) {
    let shared = Arc::new((config, workers));
    let active = Arc::new(AtomicUsize::new(0));
    thread::Builder::new()
        .name("socket".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let s = match stream {
                    Ok(s) => s,
                    Err(e) => {
                        log::warn(format!("socket accept: {e}"));
                        continue;
                    }
                };
                if active.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
                    active.fetch_sub(1, Ordering::SeqCst);
                    let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = reply(&s, &Response::error("riingd is busy, try again"));
                    continue;
                }
                let shared = Arc::clone(&shared);
                let active = Arc::clone(&active);
                let spawned =
                    thread::Builder::new()
                        .name("socket client".into())
                        .spawn(move || {
                            let _done = Done(active);
                            let (config, workers) = &*shared;
                            if let Err(e) = serve_client(s, config, workers, CLIENT_BUDGET) {
                                log::warn(format!("socket client: {e}"));
                            }
                        });
                if let Err(e) = spawned {
                    // The closure (and its Done) was dropped: count is back.
                    log::warn(format!("socket client thread: {e}"));
                }
            }
        })
        .expect("spawning a thread");
}

/// Counts a client thread as finished, even if it panics.
struct Done(Arc<AtomicUsize>);

impl Drop for Done {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn reply(mut w: &UnixStream, response: &Response) -> io::Result<()> {
    let mut out = serde_json::to_string(response).expect("responses always serialize");
    out.push('\n');
    w.write_all(out.as_bytes())
}

/// A reader that fails once `until` has passed, however slowly the bytes
/// trickle in (a plain read timeout restarts with every byte).
struct Deadline {
    stream: UnixStream,
    until: Instant,
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

fn serve_client(
    stream: UnixStream,
    config: &Config,
    workers: &[WorkerHandle],
    budget: Duration,
) -> io::Result<()> {
    stream.set_write_timeout(Some(budget))?;
    let writer = stream.try_clone()?;
    let until = Instant::now() + budget;
    let mut reader = BufReader::new(Deadline { stream, until }).take(MAX_LINE);
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(());
            }
            Err(e) => return Err(e),
        }
        if !line.ends_with('\n') {
            // Hit MAX_LINE, or EOF before the newline.
            return reply(
                &writer,
                &Response::error("request too long or not ended by a newline"),
            );
        }
        reader.set_limit(MAX_LINE);
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(req) => handle(req, config, workers),
            Err(e) => Response::error(format!("bad request: {e}")),
        };
        reply(&writer, &response)?;
    }
}

/// The worker for `hub`, or riingd's only hub when `hub` is `None`.
fn worker(hub: Option<u8>, workers: &[WorkerHandle]) -> Result<&WorkerHandle, String> {
    match hub {
        Some(u) => workers
            .iter()
            .find(|w| w.unit == u)
            .ok_or_else(|| format!("hub {u} is not in riingd's config")),
        None => match workers {
            [w] => Ok(w),
            [] => Err("riingd has no hubs configured".into()),
            _ => Err("several hubs configured; pick one with --hub".into()),
        },
    }
}

fn ok_ports(report: Vec<(Port, Result<(), String>)>) -> Response {
    let ok = report.iter().all(|(_, r)| r.is_ok());
    Response {
        ok,
        error: (!ok).then(|| "some ports failed".into()),
        hubs: Vec::new(),
        ports: report
            .into_iter()
            .map(|(port, r)| PortReport {
                port,
                error: r.err(),
            })
            .collect(),
    }
}

fn dedup(mut ports: Vec<Port>) -> Vec<Port> {
    ports.sort();
    ports.dedup();
    ports
}

pub fn handle(req: Request, config: &Config, workers: &[WorkerHandle]) -> Response {
    let req = match req {
        // Each port at most once: a request listing port 1 a thousand
        // times must not keep the hub busy for minutes.
        Request::Fan { hub, ports, speed } => Request::Fan {
            hub,
            ports: dedup(ports),
            speed,
        },
        Request::Light { hub, ports, effect } => Request::Light {
            hub,
            ports: dedup(ports),
            effect,
        },
        other => other,
    };
    match req {
        Request::Status { hub } => {
            let chosen: Vec<&WorkerHandle> = match hub {
                None => workers.iter().collect(),
                Some(_) => match worker(hub, workers) {
                    Ok(w) => vec![w],
                    Err(e) => return Response::error(e),
                },
            };
            let hubs: Vec<HubReport> = chosen
                .into_iter()
                .map(|w| match w.status() {
                    Ok(s) => HubReport {
                        unit: w.unit,
                        control: control(config, w.unit, &s.manual),
                        status: Some(s.hub),
                        error: None,
                    },
                    Err(e) => HubReport {
                        unit: w.unit,
                        status: None,
                        error: Some(e),
                        control: Vec::new(),
                    },
                })
                .collect();
            Response {
                ok: hubs.iter().all(|h| h.error.is_none()),
                error: None,
                hubs,
                ports: Vec::new(),
            }
        }
        Request::Fan { hub, ports, speed } => {
            let w = match worker(hub, workers) {
                Ok(w) => w,
                Err(e) => return Response::error(e),
            };
            let speed = match speed {
                FanSpeed::Percent(p) => Some(p),
                FanSpeed::Auto(_) => None,
            };
            ok_ports(w.set_manual(ports, speed))
        }
        Request::Light { hub, ports, effect } => {
            let w = match worker(hub, workers) {
                Ok(w) => w,
                Err(e) => return Response::error(e),
            };
            let hub_config = config.hubs.iter().find(|h| h.unit == w.unit);
            let mut report = Vec::new();
            for port in ports {
                // Check the effect against the model on that port, if known.
                let leds = hub_config
                    .and_then(|h| h.ports.get(&port))
                    .map_or(MAX_LEDS, |p| p.model.led_count());
                match effect.to_effect(leds) {
                    Ok(e) => report.extend(w.set_light(vec![port], e)),
                    Err(e) => report.push((port, Err(e))),
                }
            }
            ok_ports(report)
        }
    }
}

/// Who sets each fan on hub `unit`: the config, or a manual override.
fn control(config: &Config, unit: u8, manual: &[Port]) -> Vec<PortControl> {
    let configured = config
        .hubs
        .iter()
        .find(|h| h.unit == unit)
        .map(|h| &h.ports);
    Port::ALL
        .iter()
        .filter_map(|&port| {
            let (by, curve) = if manual.contains(&port) {
                ("manual", None)
            } else {
                match configured.and_then(|p| p.get(&port)).map(|p| &p.fan) {
                    Some(FanMode::Curve(c)) => ("curve", Some(c.clone())),
                    Some(FanMode::Fixed(_)) => ("fixed", None),
                    Some(FanMode::None) | None => return None,
                }
            };
            Some(PortControl {
                port,
                by: by.into(),
                curve,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::worker::{self, Connect};
    use crate::discovery::HubInfo;
    use crate::ipc::Client;
    use crate::protocol::Percent;
    use crate::sim::{FakeHub, SharedHub};

    struct Always(SharedHub);

    impl Connect for Always {
        type T = SharedHub;
        fn connect(&mut self) -> crate::Result<Option<(HubInfo, SharedHub)>> {
            let info = HubInfo {
                devnode: "/dev/fake".into(),
                product_id: 0x1fa5,
                unit: 1,
            };
            Ok(Some((info, self.0.clone())))
        }
    }

    const CONFIG: &str = r#"
[[hub]]
unit = 1
  [[hub.port]]
  port = 1
  model = "pure-plus"
  fan = "fixed:40"
"#;

    #[test]
    fn end_to_end_over_a_real_socket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("riingd.sock");
        let config = Config::from_toml(CONFIG).unwrap();
        let hub = SharedHub::new(FakeHub::default());
        let (w, _join) = worker::spawn(config.hubs[0].clone(), Always(hub.clone()), None);
        w.set_auto(Port::new(1).unwrap(), Percent::new(40).unwrap());

        let listener = bind(&path).unwrap();
        spawn(listener, config, vec![w]);
        // A second riingd must not steal the socket.
        assert!(bind(&path).is_err());

        // A client that connects and says nothing does not block others.
        let _idle = UnixStream::connect(&path).unwrap();
        let mut c = Client::connect(&path).unwrap().expect("listening");
        let started = Instant::now();
        let hubs = c.status(None).unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(hubs[0].control.len(), 1);
        assert_eq!(hubs[0].control[0].to_string(), "fixed");
        assert_eq!(hubs[0].status.as_ref().unwrap().fans[0].speed.get(), 40);

        let p1 = Port::new(1).unwrap();
        let res = c.set_fan(Some(1), &[p1], Percent::new(85));
        assert!(res[0].1.is_ok());
        assert_eq!(hub.lock().speeds[0], 85);
        let control = &c.status(None).unwrap()[0].control;
        assert_eq!(control[0].to_string(), "manual");
        let res = c.set_fan(None, &[p1], None);
        assert!(res[0].1.is_ok());
        assert_eq!(hub.lock().speeds[0], 40);

        // "auto" on a port without a curve keeps the override.
        let p2 = Port::new(2).unwrap();
        assert!(c.set_fan(None, &[p2], Percent::new(70))[0].1.is_ok());
        let res = c.set_fan(None, &[p2], None);
        assert!(
            res[0]
                .1
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("no curve")
        );
        assert_eq!(hub.lock().speeds[1], 70);

        // Errors come back as messages.
        assert!(
            c.status(Some(7))
                .unwrap_err()
                .to_string()
                .contains("not in riingd's config")
        );
        let r = c
            .call(&Request::Light {
                hub: None,
                ports: vec![p1],
                effect: crate::daemon::config::LightSpec {
                    effect: "leds".into(),
                    color: None,
                    colors: Some(["ff0000"; 10].join(",")),
                    speed: None,
                },
            })
            .unwrap();
        assert!(!r.ok);
        assert!(r.ports[0].error.as_ref().unwrap().contains("9 LEDs"));
    }

    #[test]
    fn garbage_gets_an_error_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        spawn(bind(&path).unwrap(), Config::from_toml("").unwrap(), vec![]);
        let mut s = UnixStream::connect(&path).unwrap();
        s.write_all(b"hello\n").unwrap();
        let mut line = String::new();
        BufReader::new(&s).read_line(&mut line).unwrap();
        let r: Response = serde_json::from_str(&line).unwrap();
        assert!(!r.ok);
        assert!(r.error.unwrap().contains("bad request"));
    }

    #[test]
    fn regular_file_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("riingd.toml");
        fs::write(&path, "important").unwrap();
        assert!(bind(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "important");
    }

    #[test]
    fn slow_client_is_dropped_after_its_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        let listener = bind(&path).unwrap();
        let client = UnixStream::connect(&path).unwrap();
        let (server_side, _) = listener.accept().unwrap();
        let start = Instant::now();
        // The client never sends a newline: serve_client must give up.
        let mut c = client.try_clone().unwrap();
        c.write_all(b"{").unwrap();
        let budget = Duration::from_millis(200);
        serve_client(server_side, &Config::from_toml("").unwrap(), &[], budget).unwrap();
        assert!(start.elapsed() < budget + Duration::from_secs(2));
    }

    #[test]
    fn duplicate_ports_are_handled_once() {
        assert_eq!(dedup(vec![Port::new(2).unwrap(); 1000]).len(), 1);
    }

    #[test]
    fn stale_socket_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s");
        drop(bind(&path).unwrap()); // listener gone, file stays
        assert!(path.exists());
        bind(&path).expect("stale file replaced");
    }
}
