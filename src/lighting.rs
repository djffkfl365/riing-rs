// SPDX-License-Identifier: GPL-3.0-or-later

//! Lighting effects and their wire encoding (docs/design/0003).

use std::fmt;
use std::str::FromStr;

use crate::error::{Error, Result};

/// Most colors one `32 52` packet can carry: 64 − 4 header bytes = 20 × 3.
pub const MAX_LEDS: usize = 20;

/// A color as people think of it. The hub wants G, R, B; that order only
/// exists in [`Effect::encode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const OFF: Rgb = Rgb::new(0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// Parses `rrggbb` or `#rrggbb` (hex).
impl FromStr for Rgb {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let hex = s.strip_prefix('#').unwrap_or(s);
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidArgument("color must be rrggbb hex"));
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).expect("checked hex");
        Ok(Rgb::new(byte(0), byte(2), byte(4)))
    }
}

// Mode bytes, from linux_thermaltake_riing's protocol notes (credited there to
// devcompl/riingplusapi); OpenRGB and TTController use the same values.
const FLOW: u8 = 0x00;
const SPECTRUM: u8 = 0x04;
const RIPPLE: u8 = 0x08;
const BLINK: u8 = 0x0c;
const PULSE: u8 = 0x10;
const WAVE: u8 = 0x14;
const PER_LED: u8 = 0x18;
const FULL: u8 = 0x19;

/// Animation speed of the hub's built-in effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Speed {
    Extreme,
    Fast,
    Normal,
    Slow,
}

impl FromStr for Speed {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "extreme" => Ok(Speed::Extreme),
            "fast" => Ok(Speed::Fast),
            "normal" => Ok(Speed::Normal),
            "slow" => Ok(Speed::Slow),
            _ => Err(Error::InvalidArgument(
                "speed must be extreme, fast, normal or slow",
            )),
        }
    }
}

impl Speed {
    fn byte(self) -> u8 {
        match self {
            Speed::Extreme => 0x00,
            Speed::Fast => 0x01,
            Speed::Normal => 0x02,
            Speed::Slow => 0x03,
        }
    }
}

/// What one port's LEDs should do.
///
/// Color lists are not checked against the device's LED count here; extra
/// colors are ignored by the device and missing ones leave LEDs in an
/// unknown state. Build them with [`crate::device::Model::led_count`].
///
/// Speed is part of the variant on purpose: the mode byte is
/// `mode + speed`, and adding a speed to PerLed (`18`) would turn it
/// into Full (`19`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Flow(Speed),
    Spectrum(Speed),
    /// Ripple, Blink, Pulse and Wave take a color per LED, like PerLed
    /// (OpenRGB treats them the same way). A shorter list is repeated
    /// over all [`MAX_LEDS`]: one color lights the whole ring, two
    /// alternate. Sending only what was given left every other LED dark
    /// (hardware test, 2026-11-30).
    Ripple(Speed, Vec<Rgb>),
    Blink(Speed, Vec<Rgb>),
    Pulse(Speed, Vec<Rgb>),
    Wave(Speed, Vec<Rgb>),
    PerLed(Vec<Rgb>),
    /// One color on every LED. The hub only reads the first color in this
    /// mode (hardware test, 2026-11-29); we still send it [`MAX_LEDS`]
    /// times so other hub firmware that reads every LED shows it too.
    Full(Rgb),
}

impl Effect {
    /// The mode byte and the color bytes (G, R, B per LED) of this effect.
    pub fn encode(&self) -> Result<(u8, Vec<u8>)> {
        let (mode, colors): (u8, &[Rgb]) = match self {
            Effect::Flow(s) => (FLOW + s.byte(), &[]),
            Effect::Spectrum(s) => (SPECTRUM + s.byte(), &[]),
            Effect::Ripple(s, c) => (RIPPLE + s.byte(), c),
            Effect::Blink(s, c) => (BLINK + s.byte(), c),
            Effect::Pulse(s, c) => (PULSE + s.byte(), c),
            Effect::Wave(s, c) => (WAVE + s.byte(), c),
            Effect::PerLed(c) => (PER_LED, c),
            Effect::Full(c) => return Ok((FULL, grb(&[*c; MAX_LEDS]))),
        };
        let animated_with_colors = matches!(
            self,
            Effect::Ripple(..) | Effect::Blink(..) | Effect::Pulse(..) | Effect::Wave(..)
        );
        if animated_with_colors && colors.is_empty() {
            // What the hub does with no colors here is unknown.
            return Err(Error::InvalidArgument(
                "this effect needs at least one color",
            ));
        }
        if colors.len() > MAX_LEDS {
            return Err(Error::InvalidArgument("more than 20 LEDs in one effect"));
        }
        if animated_with_colors {
            let filled: Vec<Rgb> = colors.iter().copied().cycle().take(MAX_LEDS).collect();
            return Ok((mode, grb(&filled)));
        }
        Ok((mode, grb(colors)))
    }
}

