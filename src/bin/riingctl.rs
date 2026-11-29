// SPDX-License-Identifier: GPL-3.0-or-later

//! riingctl: one-shot status and control for TT RGB Plus hubs
//! (docs/design/0004).

use std::error::Error as _;
use std::io::ErrorKind;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use riing::Error;
use riing::control::{Backend, ColorList, Direct, PortList};
use riing::device::Model;
use riing::discovery::{self, HubInfo};
use riing::lighting::{Effect, Rgb, Speed};
use riing::protocol::Percent;

/// Errors from the hub, or from choosing a hub (plain messages).
enum CliError {
    Hub(Error),
    Msg(&'static str),
}

impl From<Error> for CliError {
    fn from(e: Error) -> Self {
        CliError::Hub(e)
    }
}

type Result<T> = std::result::Result<T, CliError>;

#[derive(Parser)]
#[command(
    version,
    about = "Status and control for Thermaltake TT RGB Plus fan hubs",
    after_help = "Nothing is saved on the hub: its own profile comes back after a power cycle."
)]
struct Cli {
    /// Hub unit (DIP switch). Needed only with more than one hub.
    #[arg(long, value_name = "UNIT", global = true)]
    hub: Option<u8>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show firmware, fan speed and RPM of every port.
    Status,
    /// Set fan speed in percent.
    Fan {
        /// 2, 1,3, 1-3 or all
        ports: PortList,
        /// 0 to 100
        #[arg(value_parser = clap::value_parser!(u8).range(0..=100))]
        percent: u8,
    },
    /// Set lighting.
    Light {
        /// 2, 1,3, 1-3 or all
        ports: PortList,
        #[command(subcommand)]
        effect: LightCommand,
    },
    /// List device model names and LED counts.
    Models,
}

#[derive(Subcommand)]
enum LightCommand {
    /// All LEDs off.
    Off,
    /// One color on every LED.
    Full { color: Rgb },
    /// One color per LED, in LED order.
    Leds { colors: ColorList },
    /// Built-in flow animation.
    Flow { speed: Option<Speed> },
    /// Built-in rainbow animation.
    Spectrum { speed: Option<Speed> },
    /// Built-in ripple animation with the given colors.
    Ripple { speed: Speed, colors: ColorList },
    /// Built-in blink animation with the given colors.
    Blink { speed: Speed, colors: ColorList },
    /// Built-in pulse animation with the given colors.
    Pulse { speed: Speed, colors: ColorList },
    /// Built-in wave animation with the given colors.
    Wave { speed: Speed, colors: ColorList },
}

impl LightCommand {
    fn effect(self) -> Effect {
        let or_normal = |s: Option<Speed>| s.unwrap_or(Speed::Normal);
        match self {
            LightCommand::Off => Effect::Full(Rgb::OFF),
            LightCommand::Full { color } => Effect::Full(color),
            LightCommand::Leds { colors } => Effect::PerLed(colors.0),
            LightCommand::Flow { speed } => Effect::Flow(or_normal(speed)),
            LightCommand::Spectrum { speed } => Effect::Spectrum(or_normal(speed)),
            LightCommand::Ripple { speed, colors } => Effect::Ripple(speed, colors.0),
            LightCommand::Blink { speed, colors } => Effect::Blink(speed, colors.0),
            LightCommand::Pulse { speed, colors } => Effect::Pulse(speed, colors.0),
            LightCommand::Wave { speed, colors } => Effect::Wave(speed, colors.0),
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse(); // usage errors exit with 2
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            report(&e);
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Models => {
            for (name, model) in Model::all_named() {
                let fan = if model.has_fan() { "fan" } else { "" };
                let tested = if model.verified() { "tested" } else { "" };
                let line = format!(
                    "{name:<18} {:>2} LEDs  {fan:<3}  {tested}",
                    model.led_count()
                );
                println!("{}", line.trim_end());
            }
            println!(
                "{:<18} 1-20 LEDs, e.g. generic:16 or generic-fan:12",
                "generic[-fan]:N"
            );
            Ok(())
        }
        Command::Status => {
            let hubs = select_hubs(cli.hub, true)?;
            for (i, info) in hubs.into_iter().enumerate() {
                if i > 0 {
                    println!();
                }
                print_status(open(info)?.as_mut())?;
            }
            Ok(())
        }
        Command::Fan { ports, percent } => {
            let mut hub = open(single_hub(cli.hub)?)?;
            let speed = Percent::new(percent).expect("clap checked the range");
            for p in ports.0 {
                hub.set_fan_speed(p, speed)?;
            }
            Ok(())
        }
        Command::Light { ports, effect } => {
            let mut hub = open(single_hub(cli.hub)?)?;
            let effect = effect.effect();
            for p in ports.0 {
                hub.set_lighting(p, &effect)?;
            }
            Ok(())
        }
    }
}

fn print_status(hub: &mut dyn Backend) -> Result<()> {
    let s = hub.status()?;
    println!(
        "hub {}  {}  firmware {}",
        s.unit,
        s.devnode.display(),
        s.firmware
    );
    for f in &s.fans {
        let note = if f.rpm == 0 { "  (no fan)" } else { "" };
        println!(
            "  port {}  {:>4}  {:>5} rpm{note}",
            f.port,
            f.speed.to_string(),
            f.rpm
        );
    }
    Ok(())
}

/// The hubs a command applies to. `all_ok`: without `--hub`, several hubs
/// are fine (status shows them all).
fn select_hubs(unit: Option<u8>, all_ok: bool) -> Result<Vec<HubInfo>> {
    let hubs = discovery::find_hubs()?;
    if hubs.is_empty() {
        return Err(CliError::Msg("no Thermaltake G3 hub found"));
    }
    match unit {
        Some(u) => {
            let found: Vec<_> = hubs.into_iter().filter(|h| h.unit == u).collect();
            if found.is_empty() {
                return Err(CliError::Msg("no hub with that unit number"));
            }
            Ok(found)
        }
        None if all_ok || hubs.len() == 1 => Ok(hubs),
        None => Err(CliError::Msg(
            "several hubs found; pick one with --hub (see riingctl status)",
        )),
    }
}

fn single_hub(unit: Option<u8>) -> Result<HubInfo> {
    let mut hubs = select_hubs(unit, false)?;
    if hubs.len() > 1 {
        // Two hubs with the same DIP switch setting.
        return Err(CliError::Msg(
            "several hubs share that unit number; give them different DIP switch settings",
        ));
    }
    Ok(hubs.remove(0))
}

fn open(info: HubInfo) -> Result<Box<dyn Backend>> {
    // Step 6: try the riingd socket first (design 0004, "Access").
    Ok(Box::new(Direct::open(info)?))
}

fn report(e: &CliError) {
    let e = match e {
        CliError::Msg(m) => {
            eprintln!("error: {m}");
            return;
        }
        CliError::Hub(e) => e,
    };
    let mut msg = match e {
        Error::Busy(path) => format!("{} is in use by riingd or another riingctl", path.display()),
        _ => e.to_string(),
    };
    let mut source = e.source();
    while let Some(s) = source {
        msg.push_str(&format!(": {s}"));
        source = s.source();
    }
    eprintln!("error: {msg}");
    if let Error::Open { source, .. } = e
        && source.kind() == ErrorKind::PermissionDenied
    {
        eprintln!("hint: run with sudo, or install the udev rule (see README)");
    }
}
