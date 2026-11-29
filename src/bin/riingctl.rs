// SPDX-License-Identifier: GPL-3.0-or-later

//! riingctl: one-shot status and control for TT RGB Plus hubs
//! (docs/design/0004).

use std::error::Error as _;
use std::io::ErrorKind;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use riing::Error;
use riing::control::{self, Backend, ColorList, Direct, HubStatus, PortList, PortResults};
use riing::device::Model;
use riing::discovery::{self, HubInfo};
use riing::lighting::{Effect, Rgb, Speed};
use riing::protocol::Percent;

enum CliError {
    /// From the hub or the device node.
    Hub(Error),
    /// A plain message (choosing a hub, partial failures already printed).
    Msg(String),
    /// Bad arguments found after clap was done: exit code 2 like clap's.
    Usage(String),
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
    Full {
        /// rrggbb, e.g. ff0000 (quote '#ff0000' in a shell)
        color: Rgb,
    },
    /// One color per LED, in LED order.
    Leds {
        /// rrggbb,rrggbb,... (at most 20)
        colors: ColorList,
    },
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
            eprintln!("error: {}", message(&e));
            if let Some(h) = hint(&e) {
                eprintln!("hint: {h}");
            }
            match e {
                CliError::Usage(_) => ExitCode::from(2),
                _ => ExitCode::FAILURE,
            }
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
            if let [info] = hubs.as_slice() {
                print!("{}", format_status(&open(info)?.status()?));
                return Ok(());
            }
            let mut failed = 0;
            for (i, info) in hubs.into_iter().enumerate() {
                if i > 0 {
                    println!();
                }
                // One unreachable hub must not hide the others.
                match open(&info).and_then(|mut b| Ok(b.status()?)) {
                    Ok(s) => print!("{}", format_status(&s)),
                    Err(e) => {
                        eprintln!("error: hub {}: {}", info.unit, message(&e));
                        if let Some(h) = hint(&e) {
                            eprintln!("hint: {h}");
                        }
                        failed += 1;
                    }
                }
            }
            if failed > 0 {
                return Err(CliError::Msg(format!("{failed} hub(s) could not be read")));
            }
            Ok(())
        }
        Command::Fan { ports, percent } => {
            let speed = Percent::new(percent).expect("clap checked the range");
            let mut hub = open(&single_hub(cli.hub)?)?;
            check(hub.set_fan_speed(&ports.0, speed))
        }
        Command::Light { ports, effect } => {
            let effect = effect.effect();
            // Catch bad arguments (e.g. 21 colors) before touching the hub.
            effect
                .encode()
                .map_err(|e| CliError::Usage(e.to_string()))?;
            let mut hub = open(&single_hub(cli.hub)?)?;
            check(hub.set_lighting(&ports.0, &effect))
        }
    }
}

/// Print each failed port; fail if any did.
fn check(results: PortResults) -> Result<()> {
    let failed: Vec<_> = results.iter().filter(|(_, r)| r.is_err()).collect();
    if failed.is_empty() {
        return Ok(());
    }
    for (port, r) in &failed {
        if let Err(e) = r {
            eprintln!("error: port {port}: {}", chain(e));
        }
    }
    let done = results.len() - failed.len();
    Err(CliError::Msg(format!(
        "{} of {} ports failed ({done} applied)",
        failed.len(),
        results.len()
    )))
}

fn format_status(s: &HubStatus) -> String {
    let mut out = format!(
        "hub {}  {}  firmware {}\n",
        s.unit,
        s.devnode.display(),
        s.firmware
    );
    for f in &s.fans {
        // A guess: the hub cannot tell. A fan set to 0 % reads 0 rpm too.
        let note = if f.rpm == 0 && f.speed.get() > 0 {
            "  (no fan?)"
        } else {
            ""
        };
        out.push_str(&format!(
            "  port {}  {:>4}  {:>5} rpm{note}\n",
            f.port,
            f.speed.to_string(),
            f.rpm
        ));
    }
    out
}

fn select_hubs(unit: Option<u8>, several_ok: bool) -> Result<Vec<HubInfo>> {
    control::choose_hubs(discovery::find_hubs()?, unit, several_ok).map_err(CliError::Msg)
}

