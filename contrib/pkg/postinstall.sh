#!/bin/sh
# After install or upgrade (deb: "configure"; rpm: 1 = install, 2 = upgrade).
# Never enables riingd: that is the admin's call, after writing the config.

if command -v systemd-sysusers >/dev/null 2>&1; then
    systemd-sysusers /usr/lib/sysusers.d/riing.conf || true
fi
if command -v udevadm >/dev/null 2>&1; then
    udevadm control --reload || true
    udevadm trigger --subsystem-match=hidraw --action=change || true
fi
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload || true
    # Upgrade: a running riingd picks up the new binary.
    systemctl try-restart riingd.service || true
fi

if [ ! -e /etc/riing/riingd.toml ]; then
    cat <<'MSG'
riing: to run the fan daemon,
  sudo install -Dm644 /usr/share/doc/riing/riingd.example.toml /etc/riing/riingd.toml
  sudoedit /etc/riing/riingd.toml && riingd --check
  sudo systemctl enable --now riingd
Use riingctl without sudo: sudo usermod -aG riing $USER (then log in again).
MSG
fi
exit 0
