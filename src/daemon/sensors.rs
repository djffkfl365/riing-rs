// SPDX-License-Identifier: GPL-3.0-or-later

//! Temperature sensors from `/sys/class/hwmon` (docs/design/0005).
//!
//! A spec is `chip` or `chip:label`. hwmon numbers change between boots,
//! names do not, so we match names. Every match counts and the hottest
//! wins (two `nvme` chips are both watched).

use std::fs;
use std::path::{Path, PathBuf};

pub const HWMON: &str = "/sys/class/hwmon";

/// The `temp*_input` files a spec refers to. Chip names may contain `:`
/// themselves (`r8169_0_400:00`), so the whole spec is tried as a chip
/// name first, then every split at a `:` from the left.
pub fn resolve(root: &Path, spec: &str) -> Vec<PathBuf> {
    let mut candidates = vec![(spec, None)];
    candidates.extend(
        spec.match_indices(':')
            .map(|(i, _)| (&spec[..i], Some(&spec[i + 1..]))),
    );
    for (chip, label) in candidates {
        let found = inputs(root, chip, label);
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

fn inputs(root: &Path, chip: &str, label: Option<&str>) -> Vec<PathBuf> {
    let Ok(dirs) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for dir in dirs.flatten() {
        let dir = dir.path();
        let name = fs::read_to_string(dir.join("name")).unwrap_or_default();
        if name.trim_end() != chip {
            continue;
        }
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        for f in files.flatten() {
            let file_name = f.file_name();
            let Some(stem) = file_name
                .to_str()
                .and_then(|n| n.strip_prefix("temp"))
                .and_then(|n| n.strip_suffix("_input"))
            else {
                continue;
            };
            if let Some(want) = label {
                let have = fs::read_to_string(dir.join(format!("temp{stem}_label")));
                if have.ok().as_deref().map(str::trim_end) != Some(want) {
                    continue;
                }
            }
            found.push(f.path());
        }
    }
    found.sort();
    found
}

/// Hottest reading in °C among `inputs`. `None` if *any* of them cannot
/// be read: following only the sensors that still work could mean
/// following a cool disk while the CPU sensor is gone, so the curve's
/// `fail_speed` is the safe answer.
pub fn read_max(inputs: &[PathBuf]) -> Option<f32> {
    let mut max: Option<f32> = None;
    for p in inputs {
        let milli: i32 = fs::read_to_string(p).ok()?.trim().parse().ok()?;
        let t = milli as f32 / 1000.0;
        max = Some(max.map_or(t, |m| m.max(t)));
    }
    max
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(root: &Path, hwmon: &str, name: &str, temps: &[(u8, Option<&str>, i32)]) {
        let d = root.join(hwmon);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("name"), format!("{name}\n")).unwrap();
        for &(n, label, milli) in temps {
            fs::write(d.join(format!("temp{n}_input")), format!("{milli}\n")).unwrap();
            if let Some(l) = label {
                fs::write(d.join(format!("temp{n}_label")), format!("{l}\n")).unwrap();
            }
        }
    }

    /// Like the development machine.
    fn fixture() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        chip(r, "hwmon0", "acpitz", &[(1, None, 27800)]);
        chip(
            r,
            "hwmon1",
            "coretemp",
            &[(1, Some("Package id 0"), 31000), (2, Some("Core 0"), 28000)],
        );
        chip(r, "hwmon2", "r8169_0_400:00", &[(1, None, 37500)]);
        chip(r, "hwmon3", "nvme", &[(1, Some("Composite"), 33850)]);
        chip(r, "hwmon4", "nvme", &[(1, Some("Composite"), 38850)]);
        t
    }

    #[test]
    fn matches_chip_and_label() {
        let t = fixture();
        let p = resolve(t.path(), "coretemp:Package id 0");
        assert_eq!(p.len(), 1);
        assert_eq!(read_max(&p), Some(31.0));
    }

    #[test]
    fn chip_alone_matches_all_its_sensors() {
        let t = fixture();
        assert_eq!(resolve(t.path(), "coretemp").len(), 2);
    }

    #[test]
    fn same_name_on_two_chips_uses_the_hottest() {
        let t = fixture();
        let p = resolve(t.path(), "nvme:Composite");
        assert_eq!(p.len(), 2);
        assert_eq!(read_max(&p), Some(38.85));
    }

    #[test]
    fn chip_names_with_colons() {
        let t = fixture();
        assert_eq!(read_max(&resolve(t.path(), "r8169_0_400:00")), Some(37.5));
    }

    #[test]
    fn unknown_specs_match_nothing() {
        let t = fixture();
        assert!(resolve(t.path(), "k10temp").is_empty());
        assert!(resolve(t.path(), "coretemp:Core 9").is_empty());
        assert!(resolve(Path::new("/nonexistent"), "coretemp").is_empty());
    }

    #[test]
    fn one_unreadable_input_fails_the_reading() {
        let t = fixture();
        let mut p = resolve(t.path(), "coretemp");
        assert_eq!(read_max(&p), Some(31.0));
        p.push(t.path().join("gone/temp1_input"));
        assert_eq!(read_max(&p), None);
        assert_eq!(read_max(&[]), None);
    }
}
