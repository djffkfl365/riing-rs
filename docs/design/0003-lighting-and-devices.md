# 0003: Lighting and device models (step 4)

Status: **draft**.

## Scope

- Protocol: the lighting command `32 52`.
- Device models: which device sits on a port and how many LEDs it has.
- Hardware facts only a real fan can tell: color byte order, where LED 0
  is and which way the numbering goes, what FULL does with its colors,
  and whether init resets lighting or fan speed (0001 open questions 1, 2).

Effects that change over time (rainbow rotation, temperature colors) are
the daemon's job (step 6). This step only sends one frame.

## Lighting packet

```
32 52 <port> <mode + speed> <G R B> <G R B> ...   (zero-padded to 64)
```

| Mode | Byte | Colors | Speed added |
| --- | --- | --- | --- |
| Flow | `00` | none | yes |
| Spectrum | `04` | none | yes |
| Ripple | `08` | per LED | yes |
| Blink | `0c` | per LED | yes |
| Pulse | `10` | per LED | yes |
| Wave | `14` | per LED | yes |
| Per LED | `18` | per LED | **no** |
| Full | `19` | one color | **no** |

Speed: Extreme `00`, Fast `01`, Normal `02`, Slow `03`.

- Speed is only added to the modes that animate. `18 + 1` would be `19`,
  a different mode, so the API makes that impossible (speed is part of
  the effect variant, not a separate argument).
- **Color order is G, R, B**: upstream (`compass_to_rgb` returns g, r, b),
  OpenRGB (`SetChannelLEDs`) and TTController (`SetRgb`) all agree. To be
  confirmed on hardware (full red must look red).
- **At most 20 colors per packet** (64 − 4 header bytes = 60 = 20 × 3);
  OpenRGB also caps zones at 20. More → `Error::InvalidArgument`.
- Reply: `32 52 fc` on success (TTController checks it), like `32 51`
  no port echo. Same matching rule and same caveat as 0002.
- **Full** sends its one color repeated 20 times. If the hub only uses
  the first color that is harmless; if it reads every LED, all are lit.
  The hardware test checks which one it is.

### API

```rust
pub struct Rgb { pub r: u8, pub g: u8, pub b: u8 }   // users think RGB; GRB is wire-only
pub enum Speed { Extreme, Fast, Normal, Slow }
pub enum Effect {
    Flow(Speed), Spectrum(Speed),
    Ripple(Speed, Vec<Rgb>), Blink(Speed, Vec<Rgb>),
    Pulse(Speed, Vec<Rgb>), Wave(Speed, Vec<Rgb>),
    PerLed(Vec<Rgb>), Full(Rgb),
}
impl<T: Transport> Hub<T> {
    pub fn set_lighting(&mut self, port: Port, effect: &Effect) -> Result<()>;
}
```

Checks done before sending (`Error::InvalidArgument`): more than 20
colors; Ripple / Blink / Pulse / Wave with no color at all (hub behavior
unknown). Not checked: color count vs. the device's LED count; that is
the caller's job (`Model::led_count()`), the daemon will build effects
per model.

Animation frames (step 6) should use a `Hub` with fewer retries
(`with_retries(0)`): a lost frame is replaced by the next one anyway.

## Device models

The hub cannot tell what is connected to a port (no query for it; the
only hint is RPM > 0 for fans). So the model comes from the user's
config (step 6). This module only knows the facts per model:

| Model | LEDs | Fan | Source |
| --- | --- | --- | --- |
| Riing Plus 12/14/20 | 12 | yes | upstream, TTController |
| Pure Plus 12/14 | 9 | yes | TTController, Thermaltake spec, **our hardware** |
| Floe Riing RGB (pump) | 12 | no | upstream |
| Pacific PR22-D5, W4, V-GTX, Rad Plus, Lumi Plus | 12 | no | upstream, untested |
| Generic | 1–20, user given | user given | for anything else |

LED layout (filled in by the hardware test, Pure Plus only for now):
where LED 0 sits, seen from the front of the fan, and whether LED 1 is
clockwise or counter-clockwise from it. The daemon needs this for effects
that move around the ring.

## Hardware test (visible!)

The fans' lighting changes during the test. Each step waits for the
maintainer to look and type what they see; answers go to a log file.

1. **Full red** → looks red? (else the color order is not GRB)
2. **Per LED**: LED 0 red, LED 1 green, LED 2 blue, rest off → where is
   red (clock position, from the front), is green clockwise from it?
3. **Full with mixed colors** (red, then green, ...) as a raw packet →
   all red (hub uses the first color) or mixed (hub reads every LED)?
4. **Init and lighting** (0001 Q2): send `fe 33` → does the lighting
   change (back to the saved profile, or off)?
5. **Init and fan speed** (0001 Q1): set port 1 to 50 %, send `fe 33`,
   read port 1 → still 50 %? Then back to 60 %.
6. Leave the fans in Spectrum / Normal, or whatever step 4 restored.

`32 53` (save) is never sent, so a hub power cycle always brings back
the saved profile.
