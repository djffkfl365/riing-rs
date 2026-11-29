// SPDX-License-Identifier: GPL-3.0-or-later

//! What can be plugged into a hub port (docs/design/0003).
//!
//! The hub cannot report what is connected, so the model always comes from
//! the user's config. This module only holds the facts per model.

use std::fmt;
use std::str::FromStr;

use crate::error::{Error, Result};
use crate::lighting::MAX_LEDS;

/// Where the LEDs sit on a round device, seen from the front (the side
/// with the logo in the middle). Effects that move around the ring need it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingLayout {
    /// Clock position of LED 0 (12 = top).
    pub first_led_oclock: u8,
    /// LED 1 comes after LED 0 in clockwise direction.
    pub clockwise: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Model {
    /// Riing Plus 12/14/20 fan.
    RiingPlus,
    /// Pure Plus 12/14 fan.
    PurePlus,
    /// Floe Riing RGB AIO pump head.
    FloeRiingRgb,
    /// Pacific PR22-D5 Plus reservoir.
    PacificPr22D5,
    /// Pacific W4 Plus CPU water block.
    PacificW4,
    /// Pacific V-GTX 1080Ti Plus GPU water block.
    PacificVGtx,
    /// Pacific Rad Plus LED panel.
    PacificRadPlus,
    /// Lumi Plus LED strip.
    LumiPlus,
    /// Anything else: LED count (1 to 20) and whether it is a fan.
    Generic { leds: u8, fan: bool },
}

/// Config names, in the order `riingctl` lists them.
const NAMED: [(&str, Model); 8] = [
    ("riing-plus", Model::RiingPlus),
    ("pure-plus", Model::PurePlus),
    ("floe-riing-rgb", Model::FloeRiingRgb),
    ("pacific-pr22-d5", Model::PacificPr22D5),
    ("pacific-w4", Model::PacificW4),
    ("pacific-v-gtx", Model::PacificVGtx),
    ("pacific-rad-plus", Model::PacificRadPlus),
    ("lumi-plus", Model::LumiPlus),
];

impl Model {
    pub fn generic(leds: u8, fan: bool) -> Option<Self> {
        (1..=MAX_LEDS as u8)
            .contains(&leds)
            .then_some(Model::Generic { leds, fan })
    }

    pub fn led_count(self) -> usize {
        match self {
            Model::PurePlus => 9,
            Model::Generic { leds, .. } => usize::from(leds),
            _ => 12,
        }
    }

    pub fn has_fan(self) -> bool {
        match self {
            Model::RiingPlus | Model::PurePlus => true,
            Model::Generic { fan, .. } => fan,
            _ => false,
        }
    }

    /// LED positions, where known. Only measured on a Pure Plus 12 so far
    /// (2026-11-29: LED 0 at 2 o'clock, numbered clockwise).
    pub fn ring_layout(self) -> Option<RingLayout> {
        match self {
            Model::PurePlus => Some(RingLayout {
                first_led_oclock: 2,
                clockwise: true,
            }),
            _ => None,
        }
    }

    /// Checked on real hardware by this project (not just taken from
    /// other implementations).
    pub fn verified(self) -> bool {
        matches!(self, Model::PurePlus)
    }

    pub fn all_named() -> impl Iterator<Item = (&'static str, Model)> {
        NAMED.into_iter()
    }
}

impl fmt::Display for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Model::Generic { leds, fan: true } => write!(f, "generic-fan:{leds}"),
            Model::Generic { leds, fan: false } => write!(f, "generic:{leds}"),
            named => {
                let (name, _) = NAMED
                    .iter()
                    .find(|(_, m)| m == named)
                    .expect("every named model is in NAMED");
                f.write_str(name)
            }
        }
    }
}

/// Parses the names from [`Model::all_named`], plus `generic:<leds>` and
/// `generic-fan:<leds>`.
impl FromStr for Model {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        if let Some((_, m)) = NAMED.iter().find(|(name, _)| *name == s) {
            return Ok(*m);
        }
        let (fan, leds) = if let Some(n) = s.strip_prefix("generic-fan:") {
            (true, n)
        } else if let Some(n) = s.strip_prefix("generic:") {
            (false, n)
        } else {
            return Err(Error::InvalidArgument("unknown device model"));
        };
        leds.parse()
            .ok()
            .and_then(|n| Model::generic(n, fan))
            .ok_or(Error::InvalidArgument("generic LED count must be 1 to 20"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn led_counts() {
        assert_eq!(Model::PurePlus.led_count(), 9);
        assert_eq!(Model::RiingPlus.led_count(), 12);
        assert_eq!(Model::generic(20, true).unwrap().led_count(), 20);
        assert!(Model::generic(0, false).is_none());
        assert!(Model::generic(21, false).is_none());
    }

    #[test]
    fn names_round_trip() {
        for (name, model) in Model::all_named() {
            assert_eq!(name.parse::<Model>().unwrap(), model);
            assert_eq!(model.to_string(), name);
        }
        for s in ["generic:5", "generic-fan:16"] {
            assert_eq!(s.parse::<Model>().unwrap().to_string(), s);
        }
    }

    #[test]
    fn bad_names_are_rejected() {
        for s in ["riing", "generic:0", "generic:21", "generic:x", "Pure-Plus"] {
            assert!(s.parse::<Model>().is_err(), "{s}");
        }
    }

    #[test]
    fn ring_layout_only_where_measured() {
        let l = Model::PurePlus.ring_layout().unwrap();
        assert_eq!((l.first_led_oclock, l.clockwise), (2, true));
        assert!(Model::RiingPlus.ring_layout().is_none());
    }

    #[test]
    fn fans() {
        assert!(Model::PurePlus.has_fan());
        assert!(!Model::LumiPlus.has_fan());
        assert!(Model::generic(3, true).unwrap().has_fan());
    }
}
