// SPDX-License-Identifier: GPL-3.0-or-later

//! Fan curves: temperature to speed, with hysteresis (docs/design/0005).

use crate::protocol::Percent;

#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    /// Sensor specs (`chip` or `chip:label`); the hottest match is used.
    pub sensors: Vec<String>,
    /// `(°C, speed)`, sorted by temperature, at least one point.
    pub points: Vec<(f32, Percent)>,
    /// °C the temperature must fall below the one that set the current
    /// speed before the speed goes down.
    pub hysteresis: f32,
    /// Speed while no sensor can be read.
    pub fail_speed: Percent,
}

impl Curve {
    /// Speed for `temp` by linear interpolation; flat outside the points.
    pub fn speed_at(&self, temp: f32) -> Percent {
        let (first, last) = (self.points[0], self.points[self.points.len() - 1]);
        if temp <= first.0 {
            return first.1;
        }
        if temp >= last.0 {
            return last.1;
        }
        let i = self
            .points
            .iter()
            .position(|&(t, _)| t > temp)
            .expect("temp < last");
        let ((t0, s0), (t1, s1)) = (self.points[i - 1], self.points[i]);
        let (s0, s1) = (f32::from(s0.get()), f32::from(s1.get()));
        let speed = s0 + (s1 - s0) * (temp - t0) / (t1 - t0);
        Percent::new(speed.round().clamp(0.0, 100.0) as u8).expect("clamped")
    }
}

/// What a curve did last time, for hysteresis.
#[derive(Debug, Clone, Default)]
pub struct CurveState {
    current: Option<Percent>,
    /// Temperature at which `current` was chosen.
    set_at: f32,
}

impl CurveState {
    /// The speed to run at now. `temp` is `None` when no sensor could be
    /// read.
    pub fn update(&mut self, curve: &Curve, temp: Option<f32>) -> Percent {
        let Some(temp) = temp else {
            // Start fresh once sensors come back.
            self.current = None;
            return curve.fail_speed;
        };
        let target = curve.speed_at(temp);
        let change = match self.current {
            None => true,
            Some(cur) if target > cur => true,
            Some(cur) if target < cur => temp <= self.set_at - curve.hysteresis,
            Some(_) => false,
        };
        if change {
            self.current = Some(target);
            self.set_at = temp;
        }
        self.current.expect("set above or earlier")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pct(n: u8) -> Percent {
        Percent::new(n).unwrap()
    }

    fn curve() -> Curve {
        Curve {
            sensors: vec!["coretemp".into()],
            points: vec![(35.0, pct(30)), (50.0, pct(45)), (80.0, pct(100))],
            hysteresis: 3.0,
            fail_speed: pct(100),
        }
    }

    #[test]
    fn interpolates_between_points() {
        let c = curve();
        assert_eq!(c.speed_at(20.0), pct(30));
        assert_eq!(c.speed_at(35.0), pct(30));
        assert_eq!(c.speed_at(42.5), pct(38)); // 37.5 rounds up
        assert_eq!(c.speed_at(50.0), pct(45));
        assert_eq!(c.speed_at(65.0), pct(73)); // 72.5 rounds up
        assert_eq!(c.speed_at(80.0), pct(100));
        assert_eq!(c.speed_at(120.0), pct(100));
    }

    #[test]
    fn single_point_curve_is_flat() {
        let c = Curve {
            points: vec![(40.0, pct(50))],
            ..curve()
        };
        assert_eq!(c.speed_at(0.0), pct(50));
        assert_eq!(c.speed_at(90.0), pct(50));
    }

    #[test]
    fn speeds_up_at_once_slows_down_with_hysteresis() {
        let c = curve();
        let mut s = CurveState::default();
        assert_eq!(s.update(&c, Some(50.0)), pct(45));
        assert_eq!(s.update(&c, Some(56.0)), pct(56)); // up at once
        assert_eq!(s.update(&c, Some(54.0)), pct(56)); // -2 °C: hold
        assert_eq!(s.update(&c, Some(53.5)), pct(56)); // -2.5 °C: hold
        assert_eq!(s.update(&c, Some(53.0)), pct(51)); // -3 °C: down (50.5 rounds up)
        assert_eq!(s.update(&c, Some(52.0)), pct(51)); // hold again
    }

    #[test]
    fn sensor_failure_uses_fail_speed_then_recovers() {
        let c = curve();
        let mut s = CurveState::default();
        assert_eq!(s.update(&c, Some(40.0)), pct(35));
        assert_eq!(s.update(&c, None), pct(100));
        // Back to the curve without waiting for hysteresis.
        assert_eq!(s.update(&c, Some(40.0)), pct(35));
    }
}
