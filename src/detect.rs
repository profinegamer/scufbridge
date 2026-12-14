//! Finding the Envision Pro's evdev and hidraw nodes.
//!
//! The controller shows up under several USB identities (V1 dongle/wired use
//! Corsair-ish 2e95 IDs from SCUF's parent, V2 uses 1b1c):
//!
//! * V1 wireless dongle: 2e95:434d
//! * V1 wired:           2e95:434e
//! * V2 wireless:        1b1c:3a05
//! * V2 wired:           1b1c:3a06
//!
//! Verified on real hardware (2026-12-13): the V1 dongle enumerates as
//! 2e95:5046 with a single vendor interface while the controller is off,
//! then re-enumerates as 2e95:434e once the pad connects, naming itself
//! "Scuf Gaming SCUF PC Controller Dongle" — no "Envision" in the name.
//! Name matching therefore keys on "scuf" alone.
//!
//! evdev nodes are found by scanning /dev/input/by-id symlink names, then
//! verified by capability scoring (the pad exposes several interfaces; only
//! one carries the full gamepad layout). A fallback scans every
//! /dev/input/event* by device name. hidraw nodes are found through
//! /sys/class/hidraw uevent data.

use std::fs;
use std::os::unix::io::RawFd;
use std::path::PathBuf;

use crate::mapping::{
    ABS_HAT0X, ABS_HAT0Y, ABS_RX, ABS_RZ, ABS_X, ABS_Y, ABS_Z, EV_ABS, EV_KEY, PHYSICAL_BUTTONS,
};

/// Known (vendor, product) USB IDs for the SCUF Envision Pro.
pub const KNOWN_USB_IDS: &[(u16, u16)] = &[
    (0x2e95, 0x434d), // V1 wireless dongle
    (0x2e95, 0x434e), // V1 wired
    (0x1b1c, 0x3a05), // V2 wireless
    (0x1b1c, 0x3a06), // V2 wired
];

fn ioc_read(ty: u32, nr: u32, size: u32) -> libc::c_ulong {
    ((2u32 << 30) | (size << 16) | (ty << 8) | nr) as libc::c_ulong
}

fn eviocgbit(ev: u16, len: usize) -> libc::c_ulong {
    ioc_read(b'E' as u32, 0x20 + ev as u32, len as u32)
}

fn bit_is_set(buf: &[u8], bit: u16) -> bool {
    let byte = (bit / 8) as usize;
    if byte >= buf.len() {
        return false;
    }
    buf[byte] & (1 << (bit % 8)) != 0
}

fn ioctl_bits(fd: RawFd, ev: u16, bits: u16) -> Vec<u8> {
    let mut buf = vec![0u8; (bits as usize + 7) / 8];
    let rc = unsafe {
        libc::ioctl(
            fd,
            eviocgbit(ev, buf.len()),
            buf.as_mut_ptr() as *mut libc::c_void,
        )
    };
    if rc < 0 {
        return vec![0u8; buf.len()];
    }
    buf
}

/// Human-readable capability summary of an evdev node.
#[derive(Debug, Default, Clone)]
pub struct Features {
    pub left_stick: bool,  // ABS_X + ABS_Y
    pub right_stick: bool, // ABS_Z + ABS_RZ (physical layout)
    pub l2_trigger: bool,  // ABS_RX (physical layout)
    pub hat: bool,         // ABS_HAT0X + ABS_HAT0Y
    pub buttons: usize,    // count of known physical button codes present
    pub score: u32,
}

impl Features {
    pub fn describe(&self) -> String {
        format!(
            "left-stick={} right-stick={} l2={} hat={} buttons={} score={}",
            self.left_stick, self.right_stick, self.l2_trigger, self.hat, self.buttons, self.score
        )
    }
}

/// Score an open evdev fd by the gamepad capabilities it exposes.
pub fn score_fd(fd: RawFd) -> Features {
    let abs_bits = ioctl_bits(fd, EV_ABS, 0x40);
    let key_bits = ioctl_bits(fd, EV_KEY, 0x300);
    let has = |code: u16| bit_is_set(&abs_bits, code);
    let left_stick = has(ABS_X) && has(ABS_Y);
    let right_stick = has(ABS_Z) && has(ABS_RZ);
    let l2_trigger = has(ABS_RX);
    let hat = has(ABS_HAT0X) && has(ABS_HAT0Y);
    let buttons = PHYSICAL_BUTTONS
        .iter()
        .filter(|&&c| bit_is_set(&key_bits, c))
        .count();
    let mut score = 0u32;
    if left_stick {
        score += 4;
    }
    if right_stick {
        score += 4;
    }
    if l2_trigger {
        score += 2;
    }
    if hat {
        score += 2;
    }
    score += buttons.min(4) as u32;
    Features {
        left_stick,
        right_stick,
        l2_trigger,
        hat,
        buttons,
        score,
    }
}

