// SPDX-License-Identifier: GPL-3.0-or-later

//! riingd: fan curves and lighting for TT RGB Plus hubs
//! (docs/design/0005).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;

use clap::Parser;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use riing::daemon::config::{self, Config, FanMode};
use riing::daemon::controller::Controller;
use riing::daemon::worker::{self, HidrawConnector};
use riing::daemon::{log, sensors, server};
use riing::ipc;

#[derive(Parser)]
#[command(
    version,
    about = "Fan curves and lighting for Thermaltake TT RGB Plus hubs"
)]
struct Cli {
    /// Config file.
    #[arg(long, value_name = "PATH", default_value = config::DEFAULT_PATH)]
    config: PathBuf,

    /// Socket for riingctl.
    #[arg(long, value_name = "PATH", default_value = ipc::DEFAULT_SOCKET)]
    socket: PathBuf,

    /// Check the config and the sensors it uses, print what riingd would
    /// do, and exit. Does not touch the hubs.
    #[arg(long)]
    check: bool,

    /// hwmon directory (for testing).
    #[arg(long, value_name = "PATH", default_value = sensors::HWMON, hide = true)]
    hwmon: PathBuf,
}

/// Exit code for a config error. The systemd unit does not restart on
/// it (`RestartPreventExitStatus=2`): trying again won't help.
const EXIT_CONFIG: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let controller = match load(&cli) {
        Ok(c) => c,
        Err((code, e)) => {
            eprintln!("riingd: error: {e}");
            return code;
        }
    };
    match run(cli, controller) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("riingd: error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The config, ready to run. Errors in the file itself exit with
/// [`EXIT_CONFIG`]; a sensor that is not there (yet) exits 1, so systemd
/// tries again: at boot the sensor driver may simply not be loaded yet.
fn load(cli: &Cli) -> Result<Controller, (ExitCode, String)> {
    let path = cli.config.display();
    let bad = |e: String| (ExitCode::from(EXIT_CONFIG), e);
    let text = fs::read_to_string(&cli.config).map_err(|e| {
        bad(format!(
            "cannot read {path}: {e} (example: docs/riingd.example.toml)"
        ))
    })?;
    let config = Config::from_toml(&text).map_err(|e| bad(format!("{path}: {e}")))?;
    if config.hubs.is_empty() {
        return Err(bad(format!("{path}: no [[hub]] configured")));
    }
    Controller::new(config, &cli.hwmon).map_err(|e| (ExitCode::FAILURE, format!("{path}: {e}")))
}

fn run(cli: Cli, mut controller: Controller) -> Result<(), String> {
    if cli.check {
        print_check(&cli.config, &mut controller);
        return Ok(());
    }
    let config = controller.config().clone();

    // Bind first: a second riingd stops here, before touching any hub.
    if let Some(dir) = cli.socket.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let listener = server::bind(&cli.socket)
        .map_err(|e| format!("cannot listen on {}: {e}", cli.socket.display()))?;
    let mut signals = Signals::new([SIGTERM, SIGINT]).map_err(|e| format!("signals: {e}"))?;

    // Everything that should end riingd arrives here: a signal, or a
    // thread that died. A frozen control loop or hub worker must not go
    // unnoticed while fans keep their last speed.
    let (events, event) = mpsc::channel::<Event>();
    {
        let events = events.clone();
        thread::Builder::new()
            .name("signals".into())
            .spawn(move || {
                for sig in signals.forever() {
                    let _ = events.send(Event::Signal(sig));
                }
            })
            .map_err(|e| format!("cannot start signal thread: {e}"))?;
    }
    let (deaths, death) = mpsc::channel::<String>();
    {
        let events = events.clone();
        thread::spawn(move || {
            if let Ok(what) = death.recv() {
                let _ = events.send(Event::Crash(what));
            }
        });
    }

    let mut workers = Vec::new();
    let mut joins = Vec::new();
    for hub in &config.hubs {
        let (w, j) = worker::spawn(
            hub.clone(),
            HidrawConnector { unit: hub.unit },
            Some(deaths.clone()),
        );
        workers.push(w);
        joins.push(j);
    }
    server::spawn(listener, config.clone(), workers.clone());

    let (stop, stopped) = mpsc::channel();
    let control = {
        let workers = workers.clone();
        thread::Builder::new()
            .name("control".into())
            .spawn(move || {
                let _notice = CrashNotice(Some(events));
                controller.run(&workers, stopped);
            })
            .map_err(|e| format!("cannot start control thread: {e}"))?
    };
    log::info(format!(
        "running: {} hub(s), socket {}",
        workers.len(),
        cli.socket.display()
    ));

    let crashed = match event.recv() {
        Ok(Event::Signal(sig)) => {
            log::info(format!("signal {sig}, stopping"));
            None
        }
        Ok(Event::Crash(what)) => {
            log::warn(format!(
                "{what}; stopping so the service manager can restart riingd"
            ));
            Some(what)
        }
        Err(_) => Some("event channel closed".to_string()),
    };

    drop(stop);
    let _ = control.join();
    if let Some(speed) = config.exit_speed {
        log::info(format!("setting riingd-managed fans to {speed}"));
    }
    for w in &workers {
        w.shutdown(config.exit_speed);
    }
    for j in joins {
        let _ = j.join();
    }
    let _ = fs::remove_file(&cli.socket);
    match crashed {
        None => Ok(()),
        Some(what) => Err(what),
    }
}

enum Event {
    Signal(i32),
    Crash(String),
}

/// Reports a panic of the control thread to the main thread.
struct CrashNotice(Option<mpsc::Sender<Event>>);

impl Drop for CrashNotice {
    fn drop(&mut self) {
        if thread::panicking()
            && let Some(tx) = self.0.take()
        {
            let _ = tx.send(Event::Crash("control loop crashed".into()));
        }
    }
}

fn print_check(path: &Path, controller: &mut Controller) {
    let config = controller.config().clone();
    println!("{}: ok", path.display());
    let exit = config
        .exit_speed
        .map_or("keep".to_string(), |s| s.to_string());
    println!("interval {:?}, exit speed {exit}", config.interval);
    for hub in &config.hubs {
        println!(
            "hub {}: fans {}, lighting {}",
            hub.unit,
            format!("{:?}", hub.fans).to_lowercase(),
            format!("{:?}", hub.lighting).to_lowercase()
        );
        for (port, p) in &hub.ports {
            let fan = match &p.fan {
                FanMode::None => "-".to_string(),
                FanMode::Fixed(s) => format!("fixed {s}"),
                FanMode::Curve(c) => format!("curve {c}"),
            };
            let light = p
                .light
                .as_ref()
                .map_or("-".to_string(), |e| ipc::light_spec(e).effect);
            println!(
                "  port {port}  {:<16} fan {fan:<12} light {light}",
                p.model.to_string()
            );
        }
    }
    let speeds = controller.tick(sensors::read_max);
    for (name, inputs) in controller.inputs() {
        let temp =
            sensors::read_max(inputs).map_or("unreadable".to_string(), |t| format!("{t:.1} °C"));
        let speed = config
            .hubs
            .iter()
            .flat_map(|h| h.ports.iter().map(move |(p, c)| (h.unit, *p, c)))
            .find(|(_, _, c)| c.fan == FanMode::Curve(name.clone()))
            .and_then(|(u, p, _)| speeds.iter().find(|(su, sp, _)| *su == u && *sp == p))
            .map_or("unused".to_string(), |(_, _, s)| s.to_string());
        println!("curve {name}: now {temp} -> {speed}");
        for i in inputs {
            println!("  {}", i.display());
        }
    }
}
