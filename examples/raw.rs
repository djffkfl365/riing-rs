// SPDX-License-Identifier: GPL-3.0-or-later

//! Development tool: send one raw command to the first hub and print the reply.
//!
//!     cargo build --example raw
//!     sudo ./target/debug/examples/raw 33 51 01
//!
//! Bytes are hex. A reply counts as ours when it repeats the request header:
//! the first 3 bytes for GET (`33 ..`, e.g. `33 51 <port>`), the first 2
//! bytes otherwise. `33 fe` ("not initialized") is also shown. This sends
//! *anything* you give it, including SET (0x32) commands, so prefer GET
//! (0x33) unless you know what it does.

use std::error::Error;
use std::process::ExitCode;
use std::time::Duration;

use riing::discovery;
use riing::hidraw::HidrawDevice;
use riing::transport::{self, REPORT_LEN};

const NOT_INITIALIZED: [u8; 2] = [0x33, 0xfe];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // Print the whole chain: "cannot open /dev/hidraw1: Permission denied".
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
    let bytes = std::env::args()
        .skip(1)
        .map(|s| u8::from_str_radix(&s, 16).map_err(|e| format!("bad hex byte {s:?}: {e}")))
        .collect::<Result<Vec<u8>, _>>()?;
    if bytes.is_empty() {
        return Err("usage: raw <hex byte>...   e.g. raw 33 51 01".into());
    }
    if bytes.len() > REPORT_LEN {
        return Err(format!("at most {REPORT_LEN} bytes, got {}", bytes.len()).into());
    }
    let header_len = if bytes[0] == 0x33 { 3 } else { 2 }.min(bytes.len());
    let header = &bytes[..header_len];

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

    let mut dev = HidrawDevice::open_exclusive(&hub.devnode)?;
    let reply = transport::transact(
        &mut dev,
        &transport::report(&bytes),
        Duration::from_millis(250),
        |r| r.starts_with(header) || r.starts_with(&NOT_INITIALIZED),
    )?;

    let hex: Vec<String> = reply[..16].iter().map(|b| format!("{b:02x}")).collect();
    println!("reply: {}", hex.join(" "));
    if reply.starts_with(&NOT_INITIALIZED) && !bytes.starts_with(&NOT_INITIALIZED) {
        println!("(hub is not initialized; send `fe 33` first)");
    }
    Ok(())
}
