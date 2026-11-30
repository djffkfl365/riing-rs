# 0005: riingd (step 6)

Status: **implemented** (step 6). Hardware-tested 2026-11-29.

## Goal

A small daemon that owns the hubs (design 0001): runs fan curves from
temperature sensors, applies a fixed lighting effect if configured,
survives a hub that is missing or unplugged, and answers `riingctl`
through a Unix socket.

Fixes upstream issues: #41 (CPU use: no Python, no psutil, sensors read
straight from sysfs, nothing runs between ticks), #49 (no crash without
a hub).

## Config

`/etc/riing/riingd.toml` (override with `--config PATH`; the socket path
with `--socket PATH`). `riingd --check` parses it, resolves the sensors,
prints what it understood and the speed each curve would set now, and
exits without touching the hubs.

```toml
interval = "2s"            # control loop tick (default 2 s)
exit_speed = 100           # % set on all riingd-owned fans at shutdown

[[hub]]
unit = 1                   # DIP switch; default 1
fans = "riingd"            # riingd (default) | none
lighting = "none"          # none (default) | riingd | external

  [[hub.port]]
  port = 1
  model = "pure-plus"      # see `riingctl models`
  fan = "curve:cpu"        # "fixed:60" | "curve:<name>" | "none" (default)
  light = { effect = "full", color = "39c5bb" }   # used if lighting = "riingd"

  [[hub.port]]
  port = "2-3"             # same settings for several ports
  model = "pure-plus"
  fan = "curve:cpu"

[curve.cpu]
sensors = ["coretemp:Package id 0"]  # hottest of these is used
points = [[35, 30], [50, 45], [65, 70], [80, 100]]   # [°C, %]
hysteresis = 3             # °C; default 3
fail_speed = 100           # % while no sensor can be read; default 100
```

Rules checked at load time. TOML syntax and type errors carry the line
number (from the toml crate); the checks below give a message that names
the hub, port or curve, without a line number:
ports 1–5 and not listed twice per hub, model names known, curve names
exist, points sorted by temperature with speeds 0–100, `light` only
allowed when `lighting = "riingd"`, effect valid for the model (color
count ≤ LED count).

`light` keys: `effect` = off | full | leds | flow | spectrum | ripple |
blink | pulse | wave, `color` / `colors`, `speed`. Same vocabulary as
`riingctl light`.

### Sensors

`chip` or `chip:label`, matched against `/sys/class/hwmon/*/name` and
`temp*_label` (hwmon numbers change between boots, names do not). All
matches count and the **hottest** wins, so two `nvme` chips are both
watched. No match at startup → riingd exits 1, not 2, so systemd tries
again every 5 s (at boot the driver may not be loaded yet; design 0006).
A typo in a sensor name looks the same, so run `riingd --check` after
editing. If *any* sensor of a curve
fails to read later → `fail_speed` for that curve and a warning (once,
not every tick). Following only the sensors that still work could mean
following a cool disk while the CPU sensor is gone.

### Curves

- Linear interpolation between points; below the first point → first
  speed, above the last → last speed.
- Hysteresis: speed goes up at once, but only goes down when the
  temperature has dropped `hysteresis` °C below the one that set the
  current speed. Stops fans from hunting around a point.
- A new speed is only sent when it differs from the last one sent.

## Architecture

No async runtime. Plain threads and channels; the work is a few small
messages per second.

```
          ┌──────────── control thread ─────────────┐
sensors → │ every tick: temps → curves → SetFan msgs │
          └──────────────────┬───────────────────────┘
                             │ mpsc
socket thread ──── requests ─┤
(riingctl)                   ▼
                     hub thread (one per hub)
                     owns Hub<HidrawDevice> + flock
                     state: wanted fan speeds, lighting
```

- **Hub thread** (one per configured hub): the only code that touches
  that hub (design 0001 section 2). Receives commands with a reply
  channel. Keeps the *wanted* state (speed per port, lighting) and
  re-applies it after reconnect.
- **Control thread**: wakes every `interval`, reads sensors, computes
  curves, sends `SetFan` to hub threads.
- **Socket thread**: `/run/riing/riingd.sock`, one request per line,
  JSON (see below). Each client gets its own short-lived thread, at most
  8 at once; more are told "riingd is busy".
- **Main thread**: waits for a signal or a crashed thread. SIGTERM/SIGINT
  → stop control loop, set riingd-owned fans to `exit_speed`, exit.
  Default 100 %: if riingd stops, nobody watches temperatures anymore, so
  the safe state is full speed. `exit_speed = "keep"` leaves them as they
  are. SIGKILL (or the OOM killer) cannot be caught: the fans keep their
  last speed until systemd restarts riingd 5 s later.