/// EVIOCGNAME for an open fd.
pub fn name_fd(fd: RawFd) -> Option<String> {
    let mut buf = vec![0u8; 256];
    let rc = unsafe {
        libc::ioctl(
            fd,
            ioc_read(b'E' as u32, 0x06, buf.len() as u32),
            buf.as_mut_ptr() as *mut libc::c_void,
        )
    };
    if rc < 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn open_ro(path: &std::path::Path) -> Option<std::fs::File> {
    std::fs::OpenOptions::new().read(true).open(path).ok()
}

/// One evdev candidate node.
#[derive(Debug, Clone)]
pub struct EvdevCandidate {
    /// Resolved /dev/input/eventN path.
    pub path: PathBuf,
    /// by-id symlink name it was found through, if any.
    pub link_name: Option<String>,
    /// EVIOCGNAME string, if readable.
    pub name: Option<String>,
    pub features: Features,
}

fn by_id_rank(link_name: &str) -> u32 {
    let n = link_name.to_ascii_lowercase();
    let joystick = n.contains("joystick");
    let if03 = n.contains("if03");
    let if04 = n.contains("if04");
    match (joystick, if03, if04) {
        (true, true, _) => 0,
        (true, _, true) => 1,
        (true, _, _) => 2,
        (_, true, _) => 3,
        (_, _, true) => 4,
        _ => 5,
    }
}

/// All evdev candidates whose by-id name mentions scuf.
pub fn evdev_candidates_by_id() -> Vec<EvdevCandidate> {
    let mut out = Vec::new();
    let entries = match fs::read_dir("/dev/input/by-id") {
        Ok(e) => e,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let link_name = entry.file_name().to_string_lossy().into_owned();
        let lower = link_name.to_ascii_lowercase();
        if !lower.contains("scuf") {
            continue;
        }
        if lower.contains("virtual") {
            continue; // never pick up our own (or another) virtual device
        }
        let resolved = match fs::canonicalize(entry.path()) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let (name, features) = match open_ro(&resolved) {
            Some(f) => {
                use std::os::unix::io::AsRawFd;
                (name_fd(f.as_raw_fd()), score_fd(f.as_raw_fd()))
            }
            None => (None, Features::default()),
        };
        out.push(EvdevCandidate {
            path: resolved,
            link_name: Some(link_name),
            name,
            features,
        });
    }
    out.sort_by_key(|c| {
        (
            by_id_rank(c.link_name.as_deref().unwrap_or("")),
            std::cmp::Reverse(c.features.score),
        )
    });
    out
}

/// Fallback: every /dev/input/event* whose EVIOCGNAME mentions scuf.
pub fn evdev_candidates_by_name() -> Vec<EvdevCandidate> {
    use std::os::unix::io::AsRawFd;
    let mut out = Vec::new();
    let entries = match fs::read_dir("/dev/input") {
        Ok(e) => e,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().into_owned();
        if !fname.starts_with("event") {
            continue;
        }
        let path = entry.path();
        let file = match open_ro(&path) {
            Some(f) => f,
            None => continue,
        };
        let name = match name_fd(file.as_raw_fd()) {
            Some(n) => n,
            None => continue,
        };
        let lower = name.to_ascii_lowercase();
        if !lower.contains("scuf") || lower.contains("virtual") {
            continue;
        }
        let features = score_fd(file.as_raw_fd());
        out.push(EvdevCandidate {
            path,
            link_name: None,
            name: Some(name),
            features,
        });
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.features.score));
    out
}

/// The best evdev node for the controller, if one is attached.
pub fn find_evdev() -> Option<EvdevCandidate> {
    let by_id = evdev_candidates_by_id();
    if let Some(best) = by_id.into_iter().next() {
        return Some(best);
    }
    evdev_candidates_by_name().into_iter().next()
}

/// One hidraw candidate node.
#[derive(Debug, Clone)]
pub struct HidrawCandidate {
    pub path: PathBuf,
    pub description: String,
}

fn hidraw_rank(sysfs_device: &std::path::Path) -> u32 {
    let s = sysfs_device.to_string_lossy();
    if s.contains(":1.3") {
        0
    } else if s.contains(":1.4") {
        1
    } else {
        2
    }
}

/// All hidraw nodes that look like part of an Envision Pro.
pub fn hidraw_candidates() -> Vec<HidrawCandidate> {
    let mut out = Vec::new();
    let entries = match fs::read_dir("/sys/class/hidraw") {
        Ok(e) => e,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let dev_name = entry.file_name().to_string_lossy().into_owned(); // e.g. "hidraw3"
        let device_dir = entry.path().join("device");
        let uevent = fs::read_to_string(device_dir.join("uevent")).unwrap_or_default();
        let modalias = fs::read_to_string(device_dir.join("modalias")).unwrap_or_default();
        let upper = format!("{} {}", uevent, modalias).to_uppercase();
        let lower = uevent.to_ascii_lowercase();
        let name_match = lower.contains("scuf") || lower.contains("envision");
        let id_match = KNOWN_USB_IDS.iter().any(|&(vid, pid)| {
            upper.contains(&format!("{:08X}:{:08X}", vid, pid))
                || upper.contains(&format!("V{:08X}P{:08X}", vid, pid))
        });
        if !name_match && !id_match {
            continue;
        }
        let hid_name = uevent
            .lines()
            .find(|l| l.starts_with("HID_NAME="))
            .map(|l| l.trim_start_matches("HID_NAME=").to_string())
            .unwrap_or_else(|| dev_name.clone());
        out.push(HidrawCandidate {
            path: PathBuf::from(format!("/dev/{}", dev_name)),
            description: hid_name,
        });
    }
    // Prefer interface 1.3, then 1.4 (the vendor-specific interfaces carry
    // report 6); resolve each candidate's sysfs path to check.
    out.sort_by_key(|c| {
        let dev_name = c
            .path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let device_dir = PathBuf::from(format!("/sys/class/hidraw/{}/device", dev_name));
        let canonical = fs::canonicalize(&device_dir).unwrap_or(device_dir);
        hidraw_rank(&canonical)
    });
    out
}

/// The best hidraw node for the controller, if one is attached.
pub fn find_hidraw() -> Option<HidrawCandidate> {
    hidraw_candidates().into_iter().next()
}
