// SPDX-License-Identifier: GPL-3.0-or-later

//! Development tool: send one raw command to the first hub and print the reply.
//!
//!     cargo build --example raw
//!     sudo ./target/debug/examples/raw 33 51 01
//!
//! Bytes are hex. The first reply whose first byte equals the command's
//! first byte is printed. This sends *anything* you give it, including
//! SET (0x32) commands, so prefer GET (0x33) unless you know what it does.

use std::time::Duration;

use riing::discovery;
use riing::hidraw::HidrawDevice;
use riing::transport;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::env::args()
        .skip(1)
        .map(|s| u8::from_str_radix(&s, 16))
        .collect::<Result<Vec<u8>, _>>()?;
    let Some(&first) = bytes.first() else {
        eprintln!("usage: raw <hex byte>...   e.g. raw 33 51 01");
        std::process::exit(2);
    };

    let hubs = discovery::find_hubs()?;
    for h in &hubs {
        println!(
            "hub unit {} at {} (264a:{:04x})",
            h.unit,
            h.devnode.display(),
            h.product_id
        );
    }
    let hub = hubs.first().ok_or("no Thermaltake G3 hub found")?;

    let mut dev = HidrawDevice::open(&hub.devnode)?;
    dev.try_lock_exclusive()?;

    let reply = transport::transact(
        &mut dev,
        &transport::report(&bytes),
        Duration::from_millis(250),
        |r| r[0] == first,
    )?;
    let hex: Vec<String> = reply[..16].iter().map(|b| format!("{b:02x}")).collect();
    println!("reply: {}", hex.join(" "));
    Ok(())
}