### Missing / unplugged hub

- Hub not present at start → hub thread waits, checks `find_hubs()` every
  5 s (a directory read; no udev library). Commands for it answer
  "hub 1 not connected".
- `Error::Disconnected` → drop the device, back to waiting. On reconnect:
  apply all wanted fan speeds and lighting again.
- `Busy` at start (another riingctl, or a second riingd) → retry every
  5 s with a warning, do not exit.

### Staying safe (from the step 6 review)

- **A crashed thread stops riingd.** If the control loop or a hub worker
  panics, the main thread notices, applies `exit_speed` on the hubs whose
  worker is still running (a crashed worker's hub keeps its last speed)
  and exits non-zero, so systemd restarts it. Running on with frozen
  fans is the worst outcome.
- **A wedged hub is reopened**: 3 failed operations in a row (timeouts,
  rejects) drop the device like a disconnect and open it again.
- **A hub reset without unplug** (re-init seen in `Hub::init_count`) makes
  the worker send all wanted speeds and lighting again.
- **No backlog**: the worker handles every queued message before it talks
  to the hub, so only the latest speed per port is sent.
- **Shutdown** opens the hub if it is not connected right now, so
  `exit_speed` is not skipped because a retry timer was pending.
- `interval` is limited to 100 ms – 30 s.
- Lighting sent through the socket is only kept and re-applied when
  `lighting = "riingd"`; otherwise it is applied once.
- The socket gives each client 10 s in total, handles each port once per
  request, and only removes an existing socket file (never a regular
  file at that path).

## Socket protocol

Line-delimited JSON, one request and one response per line, so
`socat` works for debugging and other tools (status bars) can read it.

```json
{"cmd":"status"}                                  // all hubs
{"cmd":"status","hub":1}
{"cmd":"fan","hub":1,"ports":[1,2],"speed":80}    // manual override
{"cmd":"fan","hub":1,"ports":[1,2],"speed":"auto"} // back to config
{"cmd":"light","hub":1,"ports":[1],"effect":{"effect":"full","color":"ff0000"}}
```

Responses: `{"ok":true,"hubs":[...]}` / `{"ok":true,"ports":[{"port":1,"error":null}...]}`
/ `{"ok":false,"error":"hub 1 not connected"}`.

Each hub in a status response also says who sets each fan riingd
controls: `"control":[{"port":1,"by":"curve","curve":"cpu"},
{"port":2,"by":"manual"}]` (`by` = curve | fixed | manual). riingctl
shows it after the rpm, so a forgotten override is visible:
`port 2   80%   1210 rpm  manual`.

- `fan` with a number overrides the curve for those ports until `auto`
  or a daemon restart. `riingctl fan 1 auto` sends `"auto"`.
- `fan` on a hub with `fans = "none"` is refused (design 0001: someone
  else owns fans).
- `light` is always accepted (explicit user action, like riingctl
  direct). If `lighting = "riingd"` it becomes the new wanted state until
  restart.
- Socket file mode 0660. Owner and group are `riing:riing`, because the
  systemd unit runs riingd as `User=riing`, `Group=riing` (design 0006).

### riingctl with riingd

riingctl connects to the socket first (design 0004). Connected → the
`Socket` backend sends `--hub` to riingd, no sysfs scan. Socket missing
or connection refused → direct access; then `Busy` is reported as
"riingd does not answer" only if the socket file exists. Permission
denied on the socket is an error with a hint, not a fallback.
New error case `Error::Daemon(String)` carries riingd's message.

## Dependencies added

`serde` (derive), `toml`, `serde_json`: config and socket format.
`signal-hook`: SIGTERM/SIGINT without unsafe code of our own. All widely
used, pure Rust.

## Testing

- Config, curves, sensor matching: unit tests with fixture files
  (fake `/sys/class/hwmon` in a temp dir, like discovery).
- Hub thread: run against `FakeHub`, including disconnect and reconnect
  (FakeHub gets a "unplugged" switch).
- Socket protocol: request/response parsing; one end-to-end test with a
  real Unix socket in a temp dir and a FakeHub behind it.
- Hardware: run riingd in the foreground with a test config, watch
  `riingctl status` through the socket, override and `auto`, stop with
  Ctrl-C and check `exit_speed`.

## Order of work

6a config + curves + sensors · 6b hub thread + control loop ·
6c socket + riingctl `Socket` backend · 6d signals, reconnect, exit speed.
Each part gets its own commits and tests.

## Not in this step

Animated custom effects (temperature colors, rotating patterns), a
`reload` command, OpenRGB SDK integration.
