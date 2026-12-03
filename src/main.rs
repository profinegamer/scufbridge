//! scufbridge — a compatibility layer that makes the SCUF Envision Pro
//! controller work properly on Linux.
//!
//! The controller is officially Windows/iCUE-only. On Linux its inputs are
//! split across an evdev node (buttons, sticks, D-pad, L2) and a hidraw node
//! (R2 only, inside HID report 6), and the evdev axis layout is
//! non-standard. scufbridge reads both, translates everything through the
//! pure mapping layer in `mapping.rs`, and republishes it as one standard
//! virtual gamepad via uinput.
//!
//! Subcommands: `run` (default), `list`, `probe`, `selftest`.

mod detect;
mod mapping;
mod uinput;

use std::env;
use std::io;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use mapping::{
    ChangeFilter, DpadMapper, R2Filter, StickFilter, ABS_HAT0X, ABS_HAT0Y, ABS_RX, ABS_RY, ABS_RZ,
    ABS_X, ABS_Y, ABS_Z, EV_ABS, EV_KEY, EV_SYN,
};
use uinput::VirtualDevice;

const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn handle_signal(_sig: libc::c_int) {
    RUNNING.store(false, Ordering::SeqCst);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as usize);
        libc::signal(libc::SIGTERM, handle_signal as *const () as usize);
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Command {
    Run,
    List,
    Probe,
    Selftest,
}

#[derive(Debug)]
struct Args {
    command: Command,
    deadzone: i32,
    evdev: Option<String>,
    hidraw: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut command = Command::Run;
    let mut deadzone: i32 = 800;
    let mut evdev = None;
    let mut hidraw = None;
    let mut it = env::args().skip(1).peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "run" => command = Command::Run,
            "list" => command = Command::List,
            "probe" => command = Command::Probe,
            "selftest" => command = Command::Selftest,
            "--deadzone" => {
                let v = it.next().ok_or("--deadzone needs a value")?;
                deadzone = v.parse().map_err(|_| format!("bad --deadzone value: {}", v))?;
            }
            "--evdev" => evdev = Some(it.next().ok_or("--evdev needs a path")?),
            "--hidraw" => hidraw = Some(it.next().ok_or("--hidraw needs a path")?),
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {}", other)),
        }
    }
    Ok(Args {
        command,
        deadzone,
        evdev,
        hidraw,
    })
}

fn print_usage() {
    println!(
        "scufbridge — SCUF Envision Pro compatibility layer for Linux\n\
         \n\
         USAGE:\n\
         \x20   scufbridge [run] [--deadzone <n>] [--evdev <path>] [--hidraw <path>]\n\
         \x20   scufbridge list\n\
         \x20   scufbridge probe [--evdev <path>] [--hidraw <path>]\n\
         \x20   scufbridge selftest\n\
         \n\
         Device paths can also be set with SCUF_EVDEV_PATH / SCUF_HIDRAW_PATH."
    );
}

// ---------------------------------------------------------------------------
// Device resolution (flags > env > auto-detect)
// ---------------------------------------------------------------------------

fn resolve_evdev(args: &Args) -> Option<PathBuf> {
    if let Some(p) = &args.evdev {
        return Some(PathBuf::from(p));
    }
    if let Ok(p) = env::var("SCUF_EVDEV_PATH") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    detect::find_evdev().map(|c| c.path)
}

fn resolve_hidraw(args: &Args) -> Option<PathBuf> {
    if let Some(p) = &args.hidraw {
        return Some(PathBuf::from(p));
    }
    if let Ok(p) = env::var("SCUF_HIDRAW_PATH") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    detect::find_hidraw().map(|c| c.path)
}

// ---------------------------------------------------------------------------
// Raw event reading
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct RawEvent {
    type_: u16,
    code: u16,
    value: i32,
}

