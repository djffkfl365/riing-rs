# 0004: riingctl (step 5)

Status: **implemented** (step 5). Hardware-tested 2026-11-29.

## Goal

A one-shot CLI for status and manual control. When `riingctl status`
works on real hardware the repository goes public.

## Commands

```
riingctl [--hub UNIT] status
riingctl [--hub UNIT] fan  <PORTS> <PERCENT>
riingctl [--hub UNIT] light <PORTS> off
riingctl [--hub UNIT] light <PORTS> full <COLOR>
riingctl [--hub UNIT] light <PORTS> leds <COLOR>[,<COLOR>...]
riingctl [--hub UNIT] light <PORTS> flow|spectrum [SPEED]
riingctl [--hub UNIT] light <PORTS> ripple|blink|pulse|wave <SPEED> <COLOR>[,...]
riingctl models
```

- `PORTS`: `1`, `1,3`, `1-3` or `all`.
- `COLOR`: `rrggbb` / `#rrggbb`. `SPEED`: extreme, fast, normal, slow.
- `--hub UNIT`: DIP switch unit. Default: the only hub; with several hubs
  `status` shows all of them, and other commands need `--hub`.
- `models` lists device model names and LED counts (for the config in
  step 6).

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
profile comes back after a power cycle, and riingd (step 6) re-applies
its state when it runs.

## Access (design 0001)

1. riingd socket answers → send the request to riingd. *(step 6; until
   then this step is skipped.)*
2. Else open the hub with `open_exclusive` and talk to it directly.
3. `Busy` → error: "hub 1 is in use by riingd or another riingctl".
   With step 6: socket missing but lock held → "riingd is running but not
   responding".

Multi-port commands (`fan 1-3 50`) try every port and print each port
that failed; exit code 1 if any did. `status` with several hubs prints
every hub it can reach and reports the others.

Arguments clap cannot check (e.g. 21 colors) are checked before the hub
is opened and also exit with 2.

For step 6: the socket backend needs its own error case (e.g.
`Error::Daemon(String)` for an error reported by riingd), and with riingd
running the CLI should send `--hub` to riingd instead of scanning sysfs.

So the CLI code talks to a small trait (`Backend`: status, set fan, set
lighting), with a direct implementation now and a socket implementation
in step 6. Commands do not know which one they use.

`light` while OpenRGB owns lighting: allowed. A CLI call is an explicit
user action; OpenRGB will overwrite it on its next update anyway.

## Errors and exit codes

| Exit | When |
| --- | --- |
| 0 | ok |
| 1 | runtime error (no hub, busy, timeout, rejected, disconnected) |
| 2 | usage error (bad arguments) |

Permission denied on the hidraw node gets a hint: run with sudo, or
install the udev rule (step 7).

Messages print the whole error chain on one line:
`error: cannot open /dev/hidraw1: Permission denied (os error 13)`.

## Argument parsing

`clap` (derive). It is the de facto standard, gives correct `--help`,
usage errors with exit code 2, and shell completions later, for one
well-maintained dependency. Hand-rolled parsing is what upstream did,
and it is the part users touch most.

## Not in this step

- `--json` output (easy to add on top of the same status struct).
- Config file, fan curves, animated effects: riingd (step 6).
