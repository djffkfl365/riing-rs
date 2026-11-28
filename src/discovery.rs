// SPDX-License-Identifier: GPL-3.0-or-later

//! Find TT RGB Plus hubs by scanning `/sys/class/hidraw`.
//!
//! Each `/sys/class/hidraw/hidrawN/device/uevent` has a line like
//! `HID_ID=0003:0000264A:00001FA5` (bus : vendor : product). We match the
//! Thermaltake vendor ID and the G3 product ID range and return the matching
//! `/dev/hidrawN` nodes. No libudev needed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::Result;

pub const VENDOR_ID: u16 = 0x264a;

/// G3 hub unit 1. Unit N (set with the DIP switch) is `G3_PID_FIRST + N - 1`.
pub const G3_PID_FIRST: u16 = 0x1fa5;
/// Last G3 product ID. Same range OpenRGB detects (0x1FA5..=0x1FB5).
pub const G3_PID_LAST: u16 = 0x1fb5;

const BUS_USB: u32 = 0x0003;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubInfo {
    /// The `/dev/hidrawN` node to open.
    pub devnode: PathBuf,
    pub product_id: u16,
    /// Hub number from the DIP switch, starting at 1.
    pub unit: u8,
}

/// Parse `(vendor_id, product_id)` of a USB HID device from a uevent file.
/// Returns `None` for non-USB devices or malformed input.
pub fn parse_hid_id(uevent: &str) -> Option<(u16, u16)> {
    let value = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut parts = value.split(':');
    let bus = u32::from_str_radix(parts.next()?, 16).ok()?;
    let vendor = u32::from_str_radix(parts.next()?, 16).ok()?;
    let product = u32::from_str_radix(parts.next()?, 16).ok()?;
    if bus != BUS_USB || parts.next().is_some() {
        return None;
    }
    Some((u16::try_from(vendor).ok()?, u16::try_from(product).ok()?))
}

/// Hub unit number for a G3 hub, or `None` if the IDs are not a G3 hub.
pub fn g3_unit(vendor_id: u16, product_id: u16) -> Option<u8> {
    if vendor_id != VENDOR_ID || !(G3_PID_FIRST..=G3_PID_LAST).contains(&product_id) {
        return None;
    }
    u8::try_from(product_id - G3_PID_FIRST + 1).ok()
}

/// All G3 hubs on this machine, sorted by unit.
///
/// Right after a hub is plugged in, sysfs can list it before udev has
/// created (or given permissions to) its `/dev` node, so opening a returned
/// node may still fail for a moment.
pub fn find_hubs() -> Result<Vec<HubInfo>> {
    find_hubs_in(Path::new("/sys/class/hidraw"), Path::new("/dev"))
}

/// Like [`find_hubs`], with the sysfs and /dev directories given explicitly
/// (for tests).
pub fn find_hubs_in(sys_class_hidraw: &Path, dev_dir: &Path) -> Result<Vec<HubInfo>> {
    let entries = match fs::read_dir(sys_class_hidraw) {
        Ok(entries) => entries,
        // No hidraw devices at all (or hidraw not built into the kernel).
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };

    let mut hubs = Vec::new();
    for entry in entries {
        // A device can disappear between read_dir and here; just skip it.
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Ok(uevent) = fs::read_to_string(sys_class_hidraw.join(&name).join("device/uevent"))
        else {
            continue;
        };
        let Some((vendor, product)) = parse_hid_id(&uevent) else {
            continue;
        };
        if let Some(unit) = g3_unit(vendor, product) {
            hubs.push(HubInfo {
                devnode: dev_dir.join(&name),
                product_id: product,
                unit,
            });
        }
    }
    // Two hubs with the same DIP switch setting: order by hidraw number,
    // numerically (hidraw2 before hidraw10).
    hubs.sort_by_key(|h| (h.unit, hidraw_number(&h.devnode)));
    Ok(hubs)
}

