# 0006: Packaging (step 7)

Status: **implemented** (step 7). Installed and tested on hardware 2026-11-30.

## Goal

`make install` puts everything in place so that:

- `riingctl` works without sudo for users in the `riing` group (the
  user sitting at the machine also gets the hub directly, but only while
  riingd is not running),
- `riingd` runs as a systemd service, not as root, restarts after a
  crash, and does not restart forever on a broken config,
- a socket left behind by an earlier riingd run as root (this happened
  while testing step 6 by hand) can no longer block the service.

Fixes upstream #44 (udev rule / permissions) and #52 (service file).
Upstream's unit used `DeviceAllow=char-usb_device` (pyusb), ran as root,
had `Restart=always` with no way out on a bad config, and was installed
under `/usr/share` where systemd never looks.

## Files

| Source | Installed to | What |
|---|---|---|
| `target/release/riingctl`, `riingd` | `$(BINDIR)` | binaries |
| `contrib/60-riing.rules` | `$(UDEVDIR)/rules.d/` | hidraw access |
| `contrib/riing.sysusers` | `$(SYSUSERSDIR)/riing.conf` | `riing` user + group |
| `contrib/riingd.service.in` | `$(UNITDIR)/riingd.service` | service (`@BINDIR@` filled in by `make install`, so a different `PREFIX` never ships a stale path) |
| `docs/riingd.example.toml` | `$(DOCDIR)/` | config example |

`PREFIX` defaults to `/usr/local`. udev, systemd and sysusers all read
`/usr/local/lib/...` as well as `/usr/lib/...`, so the default works
without touching `/etc`. Packagers use `PREFIX=/usr DESTDIR=...`.

`make install` only copies files. It never runs `systemd-sysusers`,
`udevadm` or `systemctl`, so it is safe inside a package build. It prints
the commands for a by-hand install instead.

`/etc/riing/riingd.toml` is never installed or overwritten: the config is
the admin's. Without it the service is skipped
(`ConditionPathExists`), not failed.

## udev rule

```
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="264a", ATTRS{idProduct}=="1fa[5-9a-f]|1fb[0-5]", GROUP="riing", MODE="0660", TAG+="uaccess"
```

- Same PID range as `discovery.rs` (units 1–17), nothing else from
  Thermaltake.
- `GROUP="riing"`: riingd's user, and people who want `riingctl` on a
  headless machine (`usermod -aG riing <user>`).
- `TAG+="uaccess"`: the logged-in desktop user also gets access (ACL),
  like OpenRGB's rules do. Access is still coordinated by `flock`
  (design 0001), so this does not let two programs collide. While riingd
  runs it holds the hub, so this only helps without riingd; talking to
  riingd needs the group (socket mode 0660). riingctl says so when the
  socket refuses it.

## systemd unit

```ini
[Unit]
Description=Fan curves and lighting for Thermaltake TT RGB Plus hubs
ConditionPathExists=/etc/riing/riingd.toml

[Service]
ExecStart=@BINDIR@/riingd
User=riing
Group=riing
RuntimeDirectory=riing        # /run/riing, owned by riing, removed on stop
RuntimeDirectoryMode=0755     # anyone may look; the socket itself is 0660
Restart=on-failure
RestartSec=5
RestartPreventExitStatus=2    # bad config: stop, don't loop
# + sandboxing, see the file
[Install]
WantedBy=multi-user.target
```

- **Not root.** The `riing` user gets the hub through the udev group and
  reads hwmon (world readable). Nothing else is needed.
- **Socket**: `RuntimeDirectory` makes `/run/riing` owned by `riing` and
  removes it when the service stops, so a stale socket from an earlier
  root run can't block anyone. The socket is mode 0660, group `riing`;
  the directory is 0755 so that someone outside the group gets a clear
  "permission denied" on the socket (with a hint) rather than on the
  directory.
- **Exit code 2** = error in the config file (unreadable, invalid, no
  hub). `RestartPreventExitStatus=2` turns those into a plain failed
  unit with the message in the journal. A sensor that is not found exits
  1 and is retried every 5 s: at boot its driver (k10temp, nct6775,
  nvme, amdgpu) may not be loaded yet, and giving up would leave the fans
  without a curve. The downside: a typo in a sensor name is retried
  forever too, so run `riingd --check` after editing. Crashes (exit 1,
  after `exit_speed`) are restarted too.
