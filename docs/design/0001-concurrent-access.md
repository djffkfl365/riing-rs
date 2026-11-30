# 0001: Concurrent access to the hub

Status: **implemented** in steps 2-7: reply matching and the `flock` in
step 2, lazy init in step 3 (design 0002), riingctl's access order in
step 5 (0004), the daemon and its socket in step 6 (0005), the socket
group in step 7 (0006). Open question 3 is still open.

## Problem

Several programs may talk to the same TT RGB Plus hub at the same time:

- `riingd` (our daemon): fan curves, maybe lighting
- `riingctl` (our CLI): one-shot status / commands
- **OpenRGB**: many users already use it for lighting on the same hub

The hub has one HID interface and a simple request/reply protocol. Without
a design, replies get mixed up and two programs fight over the same LEDs or fans.

## Facts this design relies on

1. **hidraw fans out input reports.** Every open file handle on
   `/dev/hidrawN` gets its own copy of every input report (reply). One
   program cannot "steal" another's reply, but every program also sees
   replies to requests it did not send.
2. **Writes are atomic per report.** One `write()` of 65 bytes is one
   64-byte output report. Two writers cannot produce a corrupted packet,
   only interleaved packets.
3. **No exclusive open.** hidraw has no grab (unlike evdev's `EVIOCGRAB`).
   `flock()` works on the device node, but it is advisory: only programs
   that ask for the lock respect it.
4. **Replies echo the request header**, with one exception. `33 51 <port>`
   comes back as `33 51 <port> ...`, `fe 33` as `fe 33 fc`, so replies can
   be matched to requests. But *any* request sent before init is answered
   with `33 fe` ("not initialized"), which does not echo anything.
5. **OpenRGB's behavior** (`Controllers/ThermaltakeRiingController`, checked
   2026-11):
   - opens the hub via hidapi (hidraw backend), keeps it open
   - sends `fe 33` (init) at startup, `33 50` (firmware version)
   - only sends lighting (`32 52 <port> ...`), **never fan speed**
   - after each write, reads one reply with a 100 ms timeout and ignores
     its content
   - takes no lock

## Design

### 1. Ownership per function, not per device

Each hub has two functions, and each is owned by exactly one program:

| Function | Commands | Owner options |
| --- | --- | --- |
| `fans` | `32 51`, `33 51` | `riingd` (default), `none` |
| `lighting` | `32 52` | `riingd`, `external` (e.g. OpenRGB), `none` |

```toml
[[hub]]
unit = 1
fans = "riingd"
lighting = "external"   # OpenRGB handles LEDs, riingd never sends 32 52
```

Defaults: `fans = "riingd"`, `lighting = "none"`. Installing riing must
not overwrite lighting the user already set up (hub profile or OpenRGB);
riingd only drives LEDs when the config says `lighting = "riingd"`.

With `lighting = "external"`, riingd only ever sends fan commands and
init. This is the main OpenRGB-compatible setup: OpenRGB never touches
fans, riingd never touches LEDs, so nothing fights.

Reading fan RPM (`33 51`) is always allowed, even when `fans = "none"`.

### 2. One writer inside riing: the daemon owns the hub

- `riingd` opens each hub once and runs **one I/O task per hub**. All
  requests go through that task's queue, so riing never has two of its
  own requests in flight on one hub.
- `riingd` holds `flock(LOCK_EX)` on the hidraw fd for its whole lifetime.
- `riingd` listens on a Unix socket, `/run/riing/riingd.sock`
  (systemd `RuntimeDirectory=riing`), group-writable by the same group
  that the udev rule gives hidraw access to.

`riingctl`:

1. If the socket exists and answers → send the request to the daemon.
2. Else try `flock(LOCK_EX | LOCK_NB)` on the hidraw node →
   talk to the hub directly.
3. Lock held but socket dead → clear error ("riingd is running but not
   responding"), no silent fallback.

### 3. Robust request/reply matching

Because of fact 1, every reader must expect foreign replies:

1. Before a request, drain everything already queued on our fd.
2. Write the request.
3. Read replies until one matches the request header
   (`[cmd, sub]`, plus `port` for per-port commands) **or is `33 fe`**,
   or until a timeout (default 250 ms). Non-matching replies are skipped
   silently (nothing is logged). Reports already queued at the deadline are still
   checked, so a burst of OpenRGB replies cannot hide ours.
4. Timeout → retry up to 2 times, then return an error for that request
   (the daemon keeps running).

Accepting `33 fe` has a cost: if another program's request hits an
uninitialized hub at the same moment, its `33 fe` can look like ours. The
result is one unnecessary re-init (section 4), which is harmless.

A `write()` itself can block until the USB transfer finishes; usbhid gives
up after about 5 s. The 250 ms timeout only covers waiting for the reply.

### 4. Init only when needed

- Do **not** send `fe 33` on every start by default.
- First request goes out as-is. If the reply is `33 fe` ("not
  initialized"; accepted by the matching in section 3), send `fe 33`,
  check for `fe 33 fc`, and retry the request once.
- This avoids resetting state that OpenRGB (or the hub's saved profile)
  has set, *if* init turns out to reset anything (see open questions).

### 5. Missing or disappearing hub

- No hub at startup → log a warning and look for it again every 5 s
  (`find_hubs()`, a sysfs directory read; no udev library), do not crash
  (upstream #49).
- Hub unplugged → the kernel keeps our fd, but `read()` fails with `EIO`,
  `write()` with `ENODEV` and `poll()` reports `POLLERR | POLLHUP`
  (`drivers/hid/hidraw.c`). The transport maps all of these to one
  `Disconnected` error → drop the hub, look for it every 5 s the same
  way, re-apply the wanted fan speeds and lighting when it is back.

## Not doing (for now)

- Making riingd an OpenRGB SDK client, or exposing an OpenRGB-compatible
  server. Possible later, but ownership split already covers the common case.
- Locking against OpenRGB. It does not take locks and we cannot change that.

## Open questions (need hardware tests)

1. ~~Does `fe 33` reset fan speeds?~~ No (2026-11-29, design 0003).
2. ~~Does `fe 33` reset lighting to off / default?~~ No (2026-11-29, design 0003).
   So lazy init is a safety margin, not a necessity; it stays because it
   costs nothing.
3. Does the hub answer correctly when two handles send requests within a
   few ms of each other (riingd + OpenRGB at the same time)? **Still
   open**: not tested on hardware with OpenRGB. The code handles it as
   far as it can (foreign replies skipped, foreign `33 fe` costs at most
   two re-inits, design 0002); this is tested only against the fake hub.
4. ~~What does `33 50` (firmware version) return?~~ `33 50 02 00 03` on unit 1 (2026-11-27).