fn hidraw_number(devnode: &Path) -> Option<u32> {
    devnode
        .file_name()?
        .to_str()?
        .strip_prefix("hidraw")?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real uevent contents from the development machine.
    const TT_UEVENT: &str = "DRIVER=hid-generic\nHID_ID=0003:0000264A:00001FA5\nHID_NAME=    \nHID_PHYS=usb-0000:00:14.0-11.2.1/input0\nHID_UNIQ=\nMODALIAS=hid:b0003g0001v0000264Ap00001FA5\n";
    const MSI_UEVENT: &str =
        "DRIVER=hid-generic\nHID_ID=0003:00001462:00007C82\nHID_NAME=MSI MYSTIC LIGHT \n";

    #[test]
    fn parses_usb_hid_id() {
        assert_eq!(parse_hid_id(TT_UEVENT), Some((0x264a, 0x1fa5)));
        assert_eq!(parse_hid_id(MSI_UEVENT), Some((0x1462, 0x7c82)));
    }

    #[test]
    fn rejects_non_usb_and_malformed() {
        assert_eq!(parse_hid_id("HID_ID=0005:0000264A:00001FA5\n"), None); // Bluetooth
        assert_eq!(parse_hid_id("HID_ID=0003:264A\n"), None);
        assert_eq!(parse_hid_id("HID_ID=0003:zz:00001FA5\n"), None);
        assert_eq!(parse_hid_id("DRIVER=hid-generic\n"), None);
    }

    #[test]
    fn maps_product_id_to_unit() {
        assert_eq!(g3_unit(0x264a, 0x1fa5), Some(1));
        assert_eq!(g3_unit(0x264a, 0x1fa6), Some(2));
        assert_eq!(g3_unit(0x264a, 0x1fb5), Some(17));
        assert_eq!(g3_unit(0x264a, 0x1fa4), None);
        assert_eq!(g3_unit(0x264a, 0x1fb6), None);
        assert_eq!(g3_unit(0x1462, 0x1fa5), None);
    }

    fn fake_hidraw(root: &Path, name: &str, uevent: &str) {
        let dir = root.join(name).join("device");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("uevent"), uevent).unwrap();
    }

    #[test]
    fn finds_only_thermaltake_hubs_sorted_by_unit() {
        let sys = tempfile::tempdir().unwrap();
        fake_hidraw(sys.path(), "hidraw0", MSI_UEVENT);
        fake_hidraw(sys.path(), "hidraw1", TT_UEVENT);
        fake_hidraw(sys.path(), "hidraw2", "HID_ID=0003:0000264A:00001FA7\n");
        fs::create_dir_all(sys.path().join("hidraw3")).unwrap(); // no uevent: skipped

        let hubs = find_hubs_in(sys.path(), Path::new("/dev")).unwrap();

        assert_eq!(
            hubs,
            vec![
                HubInfo {
                    devnode: "/dev/hidraw1".into(),
                    product_id: 0x1fa5,
                    unit: 1
                },
                HubInfo {
                    devnode: "/dev/hidraw2".into(),
                    product_id: 0x1fa7,
                    unit: 3
                },
            ]
        );
    }

    #[test]
    fn same_unit_sorts_by_hidraw_number() {
        let sys = tempfile::tempdir().unwrap();
        fake_hidraw(sys.path(), "hidraw10", TT_UEVENT);
        fake_hidraw(sys.path(), "hidraw2", TT_UEVENT);

        let hubs = find_hubs_in(sys.path(), Path::new("/dev")).unwrap();
        let nodes: Vec<_> = hubs.iter().map(|h| h.devnode.clone()).collect();
        assert_eq!(
            nodes,
            [PathBuf::from("/dev/hidraw2"), "/dev/hidraw10".into()]
        );
    }

    #[test]
    fn missing_sysfs_dir_means_no_hubs() {
        let hubs = find_hubs_in(Path::new("/nonexistent/hidraw"), Path::new("/dev")).unwrap();
        assert!(hubs.is_empty());
    }
}
