# 0004: riingctl (step 5)

Status: **implemented** (step 5). Hardware-tested 2026-11-29.

## Goal

A one-shot CLI for status and manual control. When `riingctl status`
works on real hardware the repository goes public.

## Commands

```
riingctl [OPTIONS] status
riingctl [OPTIONS] fan  <PORTS> <PERCENT>
riingctl [OPTIONS] fan  <PORTS> auto
riingctl [OPTIONS] light <PORTS> off
riingctl [OPTIONS] light <PORTS> full <COLOR>
riingctl [OPTIONS] light <PORTS> leds <COLOR>[,<COLOR>...]
riingctl [OPTIONS] light <PORTS> flow|spectrum [SPEED]
riingctl [OPTIONS] light <PORTS> ripple|blink|pulse|wave <SPEED> <COLOR>[,...]
riingctl models

OPTIONS: --hub UNIT, --socket PATH (both also allowed after the subcommand)
```

- `PORTS`: `1`, `1,3`, `1-3` or `all`.
- `COLOR`: `rrggbb` / `#rrggbb`. `SPEED`: extreme, fast, normal, slow.
- `--hub UNIT`: DIP switch unit. Default: the only hub; with several hubs
  `status` shows all of them, and other commands need `--hub`.
- `--socket PATH`: riingd's socket, default `/run/riing/riingd.sock`.
- `fan <PORTS> auto` hands the ports back to riingd's config (curve or
  fixed speed). Only works through riingd; without it riingctl says so.
- `models` lists device model names and LED counts (for riingd's
  config).

`status` output:

```
hub 1  /dev/hidraw1  firmware 2.0.3
  port 1   60%  1051 rpm
  port 2   60%  1043 rpm
  port 3   60%  1033 rpm
  port 4   60%     0 rpm  (no fan?)
  port 5   60%     0 rpm  (no fan?)
```

"no fan?" is a guess from 0 RPM at a speed above 0 %; the hub cannot tell
(design 0003).

Nothing is saved to the hub (`32 53` is never sent): the hub's own
profile comes back after a power cycle, and riingd re-applies its state
when it runs.

## Access (design 0001)

1. Connect to riingd's socket. If that works, send the request to riingd
   (the `Socket` backend; `--hub` goes to riingd, no sysfs scan). If the
   socket refuses us for permissions, stop with an error and a hint to
   join the `riing` group; no fallback.
2. Socket file missing or nobody listening → find the hub in sysfs, open
   it with `open_exclusive` and talk to it directly.
3. `Busy` (lock held): if the socket file exists → "hub 1 (...) is
   locked, and riingd does not answer on <socket>"; otherwise → "hub 1
   (...) is in use by another riingctl or riingd".

Multi-port commands (`fan 1-3 50`) try every port and print each port
that failed; exit code 1 if any did. `status` with several hubs prints
every hub it can reach and reports the others.

Arguments clap cannot check (e.g. 21 colors) are checked before the hub
is opened and also exit with 2.

The CLI code talks to a small trait (`Backend`: status, set fan, set
lighting) with two implementations, `Direct` and `Socket`. Errors
reported by riingd come back as `Error::Daemon(String)`.

`light` while OpenRGB owns lighting: allowed. A CLI call is an explicit
user action; OpenRGB will overwrite it on its next update anyway.

## Errors and exit codes

| Exit | When |
| --- | --- |
| 0 | ok |
| 1 | runtime error (no hub, busy, timeout, rejected, disconnected) |
| 2 | usage error (bad arguments) |

Permission denied on the hidraw node gets a hint: run with sudo, or
install the udev rule (design 0006).

Messages print the whole error chain on one line:
`error: cannot open /dev/hidraw1: Permission denied (os error 13)`.

## Argument parsing

`clap` (derive). It is the de facto standard, gives correct `--help`,
usage errors with exit code 2, and shell completions later, for one
well-maintained dependency. Hand-rolled parsing is what upstream did,
and it is the part users touch most.

## Not in this step

- `--json` output (easy to add on top of the same status struct).
- Config file and fan curves: those are riingd's (design 0005).
