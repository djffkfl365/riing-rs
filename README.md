# riing: Thermaltake RGB fan controller for Linux

> [!IMPORTANT]
> **This project is fully vibe coded.** Every line of code and
> documentation was written by Claude through
> [Claude Code](https://claude.com/claude-code), and reviewed by Claude
> subagents. The maintainer set the direction, made the design decisions
> and tested each step on real hardware. Please report anything that
> looks wrong.

Linux driver, daemon and CLI for Thermaltake **TT RGB Plus** fan hubs
(Riing Plus, Pure Plus, ...), written in Rust.

A rewrite of [linux_thermaltake_riing](https://github.com/chestm007/linux_thermaltake_riing)
by Max Chesterfield. Not affiliated with or endorsed by Thermaltake.

> Status: early development. `riingctl` (status, fan speed, lighting) and
> `riingd` (fan curves, socket) work on real hardware, with a udev rule and
> a systemd unit. Releases come as .deb, .rpm and a tarball.

## Goals

- Two small binaries, no Python, no libusb/hidapi C dependency: they talk to
  `/dev/hidraw*` directly and link only glibc (and libgcc_s). Not static.
- Low CPU usage in the daemon (upstream issue #41)
- Correct packaging: udev rule + systemd unit (upstream #44, #52)
- No crash when the hub is missing (upstream #49)
- Pure Plus fan support (upstream #58)

## Supported hardware

| Device | USB ID | Status |
| --- | --- | --- |
| TT RGB Plus hub (G3) | `264a:1fa5` + (unit − 1) | tested (unit 1) |
| Pure Plus 12 RGB fan (9 LEDs) | via hub | tested: fan + lighting, LED 0 at 2 o'clock, clockwise |
| Riing Plus, Floe Riing, Pacific, Lumi Plus | via hub | supported (`riingctl models`), untested |
| Riing Trio / Quad controllers, TT Sync, PSUs, LCD coolers | own USB IDs | not supported |

The maintainer only owns the tested hardware above. If you have
something else, see [CONTRIBUTING.md](CONTRIBUTING.md): support is added
together with owners who can test it.

## Usage

```
riingctl status                     # firmware, speed and RPM per port
                                    # (with riingd: curve / fixed / manual)
riingctl fan 1-3 60                 # fans on ports 1-3 to 60 %
riingctl fan 1-3 auto               # back to riingd's curve (needs riingd)
riingctl light all full 39c5bb      # one color on every LED
riingctl light 1 leds ff0000,00ff00 # per-LED colors
riingctl light all spectrum slow    # built-in rainbow
riingctl light all pulse normal 39c5bb  # built-in animation in one color
riingctl light all off
riingctl models                     # device names for the config
```

With more than one hub, pick one with `--hub N` (DIP switch unit);
`status` without it shows all hubs. riingctl first tries riingd's socket
(`/run/riing/riingd.sock`, change with `--socket PATH`); if nothing
listens there it opens the hub directly.

Needs access to `/dev/hidrawN`, or to riingd's socket when riingd runs:
after installing (below), be in the `riing` group (`sudo usermod -aG
riing $USER`, log in again). Nothing is saved on the hub; its own profile comes back after a power
cycle.

## Install

From the [releases page](https://github.com/djffkfl365/riing-rs/releases)
(x86_64, glibc 2.34+), nothing to build:

```
sudo apt install ./riing_<version>_amd64.deb      # Debian, Ubuntu
sudo dnf install ./riing-<version>-1.x86_64.rpm   # Fedora (tested); other rpm distros untested
```

The package creates the `riing` user and applies the udev rule; continue
with "Daemon" below. Other distributions: the `.tar.gz` has the binaries,
`sudo make install` in it copies them (no compiler needed), then run the
commands below from `systemd-sysusers` on.

From source (Rust 1.88 or newer, systemd):

```
make
sudo make install          # to /usr/local; PREFIX=/usr DESTDIR=... for packages
sudo systemd-sysusers      # creates the riing user and group
sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=hidraw
```

`make install` only copies files and prints these commands. `make
uninstall` removes them again. Details:
[docs/design/0006](docs/design/0006-packaging.md).

## Daemon

`riingd` runs fan curves from hwmon temperature sensors and answers
`riingctl` on `/run/riing/riingd.sock`. Start from
[docs/riingd.example.toml](docs/riingd.example.toml) as
`/etc/riing/riingd.toml`, then:

```
# package: /usr/share/doc/riing, make install: /usr/local/share/doc/riing
sudo install -Dm644 /usr/share/doc/riing/riingd.example.toml /etc/riing/riingd.toml
sudoedit /etc/riing/riingd.toml
riingd --check                    # parse config, show sensors and current curve speed
sudo systemctl enable --now riingd
riingctl fan 1 80                 # manual override through riingd
riingctl fan 1 auto               # back to the curve
```

Options: `--config PATH` (default `/etc/riing/riingd.toml`), `--socket
PATH` (default `/run/riing/riingd.sock`), `--check` (parse the config,
read the sensors, print what riingd would do, exit; does not touch the
hubs).

riingd runs as the `riing` user, not root. After editing the config, run
`riingd --check`, then `sudo systemctl restart riingd`. An error in the
config file stops the service (see `journalctl -u riingd`). A sensor that
is not found (for example a typo in its name) exits differently: systemd
retries every 5 s, because at boot the sensor driver may simply not be
loaded yet. A crash is restarted the same way.

On SIGTERM/SIGINT (`systemctl stop`, shutdown, Ctrl-C), and when it
notices that the control loop or a hub worker thread crashed, riingd sets
its fans to `exit_speed` (default 100 %) before it exits. This only
reaches hubs whose worker is still running. SIGKILL or the OOM killer
skip it: the fans keep their last speed until systemd restarts riingd
5 s later and the curve takes over again.
Design: [docs/design/0005](docs/design/0005-riingd.md).

## Protocol notes

Verified on a G3 hub (`264a:1fa5`) with 3× Pure Plus 12 RGB:

| Command | Bytes | Reply |
| --- | --- | --- |
| Init | `fe 33` | `fe 33 fc ...` |
| Get fan | `33 51 <port>` | `33 51 <port> ff <speed%> <rpm_lo> <rpm_hi>` |
| Get firmware version | `33 50` | `33 50 <major> <minor> <patch>` (ours: 2.0.3) |
| Set fan speed | `32 51 <port> 01 <speed%>` | `32 51 fc ...` (no port echo) |
| Set lighting | `32 52 <port> <mode+speed> <G R B>...` | `32 52 fc ...` (no port echo) |
| Any command before init | | `33 fe ...` (not initialized) |

Reports are 64 bytes; on hidraw prefix a `0x00` report ID when writing.
Colors are G, R, B; at most 20 per packet. FULL mode (`19`) uses only the
first color. Init does not reset fan speed or lighting. Details:
[docs/design/0003](docs/design/0003-lighting-and-devices.md).

## Known limitations

- **Suspend / resume**: the hub resets on resume, but riingd only talks
  to it when a speed changes. Until then fans and lighting may stay on
  the hub's defaults (same as upstream #20). Workaround:
  `sudo systemctl restart riingd` after resume.
- riingd trusts the hub's acknowledgement and does not read speeds back
  to check them.
- No animated effects of our own (only the hub's built-in ones), no
  `riingd reload` (restart instead).
- x86_64 only in releases; other architectures build from source.

## Roadmap

1. [x] Project skeleton
2. [x] `hidraw` transport + hub discovery
3. [x] Protocol: init, get/set fan speed
4. [x] Device models (Riing Plus, Pure Plus) + lighting
5. [x] `riingctl` CLI
6. [x] `riingd` daemon + TOML config + fan curves
7. [x] udev rule, systemd unit, packaging

Next: suspend/resume and speed read-back (above), then devices that
contributors can test.

## Contributors

- izuku ([@djffkfl365](https://github.com/djffkfl365)): maintainer, design
  decisions, review, hardware testing
- Claude (Anthropic), through Claude Code: code and documentation. Every
  commit carries a `Co-Authored-By: Claude` line.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE). Upstream code is
Copyright (C) 2018 Max Chesterfield, GPL-2.0-or-later.
