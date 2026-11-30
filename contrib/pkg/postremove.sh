#!/bin/sh
# After removal or upgrade. The riing user, its group and /etc/riing are
# kept, like most packages do.
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload || true
fi
if command -v udevadm >/dev/null 2>&1; then
    udevadm control --reload || true
fi
exit 0
