// SPDX-License-Identifier: GPL-3.0-or-later

//! Development tool: show firmware and fan status of the first hub.
//!
//!     cargo build --example hub
//!     sudo ./target/debug/examples/hub              # read only
//!     sudo ./target/debug/examples/hub --set-same   # + set each fan to its current speed
//!
//! `--set-same` sends `32 51` with the speed the fan already has, so nothing
//! visibly changes; it checks that the hub answers SET with `fc`.

use std::error::Error;
use std::process::ExitCode;

use riing::discovery;
use riing::hidraw::HidrawDevice;
use riing::protocol::{Hub, Port};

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

fn run() -> Result<(), Box<dyn Error>> {
    let set_same = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--set-same") => true,
        Some(other) => return Err(format!("unknown argument {other:?}").into()),
    };

    let info = discovery::find_hubs()?
        .into_iter()
        .next()
        .ok_or("no Thermaltake G3 hub found")?;
    let mut hub = Hub::new(HidrawDevice::open_exclusive(&info.devnode)?);

    println!("hub unit {} at {}", info.unit, info.devnode.display());
    println!("firmware {}", hub.firmware_version()?);
    for port in Port::ALL {
        let s = hub.fan_status(port)?;
        println!(
            "port {port}: {:>4}  {:>5} rpm  (byte3 {:02x})",
            s.speed.to_string(),
            s.rpm,
            s.unknown
        );
        if set_same && s.rpm > 0 {
            hub.set_fan_speed(port, s.speed)?;
            let after = hub.fan_status(port)?;
            println!("        set {} -> ok, now {}", s.speed, after.speed);
        }
    }
    println!("inits sent by this run: {}", hub.init_count());
    Ok(())
}
