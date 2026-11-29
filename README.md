# riing

Linux driver, daemon and CLI for Thermaltake **TT RGB Plus** fan hubs
(Riing Plus, Pure Plus, ...), written in Rust.

A rewrite of [linux_thermaltake_riing](https://github.com/chestm007/linux_thermaltake_riing)
by Max Chesterfield. Not affiliated with or endorsed by Thermaltake.

> Status: early development. Nothing works yet.

> **AI disclosure:** this project is vibe coded with [Claude Code](https://claude.com/claude-code).
> Code is written by Claude and reviewed and hardware-tested by the maintainer
> step by step. Please report anything that looks wrong.

## Goals

- Single static binary, no Python, no libusb/hidapi C dependency (talks to `/dev/hidraw*` directly)
- Low CPU usage in the daemon (upstream issue #41)
- Correct packaging: udev rule + systemd unit (upstream #44, #52)
- No crash when the hub is missing (upstream #49)
- Pure Plus fan support (upstream #58)

## Supported hardware

| Device | USB ID | Status |
| --- | --- | --- |
| TT RGB Plus hub (G3) | `264a:1fa5` + (unit − 1) | in progress (tested: unit 1) |
| Riing Plus fan (12 LEDs) | via hub | planned |
| Pure Plus 12 RGB fan (9 LEDs) | via hub | in progress |

## Protocol notes

Verified on a G3 hub (`264a:1fa5`) with 3× Pure Plus 12 RGB:

| Command | Bytes | Reply |
| --- | --- | --- |
| Init | `fe 33` | `fe 33 fc ...` |
| Get fan | `33 51 <port>` | `33 51 <port> ff <speed%> <rpm_lo> <rpm_hi>` |
| Get firmware version | `33 50` | `33 50 <major> <minor> <patch>` (ours: 2.0.3) |
| Set fan speed | `32 51 <port> 01 <speed%>` | `32 51 fc ...` (no port echo) |
| Any command before init | | `33 fe ...` (not initialized) |

Reports are 64 bytes; on hidraw prefix a `0x00` report ID when writing.

## Roadmap

1. [x] Project skeleton
2. [x] `hidraw` transport + hub discovery
3. [x] Protocol: init, get/set fan speed
4. [ ] Device models (Riing Plus, Pure Plus) + lighting
5. [ ] `riingctl` CLI
6. [ ] `riingd` daemon + TOML config + fan curves
7. [ ] udev rule, systemd unit, packaging

## License

GPL-3.0-or-later. See [LICENSE](LICENSE). Upstream code is
Copyright (C) 2018 Max Chesterfield, GPL-2.0-or-later.