fn parse_event(chunk: &[u8]) -> RawEvent {
    RawEvent {
        type_: u16::from_ne_bytes([chunk[16], chunk[17]]),
        code: u16::from_ne_bytes([chunk[18], chunk[19]]),
        value: i32::from_ne_bytes([chunk[20], chunk[21], chunk[22], chunk[23]]),
    }
}

fn read_fd(fd: i32, buf: &mut [u8]) -> io::Result<usize> {
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

// ---------------------------------------------------------------------------
// Translator: physical events -> virtual events
// ---------------------------------------------------------------------------

struct Translator {
    deadzone: i32,
    lx: StickFilter,
    ly: StickFilter,
    rx: StickFilter,
    ry: StickFilter,
    l2: ChangeFilter,
    r2: R2Filter,
    hat_x: i32,
    hat_y: i32,
    hat_x_out: ChangeFilter,
    hat_y_out: ChangeFilter,
    dpad: DpadMapper,
}

impl Translator {
    fn new(deadzone: i32) -> Self {
        Translator {
            deadzone,
            lx: StickFilter::new(),
            ly: StickFilter::new(),
            rx: StickFilter::new(),
            ry: StickFilter::new(),
            l2: ChangeFilter::new(),
            r2: R2Filter::new(),
            hat_x: 0,
            hat_y: 0,
            hat_x_out: ChangeFilter::new(),
            hat_y_out: ChangeFilter::new(),
            dpad: DpadMapper::new(),
        }
    }

    fn on_evdev(&mut self, virt: &mut VirtualDevice, ev: RawEvent) -> io::Result<()> {
        match ev.type_ {
            EV_KEY => {
                if let Some(code) = mapping::remap_button(ev.code) {
                    virt.emit(EV_KEY, code, ev.value)?;
                }
            }
            EV_ABS => match ev.code {
                ABS_X => {
                    if let Some(v) = self.lx.filter(ev.value, self.deadzone) {
                        virt.emit(EV_ABS, ABS_X, v.clamp(-32768, 32767))?;
                    }
                }
                ABS_Y => {
                    if let Some(v) = self.ly.filter(ev.value, self.deadzone) {
                        virt.emit(EV_ABS, ABS_Y, v.clamp(-32768, 32767))?;
                    }
                }
                ABS_Z => {
                    // Physical ABS_Z is right stick X -> virtual ABS_RX.
                    if let Some(v) = self.rx.filter(ev.value, self.deadzone) {
                        virt.emit(EV_ABS, mapping::ABS_RX, v.clamp(-32768, 32767))?;
                    }
                }
                ABS_RZ => {
                    // Physical ABS_RZ is right stick Y -> virtual ABS_RY.
                    if let Some(v) = self.ry.filter(ev.value, self.deadzone) {
                        virt.emit(EV_ABS, mapping::ABS_RY, v.clamp(-32768, 32767))?;
                    }
                }
                ABS_RX => {
                    // Physical ABS_RX is the L2 trigger -> virtual ABS_Z.
                    let v = ev.value.clamp(0, 1023);
                    if let Some(v) = self.l2.filter(v) {
                        virt.emit(EV_ABS, ABS_Z, v)?;
                    }
                }
                ABS_RY => {
                    // Noisy / unused on this controller: ignore completely.
                }
                ABS_HAT0X => {
                    self.hat_x = ev.value;
                    if let Some(v) = self.hat_x_out.filter(ev.value) {
                        virt.emit(EV_ABS, ABS_HAT0X, v)?;
                    }
                    for (code, val) in self.dpad.update(self.hat_x, self.hat_y) {
                        virt.emit(EV_KEY, code, val)?;
                    }
                }
                ABS_HAT0Y => {
                    self.hat_y = ev.value;
                    if let Some(v) = self.hat_y_out.filter(ev.value) {
                        virt.emit(EV_ABS, ABS_HAT0Y, v)?;
                    }
                    for (code, val) in self.dpad.update(self.hat_x, self.hat_y) {
                        virt.emit(EV_KEY, code, val)?;
                    }
                }
                _ => {}
            },
            EV_SYN => {
                virt.syn()?;
            }
            _ => {}
        }
        Ok(())
    }

    fn on_hidraw(&mut self, virt: &mut VirtualDevice, report: &[u8]) -> io::Result<()> {
        if let Some(raw) = mapping::parse_r2_report(report) {
            if let Some(v) = self.r2.filter_raw(raw) {
                // Virtual ABS_RZ is the R2 trigger.
                virt.emit(EV_ABS, ABS_RZ, v)?;
                virt.syn()?;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// run
// ---------------------------------------------------------------------------

fn grab(fd: i32, on: bool) -> io::Result<()> {
    let rc = unsafe { libc::ioctl(fd, EVIOCGRAB, if on { 1 } else { 0 }) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn cmd_run(args: &Args) -> i32 {
    let evdev_path = match resolve_evdev(args) {
        Some(p) => p,
        None => {
            eprintln!("scufbridge: no SCUF Envision Pro evdev device found.");
            eprintln!("Is the controller plugged in / dongle connected? Try `scufbridge list`.");
            return 1;
        }
    };
    let hidraw_path = match resolve_hidraw(args) {
        Some(p) => p,
        None => {
            eprintln!("scufbridge: no SCUF Envision Pro hidraw device found (needed for R2).");
            eprintln!("Check the udev rules from install.sh are in place, then replug.");
            return 1;
        }
    };

    let evdev_file = match std::fs::OpenOptions::new().read(true).open(&evdev_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("scufbridge: cannot open evdev {}: {}", evdev_path.display(), e);
            return 1;
        }
    };
    let hidraw_file = match std::fs::OpenOptions::new().read(true).open(&hidraw_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("scufbridge: cannot open hidraw {}: {}", hidraw_path.display(), e);
            return 1;
        }
    };
    let ev_fd = evdev_file.as_raw_fd();
    let hid_fd = hidraw_file.as_raw_fd();

    if let Err(e) = grab(ev_fd, true) {
        eprintln!("scufbridge: EVIOCGRAB on {} failed: {}", evdev_path.display(), e);
        return 1;
    }

    let mut virt = match VirtualDevice::create() {
        Ok(v) => v,
        Err(e) => {
            let _ = grab(ev_fd, false);
            eprintln!("scufbridge: cannot create virtual device (/dev/uinput): {}", e);
            return 1;
        }
    };

    install_signal_handlers();
    println!(
        "scufbridge: bridging {} + {} -> \"Virtual SCUF Envision Pro\" (deadzone {})",
        evdev_path.display(),
        hidraw_path.display(),
        args.deadzone
    );

    let mut translator = Translator::new(args.deadzone);
    let mut ev_buf = [0u8; 24 * 128];
    let mut carry: Vec<u8> = Vec::new();
    let mut hid_buf = [0u8; 512];
    let mut exit_code = 0;

    'main: while RUNNING.load(Ordering::SeqCst) {
        let mut fds = [
            libc::pollfd {
                fd: ev_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: hid_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, 250) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            eprintln!("scufbridge: poll failed: {}", e);
            exit_code = 1;
            break;
        }
        if rc == 0 {
            continue; // timeout: re-check RUNNING
        }

        // evdev side
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            eprintln!("scufbridge: evdev device disconnected ({})", evdev_path.display());
            exit_code = 1;
            break 'main;
        }
        if fds[0].revents & libc::POLLIN != 0 {
            match read_fd(ev_fd, &mut ev_buf) {
                Ok(0) => {
                    eprintln!("scufbridge: evdev device disconnected ({})", evdev_path.display());
                    exit_code = 1;
                    break 'main;
                }
                Ok(n) => {
                    carry.extend_from_slice(&ev_buf[..n]);
                    let mut off = 0;
                    while carry.len() - off >= 24 {
                        let ev = parse_event(&carry[off..off + 24]);
                        off += 24;
                        if let Err(e) = translator.on_evdev(&mut virt, ev) {
                            eprintln!("scufbridge: virtual device write failed: {}", e);
                            exit_code = 1;
                            break 'main;
                        }
                    }
                    carry.drain(..off);
                }
                Err(e) => {
                    eprintln!("scufbridge: evdev read failed: {}", e);
                    exit_code = 1;
                    break 'main;
                }
            }
        }

        // hidraw side
        if fds[1].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            eprintln!("scufbridge: hidraw device disconnected ({})", hidraw_path.display());
            exit_code = 1;
            break 'main;
        }
        if fds[1].revents & libc::POLLIN != 0 {
            match read_fd(hid_fd, &mut hid_buf) {
                Ok(0) => {
                    eprintln!("scufbridge: hidraw device disconnected ({})", hidraw_path.display());
                    exit_code = 1;
                    break 'main;
                }
                Ok(n) => {
                    if let Err(e) = translator.on_hidraw(&mut virt, &hid_buf[..n]) {
                        eprintln!("scufbridge: virtual device write failed: {}", e);
                        exit_code = 1;
                        break 'main;
                    }
                }
                Err(e) => {
                    eprintln!("scufbridge: hidraw read failed: {}", e);
                    exit_code = 1;
                    break 'main;
                }
            }
        }
    }

    let _ = grab(ev_fd, false);
    println!("scufbridge: stopped.");
    exit_code
}

// ---------------------------------------------------------------------------
// list
// ---------------------------------------------------------------------------

fn cmd_list(args: &Args) -> i32 {
    println!("Known SCUF Envision Pro USB IDs:");
    for (vid, pid) in detect::KNOWN_USB_IDS {
        println!("  {:04x}:{:04x}", vid, pid);
    }

    println!("\nevdev candidates:");
    let by_id = detect::evdev_candidates_by_id();
    let by_name = detect::evdev_candidates_by_name();
    if by_id.is_empty() && by_name.is_empty() {
        println!("  (none found)");
    }
    for c in &by_id {
        println!(
            "  {} [by-id: {}] name={:?} {}",
            c.path.display(),
            c.link_name.as_deref().unwrap_or("?"),
            c.name.as_deref().unwrap_or("?"),
            c.features.describe()
        );
    }
    for c in &by_name {
        if by_id.iter().any(|b| b.path == c.path) {
            continue;
        }
        println!(
            "  {} [by name] name={:?} {}",
            c.path.display(),
            c.name.as_deref().unwrap_or("?"),
            c.features.describe()
        );
    }
    match resolve_evdev(args) {
        Some(p) => println!("  -> selected evdev: {}", p.display()),
        None => println!("  -> selected evdev: (not found)"),
    }

    println!("\nhidraw candidates:");
    let hidraws = detect::hidraw_candidates();
    if hidraws.is_empty() {
        println!("  (none found)");
    }
    for c in &hidraws {
        println!("  {} — {}", c.path.display(), c.description);
    }
    match detect::find_hidraw() {
        Some(c) => println!("  -> selected hidraw: {}", c.path.display()),
        None => println!("  -> selected hidraw: (not found)"),
    }

    if by_id.is_empty() && by_name.is_empty() && hidraws.is_empty() {
        println!(
            "\nNo SCUF Envision Pro detected. Plug it in (or wake the dongle) and try again;\n\
             check `lsusb` for one of the USB IDs above."
        );
    }
    0
}

// ---------------------------------------------------------------------------
// probe
// ---------------------------------------------------------------------------

fn ev_type_name(t: u16) -> &'static str {
    match t {
        EV_SYN => "EV_SYN",
        EV_KEY => "EV_KEY",
        EV_ABS => "EV_ABS",
        _ => "EV_?",
    }
}

fn cmd_probe(args: &Args) -> i32 {
    let evdev_path = resolve_evdev(args);
    let hidraw_path = resolve_hidraw(args);
    if evdev_path.is_none() && hidraw_path.is_none() {
        eprintln!("scufbridge probe: no SCUF Envision Pro evdev or hidraw device found.");
        return 1;
    }
    let evdev_file = evdev_path.as_ref().map(|p| {
        std::fs::OpenOptions::new()
            .read(true)
            .open(p)
            .unwrap_or_else(|e| {
                eprintln!("scufbridge probe: cannot open {}: {}", p.display(), e);
                std::process::exit(1);
            })
    });
    let hidraw_file = hidraw_path.as_ref().map(|p| {
        std::fs::OpenOptions::new()
            .read(true)
            .open(p)
            .unwrap_or_else(|e| {
                eprintln!("scufbridge probe: cannot open {}: {}", p.display(), e);
                std::process::exit(1);
            })
    });

    install_signal_handlers();
    println!("scufbridge probe: dumping raw input. Press everything (paddles, G-keys,");
    println!("triggers...), note the codes, Ctrl-C to stop.");
    if let Some(p) = &evdev_path {
        println!("  evdev:  {}", p.display());
    }
    if let Some(p) = &hidraw_path {
        println!("  hidraw: {}", p.display());
    }

    let ev_fd = evdev_file.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1);
    let hid_fd = hidraw_file.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1);
    let mut ev_buf = [0u8; 24 * 128];
    let mut carry: Vec<u8> = Vec::new();
    let mut hid_buf = [0u8; 512];

    while RUNNING.load(Ordering::SeqCst) {
        let mut fds = [
            libc::pollfd {
                fd: ev_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: hid_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let n_fds = if ev_fd >= 0 && hid_fd >= 0 {
            2
        } else {
            1
        };
        if ev_fd < 0 {
            fds[0] = fds[1];
        }
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), n_fds as u64, 250) };
        if rc <= 0 {
            continue;
        }
        // When only one device exists it sits in slot 0.
        let ev_slot = if ev_fd >= 0 { Some(0usize) } else { None };
        let hid_slot = if hid_fd >= 0 {
            Some(if ev_fd >= 0 { 1usize } else { 0usize })
        } else {
            None
        };

        if let Some(s) = ev_slot {
            if fds[s].revents & libc::POLLIN != 0 {
                match read_fd(ev_fd, &mut ev_buf) {
                    Ok(0) => {
                        eprintln!("probe: evdev disconnected");
                        return 1;
                    }
                    Ok(n) => {
                        carry.extend_from_slice(&ev_buf[..n]);
                        let mut off = 0;
                        while carry.len() - off >= 24 {
                            let ev = parse_event(&carry[off..off + 24]);
                            off += 24;
                            if ev.type_ == EV_SYN {
                                continue;
                            }
                            println!(
                                "evdev  {} type={} code={} (0x{:02x}) value={}",
                                ev_type_name(ev.type_),
                                ev.type_,
                                ev.code,
                                ev.code,
                                ev.value
                            );
                        }
                        carry.drain(..off);
                    }
                    Err(e) => {
                        eprintln!("probe: evdev read failed: {}", e);
                        return 1;
                    }
                }
            }
        }
        if let Some(s) = hid_slot {
            if fds[s].revents & libc::POLLIN != 0 {
                match read_fd(hid_fd, &mut hid_buf) {
                    Ok(0) => {
                        eprintln!("probe: hidraw disconnected");
                        return 1;
                    }
                    Ok(n) => {
                        let hex: Vec<String> =
                            hid_buf[..n].iter().map(|b| format!("{:02x}", b)).collect();
                        println!("hidraw [{} bytes] {}", n, hex.join(" "));
                    }
                    Err(e) => {
                        eprintln!("probe: hidraw read failed: {}", e);
                        return 1;
                    }
                }
            }
        }
    }
    println!("probe: stopped.");
    0
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("scufbridge: {}", e);
            print_usage();
            std::process::exit(2);
        }
    };
    let code = match args.command {
        Command::Run => cmd_run(&args),
        Command::List => cmd_list(&args),
        Command::Probe => cmd_probe(&args),
        Command::Selftest => {
            if mapping::run_selftest() {
                0
            } else {
                1
            }
        }
    };
    std::process::exit(code);
}