fn grb(colors: &[Rgb]) -> Vec<u8> {
    colors.iter().flat_map(|c| [c.g, c.r, c.b]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgb = Rgb::new(0xff, 0, 0);
    const GREEN: Rgb = Rgb::new(0, 0xff, 0);

    #[test]
    fn colors_go_out_as_grb() {
        let (mode, bytes) = Effect::PerLed(vec![RED, GREEN, Rgb::new(1, 2, 3)])
            .encode()
            .unwrap();
        assert_eq!(mode, 0x18);
        assert_eq!(bytes, [0x00, 0xff, 0x00, 0xff, 0x00, 0x00, 2, 1, 3]);
    }

    #[test]
    fn speed_is_added_to_animated_modes_only() {
        assert_eq!(Effect::Flow(Speed::Slow).encode().unwrap(), (0x03, vec![]));
        assert_eq!(Effect::Spectrum(Speed::Normal).encode().unwrap().0, 0x06);
        assert_eq!(
            Effect::Ripple(Speed::Fast, vec![RED]).encode().unwrap().0,
            0x09
        );
        assert_eq!(
            Effect::Blink(Speed::Extreme, vec![RED]).encode().unwrap().0,
            0x0c
        );
        assert_eq!(
            Effect::Pulse(Speed::Slow, vec![RED]).encode().unwrap().0,
            0x13
        );
        assert_eq!(
            Effect::Wave(Speed::Normal, vec![RED]).encode().unwrap().0,
            0x16
        );
        assert_eq!(Effect::PerLed(vec![]).encode().unwrap().0, 0x18);
        assert_eq!(Effect::Full(RED).encode().unwrap().0, 0x19);
    }

    #[test]
    fn full_repeats_its_color_for_every_possible_led() {
        let (_, bytes) = Effect::Full(RED).encode().unwrap();
        assert_eq!(bytes.len(), MAX_LEDS * 3);
        assert!(bytes.chunks(3).all(|c| c == [0x00, 0xff, 0x00]));
    }

    #[test]
    fn too_many_leds_is_rejected() {
        assert!(Effect::PerLed(vec![RED; MAX_LEDS]).encode().is_ok());
        let err = Effect::PerLed(vec![RED; MAX_LEDS + 1])
            .encode()
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
    }

    #[test]
    fn animated_color_effects_need_a_color() {
        assert!(Effect::Pulse(Speed::Normal, vec![]).encode().is_err());
        assert!(Effect::PerLed(vec![]).encode().is_ok());
    }

    #[test]
    fn animated_colors_repeat_over_every_led() {
        let (_, bytes) = Effect::Pulse(Speed::Normal, vec![RED]).encode().unwrap();
        assert_eq!(bytes.len(), MAX_LEDS * 3);
        assert!(bytes.chunks(3).all(|c| c == [0x00, 0xff, 0x00]));

        let (_, bytes) = Effect::Wave(Speed::Normal, vec![RED, GREEN])
            .encode()
            .unwrap();
        assert_eq!(
            &bytes[..9],
            &[0x00, 0xff, 0x00, 0xff, 0x00, 0x00, 0x00, 0xff, 0x00]
        );
        assert_eq!(bytes.len(), MAX_LEDS * 3);

        // PerLed stays exactly as given.
        let (_, bytes) = Effect::PerLed(vec![RED]).encode().unwrap();
        assert_eq!(bytes.len(), 3);
    }

    #[test]
    fn parses_speeds() {
        assert_eq!("slow".parse::<Speed>().unwrap(), Speed::Slow);
        assert!("Slow".parse::<Speed>().is_err());
    }

    #[test]
    fn parses_hex_colors() {
        assert_eq!("ff8000".parse::<Rgb>().unwrap(), Rgb::new(0xff, 0x80, 0));
        assert_eq!("#00FFaa".parse::<Rgb>().unwrap(), Rgb::new(0, 0xff, 0xaa));
        assert!("fff".parse::<Rgb>().is_err());
        assert!("gg0000".parse::<Rgb>().is_err());
        assert!("+f0000".parse::<Rgb>().is_err());
        assert_eq!(Rgb::new(0x12, 0xab, 0).to_string(), "12ab00");
    }
}
