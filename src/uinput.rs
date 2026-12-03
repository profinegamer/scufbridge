//! The virtual gamepad, created through /dev/uinput with raw libc ioctls.
//!
//! The virtual device deliberately carries an Xbox-style USB identity
//! (vendor 0x045E, product 0x02EA) so games and SDL treat it as a standard
//! Xbox 360-class controller.

use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;

use crate::mapping::{
    ABS_HAT0X, ABS_HAT0Y, ABS_RX, ABS_RY, ABS_RZ, ABS_X, ABS_Y, ABS_Z, EV_ABS, EV_KEY, EV_SYN,
    SYN_REPORT, VIRTUAL_BUTTONS,
};

// uinput ioctl request numbers (linux/uinput.h)
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;

const BUS_USB: u16 = 0x03;

/// Axis configuration for the virtual device:
/// (code, min, max, fuzz, flat)
const VIRTUAL_AXES: &[(u16, i32, i32, i32, i32)] = &[
    (ABS_X, -32768, 32767, 16, 128),
    (ABS_Y, -32768, 32767, 16, 128),
    (ABS_RX, -32768, 32767, 16, 128),
    (ABS_RY, -32768, 32767, 16, 128),
    (ABS_Z, 0, 1023, 0, 0),
    (ABS_RZ, 0, 1023, 0, 0),
    (ABS_HAT0X, -1, 1, 0, 0),
    (ABS_HAT0Y, -1, 1, 0, 0),
];

fn ioctl(fd: i32, request: libc::c_ulong, arg: libc::c_ulong) -> io::Result<()> {
    let rc = unsafe { libc::ioctl(fd, request, arg) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Serialise one 24-byte `struct input_event` (x86_64 layout: timeval of two
/// i64s, then type u16, code u16, value i32). Timestamps are left zero; the
/// kernel stamps uinput events itself.
fn event_bytes(type_: u16, code: u16, value: i32) -> [u8; 24] {
    let mut buf = [0u8; 24];
    buf[16..18].copy_from_slice(&type_.to_ne_bytes());
    buf[18..20].copy_from_slice(&code.to_ne_bytes());
    buf[20..24].copy_from_slice(&value.to_ne_bytes());
    buf
}

pub struct VirtualDevice {
    file: std::fs::File,
}

impl VirtualDevice {
    pub fn create() -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")?;
        let fd = file.as_raw_fd();

        ioctl(fd, UI_SET_EVBIT, EV_SYN as libc::c_ulong)?;
        ioctl(fd, UI_SET_EVBIT, EV_KEY as libc::c_ulong)?;
        ioctl(fd, UI_SET_EVBIT, EV_ABS as libc::c_ulong)?;
        for &code in VIRTUAL_BUTTONS {
            ioctl(fd, UI_SET_KEYBIT, code as libc::c_ulong)?;
        }
        for &(code, ..) in VIRTUAL_AXES {
            ioctl(fd, UI_SET_ABSBIT, code as libc::c_ulong)?;
        }

        // struct uinput_user_dev: name[80], input_id (4 x u16),
        // ff_effects_max (u32), then absmax/absmin/absfuzz/absflat (64 x i32).
        let mut dev = vec![0u8; 1116];
        let name = b"Virtual SCUF Envision Pro";
        dev[..name.len()].copy_from_slice(name);
        let put_u16 = |buf: &mut [u8], off: usize, v: u16| {
            buf[off..off + 2].copy_from_slice(&v.to_ne_bytes());
        };
        let put_i32 = |buf: &mut [u8], off: usize, v: i32| {
            buf[off..off + 4].copy_from_slice(&v.to_ne_bytes());
        };
        put_u16(&mut dev, 80, BUS_USB);
        put_u16(&mut dev, 82, 0x045E); // vendor: Microsoft
        put_u16(&mut dev, 84, 0x02EA); // product: Xbox 360-class
        put_u16(&mut dev, 86, 0x0301); // version
        // ff_effects_max at 88 stays 0.
        for &(code, min, max, fuzz, flat) in VIRTUAL_AXES {
            let i = code as usize;
            put_i32(&mut dev, 92 + i * 4, max); // absmax
            put_i32(&mut dev, 92 + 256 + i * 4, min); // absmin
            put_i32(&mut dev, 92 + 512 + i * 4, fuzz); // absfuzz
            put_i32(&mut dev, 92 + 768 + i * 4, flat); // absflat
        }
        let written = unsafe { libc::write(fd, dev.as_ptr() as *const libc::c_void, dev.len()) };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }

        ioctl(fd, UI_DEV_CREATE, 0)?;

        let mut this = VirtualDevice { file };
        // Start from a known-neutral state.
        for &(code, ..) in VIRTUAL_AXES {
            this.emit(EV_ABS, code, 0)?;
        }
        this.syn()?;
        Ok(this)
    }

    pub fn emit(&mut self, type_: u16, code: u16, value: i32) -> io::Result<()> {
        let buf = event_bytes(type_, code, value);
        let fd = self.file.as_raw_fd();
        let n = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn syn(&mut self) -> io::Result<()> {
        self.emit(EV_SYN, SYN_REPORT, 0)
    }
}

impl Drop for VirtualDevice {
    fn drop(&mut self) {
        let fd = self.file.as_raw_fd();
        unsafe {
            libc::ioctl(fd, UI_DEV_DESTROY, 0);
        }
    }
}