- **Sandboxing**: `DevicePolicy=closed` + `DeviceAllow=char-hidraw rw`
  (also hidraw devices plugged in later), `ProtectSystem=strict`,
  `ProtectHome`, `PrivateTmp`, `PrivateNetwork` (a socket file in /run
  still works), `RestrictAddressFamilies=AF_UNIX`, empty
  `CapabilityBoundingSet`, `NoNewPrivileges`, `SystemCallFilter=@system-service`,
  `MemoryDenyWriteExecute`, the usual `Protect*` set.
  `systemd-analyze security riingd` should rate it "OK" or better.
- No `ExecReload`: there is no reload yet; `systemctl restart riingd`.
  Restarting is safe: stop sets `exit_speed`, start sets the curves
  again within one tick.
- Shutdown: systemd sends SIGTERM, riingd sets `exit_speed` (default
  100 %). Fans run at full speed until power goes off, which is the
  safe state.

## By-hand install

```sh
make
sudo make install
sudo systemd-sysusers
sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=hidraw
sudo install -Dm644 /usr/local/share/doc/riing/riingd.example.toml /etc/riing/riingd.toml
sudoedit /etc/riing/riingd.toml && riingd --check
sudo systemctl daemon-reload && sudo systemctl enable --now riingd
```

`sudo systemctl disable --now riingd` first, then `make uninstall`
removes the installed files (not the config, not the user).

## Packages (0.1.1)

The release workflow also builds a `.deb` and an `.rpm` with
[nfpm](https://nfpm.goreleaser.com) from `contrib/nfpm.yaml`: the same
files as `make install`, under `/usr` instead of `/usr/local`
(`PREFIX=/usr`). The scripts in `contrib/pkg/`:

- **postinstall** (install and upgrade): `systemd-sysusers`, udev reload
  and trigger, `daemon-reload`, `try-restart riingd` (an upgrade restarts
  a running riingd with the new binary). It never enables riingd, and
  prints the next steps while `/etc/riing/riingd.toml` does not exist.
- **preremove** (removal only, not upgrade): `disable --now riingd`, so
  `exit_speed` is applied before the binary goes away.
- **postremove**: `daemon-reload`, udev reload. The `riing` user and
  `/etc/riing` are kept.

Depends on glibc ≥ 2.34 (built on ubuntu-22.04); the deb recommends
systemd. Tested in Debian stable and Fedora containers (install,
reinstall, remove) and on the test machine.

Do not mix with `make install`: units and rules in `/usr/local/lib`
win over the package's in `/usr/lib`. `sudo make uninstall` first.

## CI

GitHub Actions: `cargo fmt --check`, `cargo clippy -D warnings`,
`cargo test` on stable, and `cargo check` on the MSRV from `Cargo.toml`.
All tests run without hardware (FakeHub, temp-dir sysfs). Tests through
the kernel with `uhid` need root in CI; they are left for later.

## Hardware test (2026-11-30)

`make install` to `/usr/local` on Ubuntu (systemd 259), G3 hub with 3×
Pure Plus, `exit_speed = "keep"`:

- sysusers created `riing` (uid/gid 981); after the udev trigger
  `/dev/hidraw1` is `root:riing 0660`, the other hidraw device untouched.
- `riingd --check` as user `riing` reads the config and coretemp.
- Service starts as `riing`; `/run/riing` is `riing:riing 0755`, socket
  `0660`. Memory 1.6 MB.
- riingctl outside the group: "permission denied" with the group hint.
  In the group: status, `fan 1 80`, `fan 1 auto` all through riingd.
- SIGKILL: systemd restarted it after 5 s (`NRestarts=1`), hub
  reconnected, curve back.
- `systemctl stop`: speeds kept (keep), `/run/riing` removed, direct
  riingctl works right after.
- `systemd-analyze security riingd`: 0.7 SAFE.

## Not in this step

AUR, signed package repositories, `riingd reload`, suspend/resume
handling, uhid tests.
