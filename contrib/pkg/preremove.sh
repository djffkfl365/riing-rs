#!/bin/sh
# Before removal (deb: "remove"; rpm: 0). Not on upgrade (deb: "upgrade";
# rpm: 1): then postinstall restarts riingd with the new binary.
case "$1" in
    remove | 0)
        if [ -d /run/systemd/system ]; then
            # Stopping applies riingd's exit_speed.
            systemctl disable --now riingd.service >/dev/null 2>&1 || true
        fi
        ;;
esac
exit 0
