# Changelog

## Unreleased

- CONTRIBUTING.md, issue forms (device support, bug) and a PR template
  with a hardware test checklist.
- README: known limitations, which hardware is tested.

## [0.1.1] - 2026-11-30

### Added

- `.deb` (Debian, Ubuntu) and `.rpm` (tested on Fedora) packages on
  the release page. They install to `/usr`, create the `riing` user,
  apply the udev rule and reload systemd. riingd is not enabled until
  you write `/etc/riing/riingd.toml` and enable it.

```
sudo apt install ./riing_0.1.1_amd64.deb      # Debian, Ubuntu
sudo dnf install ./riing-0.1.1-1.x86_64.rpm   # Fedora
```

### Changed

- Release binaries are stripped (smaller).

## [0.1.0] - 2026-11-30

First release. A Rust rewrite of
[linux_thermaltake_riing](https://github.com/chestm007/linux_thermaltake_riing),
tested on a TT RGB Plus G3 hub (`264a:1fa5`) with 3× Pure Plus 12 RGB.

### riingctl

- `status`: firmware, speed and RPM per port; with riingd also who sets
  each fan (curve, fixed, manual).
- `fan PORTS 0-100|auto` and `light PORTS off|full|leds|flow|spectrum|ripple|blink|pulse|wave`.
- Goes through riingd when it runs, opens the hub directly otherwise.

### riingd

- Fan curves from hwmon sensors (hottest of several), with hysteresis
  and a `fail_speed` while a sensor can't be read.
- Optional fixed lighting per port, or leaves lighting to OpenRGB.
- Survives a missing or unplugged hub; reconnects and re-applies.
- `exit_speed` on stop (default 100 %, or `keep`).
- Unix socket for riingctl, one thread per client.

### Packaging

- udev rule (group `riing`), sysusers file, sandboxed systemd unit
  running as user `riing`, `make install`.

### Fixed from upstream

- #41 CPU use (no Python, sensors read straight from sysfs).
- #44, #52 permissions and service file.
- #49 crash without a hub.
- #58 Pure Plus fans.

### Install from the release archive

```
tar xf riing-0.1.0-x86_64-linux-gnu.tar.gz
cd riing-0.1.0-x86_64-linux-gnu
sudo make install
```

Then follow "Install" and "Daemon" in the README. Needs x86_64 Linux
with glibc 2.34 or newer and systemd.
