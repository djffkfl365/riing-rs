# 0002: Protocol layer (step 3)

Status: **implemented** (step 3). Hardware-tested 2026-11-29.

## Scope

A `Hub` type on top of any [`Transport`] that knows the G3 hub commands:
init, firmware version, read fan status, set fan speed. Lighting packets
are in design 0003, the daemon's per-hub worker and socket in 0005.

Out of scope here, on purpose:

- `32 53` (save profile to the hub's flash). Never sent by riing; the
  daemon re-applies state instead. Writing flash on every change would
  wear it out and silently change what the hub does without riing.
- Fan mode `02` ("pwm" in upstream notes). Nobody has documented it.

## Sources

No vendor documentation exists. The protocol below is what three
independent implementations agree on, plus our own hardware tests:

| Source | What it adds |
| --- | --- |
| upstream `linux_thermaltake_riing` (Python, libusb) | command layout, modes, `32 51 <port> 01 <speed>` |
| OpenRGB `ThermaltakeRiingController` (C++, hidapi) | init and firmware packets, reads one reply per write |
| TTController (C#, Windows, `Plugin.RiingPlusController`) | **checks replies**: SET and init succeed when byte 2 is `fc`, firmware is bytes 2–4 |
| our hardware tests (2026-11-27/28/29) | `33 fe` before init, fan and firmware replies, **`32 51 fc` confirmed** (set each fan to its current 60 %) |

TTController indexes include the Windows report ID byte, so its
`bytes[3]` is our `reply[2]`.

## Commands

Byte offsets are in the 64-byte report (no report ID).

| Operation | Request | Reply we accept | Success / parse |
| --- | --- | --- | --- |
| init | `fe 33` | `fe 33 ..` | `reply[2] == fc` |
| firmware version | `33 50` | `33 50 ..` | `reply[2..5]` = major, minor, patch (ours: 2.0.3) |
| fan status | `33 51 <port>` | `33 51 <port> ..` | `[3]` unknown (always `ff` so far), `[4]` speed %, `[5..7]` RPM little-endian |
| set fan speed | `32 51 <port> 01 <speed%>` | `32 51 ..` | `reply[2] == fc` |
| *(any, before init)* | | `33 fe` | not initialized → see below |

Notes:

- The SET reply does **not** echo the port (`32 51 fc`), so two programs
  setting fan speeds at the same time cannot tell their replies apart.
  That is acceptable: per design 0001 only riingd sets fans, and inside
  riingd one I/O task sends one request at a time.
- A foreign reply to the *same* GET (OpenRGB also sends `33 50`) is
  indistinguishable from ours, but it comes from the same hub and carries
  the same data, so taking it is harmless.
- Any other `reply[2]` on a SET or init → `Error::Rejected`.
- Ports are 1–5. Speed is 0–100. Both are checked before anything is sent.

## Not initialized, retries

From design 0001, made concrete:

```
send(request):
    reinits = 0
    loop:
        reply = with_retries(transact(request, accept = header or 33 fe))
                                        # 1 try + 2 resends on timeout
        timeout after all tries -> Error::Timeout { request header }
        33 fe -> if reinits == 2: Error::NotInitialized
                 init()                 # itself 1 try + 2 resends
                 reinits += 1, send again
        otherwise -> return reply
```

- Re-sending is safe: every command above is idempotent (GETs, init, and
  set-speed-to-N).
- Up to **2** re-inits per command, not 1: a `33 fe` meant for another
  program can look like ours (0001 section 3), and one such race must not
  turn into an error. Still bounded, so a hub that keeps answering
  `33 fe` cannot loop us forever.
- Worst case with defaults: 15 timed-out transactions (~3.75 s at 250 ms),
  only for a hub that is gone or broken. The daemon's per-hub I/O task is
  blocked meanwhile; acceptable because there is nothing else useful to
  send to that hub.
- `Hub::new` does not send init (lazy init, design 0001 section 4).
- `Hub::init_count()` counts successful inits. Init turned out not to
  reset fan speed or lighting (design 0003), but a re-init still means
  the hub was reset somehow (power blip), so riingd's worker sends all
  wanted speeds and lighting again when the count goes up.

Known hole: because `32 51 fc` has no port, a SET reply that arrives very
late (after we gave up on it and drained) can be taken as the ack of the
next SET. riingd trusts the ack and does not read fan status back, so
such a SET stays wrong until the speed is sent again: when the wanted
speed for that port changes, or after a reconnect or re-init (the
worker then sends every wanted speed). Reading the speed back now and
then and resending on a mismatch would close the hole; not done yet.

## API sketch

```rust
pub struct Hub<T: Transport> { /* transport, timeout, retries */ }

impl<T: Transport> Hub<T> {
    pub fn new(transport: T) -> Self;
    pub fn init(&mut self) -> Result<()>;
    pub fn init_count(&self) -> u64;
    pub fn firmware_version(&mut self) -> Result<FirmwareVersion>;
    pub fn fan_status(&mut self, port: Port) -> Result<FanStatus>;
    pub fn set_fan_speed(&mut self, port: Port, percent: Percent) -> Result<()>;
}

pub struct Port(u8);      // 1..=5, Port::new(n) -> Option<Port>
pub struct Percent(u8);   // 0..=100
pub struct FanStatus { pub port: Port, pub speed: Percent, pub rpm: u16, pub unknown: u8 }
pub struct FirmwareVersion { pub major: u8, pub minor: u8, pub patch: u8 }
```

New errors: `Rejected { request, status }`, `NotInitialized`,
`BadReply { request, reason }` (e.g. speed > 100 in a reply), and
`Timeout` gains the request header so logs say *which* request timed out.
`Error::is_transient()` separates "try again" from "reopen the device".

## Verifying without hardware

1. **Fake hub** (`riing::sim`, test-only): a `Transport` that
   behaves like the hub as documented above: answers `33 fe` until
   `fe 33`, remembers set speeds, reports RPM. Options inject OpenRGB
   noise (foreign replies), dropped replies (timeouts) and a hub that
   "reboots" (back to uninitialized). All `Hub` logic is tested against it.
2. **uhid (not done yet):** Linux `/dev/uhid` lets a userspace program
   create a real HID device. A uhid-backed fake hub appears as a real
   `/dev/hidrawN` with VID 264a / PID 1fa5, so discovery, hidraw, flock
   and the CLI can be tested end to end in CI. Needs root (or a CI VM).
3. **What needed the real hub** (all answered 2026-11-29): init resets
   neither speeds nor lighting, LED order (design 0003), and the `fc` SET
   reply, first only claimed by TTController.

## Hardware test for this step

Only safe commands: GETs, init (already sent many times), and
**set fan speed to the value it already has** (60 % on our fans), so
nothing visibly changes. That confirms the `32 51 fc` reply without
risking anything.