fn single_hub(unit: Option<u8>) -> Result<HubInfo> {
    Ok(select_hubs(unit, false)?.remove(0))
}

fn open(info: &HubInfo) -> Result<Box<dyn Backend>> {
    // Step 6: try the riingd socket first (design 0004, "Access").
    match Direct::open(info.clone()) {
        Ok(d) => Ok(Box::new(d)),
        Err(Error::Busy(path)) => Err(CliError::Msg(format!(
            "hub {} ({}) is in use by riingd or another riingctl",
            info.unit,
            path.display()
        ))),
        Err(e) => Err(e.into()),
    }
}

/// An error and all its sources on one line.
fn chain(e: &Error) -> String {
    let mut msg = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        msg.push_str(&format!(": {s}"));
        source = s.source();
    }
    msg
}

fn message(e: &CliError) -> String {
    match e {
        CliError::Hub(e) => chain(e),
        CliError::Msg(m) | CliError::Usage(m) => m.clone(),
    }
}

fn hint(e: &CliError) -> Option<&'static str> {
    match e {
        CliError::Hub(Error::Open { source, .. })
            if source.kind() == ErrorKind::PermissionDenied =>
        {
            Some("run with sudo, or install the udev rule (see README)")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind as ClapKind;
    use riing::protocol::{FanStatus, FirmwareVersion, Port};

    fn parse(args: &[&str]) -> std::result::Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("riingctl").chain(args.iter().copied()))
    }

    #[test]
    fn parses_commands() {
        let cli = parse(&["light", "1,3", "ripple", "fast", "ff0000,00ff00"]).unwrap();
        match cli.command {
            Command::Light { ports, effect } => {
                assert_eq!(ports.0.len(), 2);
                assert!(matches!(effect.effect(), Effect::Ripple(Speed::Fast, c) if c.len() == 2));
            }
            _ => panic!("wrong command"),
        }
        let cli = parse(&["light", "all", "flow"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Light {
                effect: LightCommand::Flow { speed: None },
                ..
            }
        ));
        // --hub is global, so it also works after the subcommand.
        assert_eq!(parse(&["status", "--hub", "2"]).unwrap().hub, Some(2));
    }

    #[test]
    fn bad_arguments_are_usage_errors() {
        for args in [
            &["fan", "1", "101"][..],
            &["fan", "0", "50"],
            &["fan", "1", "-5"],
            &["light", "1", "full", "zz"],
            &["light", "1", "pulse", "normal"],
            &["frobnicate"],
        ] {
            let err = parse(args)
                .err()
                .unwrap_or_else(|| panic!("{args:?} parsed"));
            assert_eq!(err.exit_code(), 2, "{args:?}");
            assert_ne!(err.kind(), ClapKind::DisplayHelp);
        }
    }

    #[test]
    fn formats_status() {
        let fan = |port, speed, rpm| FanStatus {
            port: Port::new(port).unwrap(),
            speed: Percent::new(speed).unwrap(),
            rpm,
            unknown: 0xff,
        };
        let s = HubStatus {
            unit: 1,
            devnode: "/dev/hidraw1".into(),
            firmware: FirmwareVersion {
                major: 2,
                minor: 0,
                patch: 3,
            },
            fans: vec![fan(1, 60, 1051), fan(4, 60, 0), fan(5, 0, 0)],
        };
        assert_eq!(
            format_status(&s),
            "hub 1  /dev/hidraw1  firmware 2.0.3\n\
             \x20 port 1   60%   1051 rpm\n\
             \x20 port 4   60%      0 rpm  (no fan?)\n\
             \x20 port 5    0%      0 rpm\n"
        );
    }

    #[test]
    fn messages_and_hints() {
        let denied = CliError::Hub(Error::Open {
            path: "/dev/hidraw1".into(),
            source: std::io::Error::from(ErrorKind::PermissionDenied),
        });
        assert_eq!(
            message(&denied),
            "cannot open /dev/hidraw1: permission denied"
        );
        assert!(hint(&denied).is_some());
        assert!(hint(&CliError::Msg("x".into())).is_none());
    }
}
