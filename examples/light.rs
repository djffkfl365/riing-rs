// SPDX-License-Identifier: GPL-3.0-or-later

//! Development tool for the step 4 hardware test (docs/design/0003).
//! Changes what the fans look like; nothing is saved on the hub.
//!
//!     light [--port N] full RRGGBB
//!     light [--port N] leds RRGGBB,RRGGBB,...      per-LED colors
//!     light [--port N] off
//!     light [--port N] spectrum [extreme|fast|normal|slow]
//!     light [--port N] raw-full RRGGBB,...         FULL mode, colors as given
//!     light init                                   send fe 33
//!     light fan N PERCENT                          set fan speed
//!     light status N                               read fan status
//!
//! Without `--port`, lighting goes to ports 1 to 5.

use std::error::Error;
use std::process::ExitCode;
use std::time::Duration;

use riing::discovery;
use riing::hidraw::HidrawDevice;
use riing::lighting::{Effect, MAX_LEDS, Rgb};
use riing::protocol::{Hub, Percent, Port};
use riing::transport;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let mut msg = e.to_string();
            let mut source = e.source();
            while let Some(s) = source {
                msg.push_str(&format!(": {s}"));
                source = s.source();
            }
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn colors(arg: Option<&String>) -> Result<Vec<Rgb>, Box<dyn Error>> {
    let arg = arg.ok_or("missing colors")?;
    Ok(arg
        .split(',')
        .map(str::parse)
        .collect::<Result<Vec<Rgb>, _>>()?)
}

fn port(arg: Option<&String>) -> Result<Port, Box<dyn Error>> {
    let n: u8 = arg.ok_or("missing port")?.parse()?;
    Ok(Port::new(n).ok_or("port must be 1 to 5")?)
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let ports = if args.first().map(String::as_str) == Some("--port") {
        let p = port(args.get(1))?;
        args.drain(..2);
        vec![p]
    } else {
        Port::ALL.to_vec()
    };
    let cmd = args
        .first()
        .ok_or("missing command, see source for usage")?
        .clone();

    let info = discovery::find_hubs()?
        .into_iter()
        .next()
        .ok_or("no Thermaltake G3 hub found")?;
    let mut hub = Hub::new(HidrawDevice::open_exclusive(&info.devnode)?);

    let effect = match cmd.as_str() {
        "full" => Effect::Full(colors(args.get(1))?[0]),
        "leds" => Effect::PerLed(colors(args.get(1))?),
        "off" => Effect::Full(Rgb::OFF),
        "spectrum" => Effect::Spectrum(args.get(1).map_or("normal", String::as_str).parse()?),
        "raw-full" => {
            // FULL (19) with different colors per LED, bypassing Effect::Full,
            // to see whether the hub reads only the first color.
            let c = colors(args.get(1))?;
            if c.len() > MAX_LEDS {
                return Err(format!("at most {MAX_LEDS} colors").into());
            }
            // Raw transact below has no lazy init, so make sure here.
            hub.init()?;
            let mut dev = hub.into_transport();
            for p in ports {
                let mut req = vec![0x32, 0x52, p.get(), 0x19];
                req.extend(c.iter().flat_map(|c| [c.g, c.r, c.b]));
                let reply = transport::transact(
                    &mut dev,
                    &transport::report(&req),
                    Duration::from_millis(250),
                    |r| r.starts_with(&[0x32, 0x52]),
                )?;
                if reply[2] != 0xfc {
                    return Err(format!("port {p}: hub rejected, status {:02x}", reply[2]).into());
                }
                println!("port {p}: ok");
            }
            return Ok(());
        }
        "init" => {
            hub.init()?;
            println!("init ok");
            return Ok(());
        }
        "fan" => {
            let p = port(args.get(1))?;
            let n: u8 = args.get(2).ok_or("missing percent")?.parse()?;
            hub.set_fan_speed(p, Percent::new(n).ok_or("percent must be 0 to 100")?)?;
            println!("port {p}: set {n}%");
            return Ok(());
        }
        "status" => {
            let p = port(args.get(1))?;
            let s = hub.fan_status(p)?;
            println!("port {p}: {} {} rpm", s.speed, s.rpm);
            return Ok(());
        }
        other => return Err(format!("unknown command {other:?}").into()),
    };
    for p in ports {
        hub.set_lighting(p, &effect)?;
    }
    println!("ok (automatic inits: {})", hub.init_count());
    Ok(())
}
