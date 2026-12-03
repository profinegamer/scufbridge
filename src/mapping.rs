//! Pure input-mapping and filtering logic for the SCUF Envision Pro.
//!
//! No I/O lives in this module: everything here is a deterministic function
//! or a small state machine, so it can be unit-tested (and exercised from the
//! CLI via `scufbridge selftest`) without any hardware attached.
//!
//! The mappings in this file are adapted from Julian Cotto / Mozi's
//! "scuf-envision-pro-linux" community bridge, where they were proven on
//! real hardware.
//!
//! # The hardware quirk this module encodes
//!
//! The Envision Pro splits its inputs across two Linux interfaces and uses a
//! non-standard evdev axis layout:
//!
//! * evdev: buttons, both sticks, the D-pad, and the **L2** trigger
//! * hidraw: the **R2** trigger only, as a raw value inside HID report 6
//!
//! Physical evdev axes:
//!
//! * `ABS_X` / `ABS_Y`  — left stick (pass through, filtered)
//! * `ABS_Z`            — right stick X  -> virtual `ABS_RX`
//! * `ABS_RZ`           — right stick Y  -> virtual `ABS_RY`
//! * `ABS_RX`           — L2 trigger (0..1023) -> virtual `ABS_Z`
//! * `ABS_RY`           — noisy / unused, ignored completely
//! * `ABS_HAT0X/Y`      — D-pad -> virtual HAT axes **and** `BTN_DPAD_*`

// ---------------------------------------------------------------------------
// evdev event codes (linux/input-event-codes.h)
// ---------------------------------------------------------------------------

pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_ABS: u16 = 0x03;
pub const SYN_REPORT: u16 = 0x00;

pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_Z: u16 = 0x02;
pub const ABS_RX: u16 = 0x03;
pub const ABS_RY: u16 = 0x04;
pub const ABS_RZ: u16 = 0x05;
pub const ABS_HAT0X: u16 = 0x10;
pub const ABS_HAT0Y: u16 = 0x11;

pub const BTN_SOUTH: u16 = 0x130;
pub const BTN_EAST: u16 = 0x131;
pub const BTN_C: u16 = 0x132;
pub const BTN_NORTH: u16 = 0x133;
pub const BTN_WEST: u16 = 0x134;
pub const BTN_Z: u16 = 0x135;
pub const BTN_TL: u16 = 0x136;
pub const BTN_TR: u16 = 0x137;
pub const BTN_TL2: u16 = 0x138;
pub const BTN_TR2: u16 = 0x139;
pub const BTN_SELECT: u16 = 0x13a;
pub const BTN_START: u16 = 0x13b;
pub const BTN_MODE: u16 = 0x13c;
pub const BTN_THUMBL: u16 = 0x13d;
pub const BTN_THUMBR: u16 = 0x13e;

pub const BTN_DPAD_UP: u16 = 0x220;
pub const BTN_DPAD_DOWN: u16 = 0x221;
pub const BTN_DPAD_LEFT: u16 = 0x222;
pub const BTN_DPAD_RIGHT: u16 = 0x223;

/// Physical evdev button codes the Envision Pro can produce (used for
/// capability scoring during device detection).
pub const PHYSICAL_BUTTONS: &[u16] = &[
    BTN_SOUTH,
    BTN_EAST,
    BTN_NORTH,
    BTN_C,
    BTN_WEST,
    BTN_Z,
    BTN_TL,
    BTN_TR,
    BTN_TL2,
    BTN_TR2,
    BTN_SELECT,
    BTN_MODE,
];

/// Every button code the virtual device exposes: all remap targets plus the
/// four synthesised D-pad buttons.
pub const VIRTUAL_BUTTONS: &[u16] = &[
    BTN_SOUTH,    // A
    BTN_EAST,     // B
    BTN_WEST,     // X
    BTN_NORTH,    // Y
    BTN_TL,       // LB
    BTN_TR,       // RB
    BTN_SELECT,   // Back / View
    BTN_START,    // Menu
    BTN_MODE,     // Guide
    BTN_THUMBL,   // L3
    BTN_THUMBR,   // R3
    BTN_DPAD_UP,
    BTN_DPAD_DOWN,
    BTN_DPAD_LEFT,
    BTN_DPAD_RIGHT,
];

// ---------------------------------------------------------------------------
// Button remapping
// ---------------------------------------------------------------------------

/// Map a physical evdev button code to the virtual code to publish.
///
/// Returns `None` for codes that are not part of the virtual set — those
/// events are dropped.
pub fn remap_button(code: u16) -> Option<u16> {
    Some(match code {
        BTN_SOUTH => BTN_SOUTH, // A stays A
        BTN_EAST => BTN_EAST,   // B stays B
        BTN_NORTH => BTN_WEST,  // physical "north" is the X position
        BTN_C => BTN_NORTH,     // physical BTN_C is the Y position
        BTN_WEST => BTN_TL,     // physical "west" is LB
        BTN_Z => BTN_TR,        // physical BTN_Z is RB
        BTN_TR => BTN_START,    // physical TR is Menu/Start
        BTN_TL => BTN_SELECT,   // physical TL is Back/Select
        BTN_MODE => BTN_MODE,   // Guide stays Guide
        BTN_SELECT => BTN_MODE, // centre power button acts as Guide
        BTN_TL2 => BTN_THUMBL,  // L3
        BTN_TR2 => BTN_THUMBR,  // R3
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Stick filtering
// ---------------------------------------------------------------------------

/// Jitter suppression window for stick axes: a non-zero filtered value within
/// this distance of the last emitted value is suppressed.
pub const STICK_JITTER: i32 = 300;

/// Stateful filter for one stick axis.
///
/// * Deadzone: values with `abs(raw) < deadzone` collapse to 0. The default
///   deadzone of 800 clears the Envision Pro's measured resting noise floor.
/// * Jitter: a non-zero value within [`STICK_JITTER`] of the last emitted
///   value is suppressed.
/// * Repeated 0s are suppressed; a transition *to* 0 is always emitted.
#[derive(Debug, Default, Clone)]
pub struct StickFilter {
    last_emitted: Option<i32>,
}

impl StickFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a raw value; returns `Some(v)` if an event should be emitted.
    pub fn filter(&mut self, raw: i32, deadzone: i32) -> Option<i32> {
        let v = if raw.abs() < deadzone { 0 } else { raw };
        if let Some(last) = self.last_emitted {
            if v == 0 && last == 0 {
                return None; // repeated zero
            }
            if v != 0 && (v - last).abs() <= STICK_JITTER {
                return None; // jitter around the last emitted value
            }
        }
        self.last_emitted = Some(v);
        Some(v)
    }
}

// ---------------------------------------------------------------------------
// Simple emit-on-change filter (L2 trigger)
// ---------------------------------------------------------------------------

/// Emits a value only when it differs from the last emitted one.
#[derive(Debug, Default, Clone)]
pub struct ChangeFilter {
    last_emitted: Option<i32>,
}

impl ChangeFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn filter(&mut self, v: i32) -> Option<i32> {
        if self.last_emitted == Some(v) {
            None
        } else {
            self.last_emitted = Some(v);
            Some(v)
        }
    }
}

// ---------------------------------------------------------------------------
// R2 trigger (hidraw report 6)
// ---------------------------------------------------------------------------

/// HID report ID that carries the R2 trigger.
pub const R2_REPORT_ID: u8 = 0x06;
/// R2 raw-value calibration: at/below this is fully released.
pub const R2_REST: i32 = 48;
/// R2 raw-value calibration: at/above this is fully pressed.
pub const R2_FULL: i32 = 4080;
/// Minimum change in scaled units before a mid-range R2 update is emitted.
pub const R2_MIN_DELTA: i32 = 4;

/// Extract the raw 12-bit R2 value from a hidraw report.
///
/// The report must have ID `0x06` and at least 12 bytes; the value is the
/// little-endian u16 at bytes 10..11 masked to 12 bits (rest 0, full ≈ 4092).
pub fn parse_r2_report(report: &[u8]) -> Option<u16> {
    if report.len() < 12 || report[0] != R2_REPORT_ID {
        return None;
    }
    let raw = u16::from_le_bytes([report[10], report[11]]) & 0x0FFF;
    Some(raw)
}

/// Scale a raw 12-bit R2 value to the evdev trigger range 0..1023.
///
/// At/below the rest offset (48) the result is 0; at/above full-scale (4080)
/// it is 1023; linear in between.
pub fn scale_r2(raw: u16) -> i32 {
    let raw = raw as i32;
    if raw <= R2_REST {
        0
    } else if raw >= R2_FULL {
        1023
    } else {
        (raw - R2_REST) * 1023 / (R2_FULL - R2_REST)
    }
}

/// Stateful R2 emitter: applies change gating on top of [`scale_r2`] output.
///
/// Mid-range flutter is gated: a new value is emitted only when it differs
/// from the last emitted value by at least [`R2_MIN_DELTA`]. The rails (0 and
/// 1023) are always emitted when reached.
#[derive(Debug, Default, Clone)]
pub struct R2Filter {
    last_emitted: Option<i32>,
}

impl R2Filter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a raw 12-bit value; returns `Some(scaled)` if it should be emitted.
    pub fn filter_raw(&mut self, raw: u16) -> Option<i32> {
        let v = scale_r2(raw);
        if let Some(last) = self.last_emitted {
            if v == last {
                return None;
            }
            let is_rail = v == 0 || v == 1023;
            if !is_rail && (v - last).abs() < R2_MIN_DELTA {
                return None;
            }
        }
        self.last_emitted = Some(v);
        Some(v)
    }
}

// ---------------------------------------------------------------------------
// D-pad: HAT axes -> buttons
// ---------------------------------------------------------------------------

/// Tracks the D-pad state from `ABS_HAT0X` / `ABS_HAT0Y` values and produces
/// `BTN_DPAD_*` press/release transitions, including diagonals (two buttons
/// held at once) and releases back to centre.
#[derive(Debug, Default, Clone)]
pub struct DpadMapper {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
}

impl DpadMapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update the HAT position. `x` and `y` are each -1, 0 or 1
    /// (y = -1 is up, y = 1 is down). Returns the button events to emit as
    /// `(code, value)` pairs with value 1 = pressed, 0 = released.
    pub fn update(&mut self, x: i32, y: i32) -> Vec<(u16, i32)> {
        let new_up = y < 0;
        let new_down = y > 0;
        let new_left = x < 0;
        let new_right = x > 0;
        let mut out = Vec::new();
        let mut step = |old: bool, new: bool, code: u16| {
            if old != new {
                out.push((code, if new { 1 } else { 0 }));
            }
        };
        step(self.up, new_up, BTN_DPAD_UP);
        step(self.down, new_down, BTN_DPAD_DOWN);
        step(self.left, new_left, BTN_DPAD_LEFT);
        step(self.right, new_right, BTN_DPAD_RIGHT);
        self.up = new_up;
        self.down = new_down;
        self.left = new_left;
        self.right = new_right;
        out
    }
}

// ---------------------------------------------------------------------------
// Self-test vectors (shared by the unit tests and `scufbridge selftest`)
// ---------------------------------------------------------------------------

/// Run the built-in verification vectors, printing one PASS/FAIL line per
/// check plus a summary. Returns true when everything passed.
pub fn run_selftest() -> bool {
    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut check = |name: &str, ok: bool| {
        if ok {
            passed += 1;
            println!("PASS {}", name);
        } else {
            failed += 1;
            println!("FAIL {}", name);
        }
    };

    // -- button remap -------------------------------------------------------
    check("remap A (BTN_SOUTH->BTN_SOUTH)", remap_button(BTN_SOUTH) == Some(BTN_SOUTH));
    check("remap B (BTN_EAST->BTN_EAST)", remap_button(BTN_EAST) == Some(BTN_EAST));
    check("remap X (BTN_NORTH->BTN_WEST)", remap_button(BTN_NORTH) == Some(BTN_WEST));
    check("remap Y (BTN_C->BTN_NORTH)", remap_button(BTN_C) == Some(BTN_NORTH));
    check("remap LB (BTN_WEST->BTN_TL)", remap_button(BTN_WEST) == Some(BTN_TL));
    check("remap RB (BTN_Z->BTN_TR)", remap_button(BTN_Z) == Some(BTN_TR));
    check("remap Start (BTN_TR->BTN_START)", remap_button(BTN_TR) == Some(BTN_START));
    check("remap Select (BTN_TL->BTN_SELECT)", remap_button(BTN_TL) == Some(BTN_SELECT));
    check("remap Guide (BTN_MODE->BTN_MODE)", remap_button(BTN_MODE) == Some(BTN_MODE));
    check("remap power (BTN_SELECT->BTN_MODE)", remap_button(BTN_SELECT) == Some(BTN_MODE));
    check("remap L3 (BTN_TL2->BTN_THUMBL)", remap_button(BTN_TL2) == Some(BTN_THUMBL));
    check("remap R3 (BTN_TR2->BTN_THUMBR)", remap_button(BTN_TR2) == Some(BTN_THUMBR));
    check("remap drops unknown code 0x120", remap_button(0x120).is_none());
    check(
        "remap drops BTN_DPAD_UP (hat-synthesised)",
        remap_button(BTN_DPAD_UP).is_none(),
    );

    // -- report 6 parse -----------------------------------------------------
    let mut report = [0u8; 16];
    report[0] = 0x06;
    report[10] = 0x34;
    report[11] = 0x02;
    check("report6 parses raw value", parse_r2_report(&report) == Some(0x0234));
    let mut masked = [0u8; 12];
    masked[0] = 0x06;
    masked[10] = 0xFF;
    masked[11] = 0xFF;
    check("report6 masks to 12 bits", parse_r2_report(&masked) == Some(0x0FFF));
    let mut wrong_id = report;
    wrong_id[0] = 0x05;
    check("report6 rejects wrong report id", parse_r2_report(&wrong_id).is_none());
    check("report6 rejects short buffer", parse_r2_report(&report[..11]).is_none());
    check("report6 rejects empty buffer", parse_r2_report(&[]).is_none());

    // -- R2 scaling ---------------------------------------------------------
    check("r2 scale raw 0 -> 0", scale_r2(0) == 0);
    check("r2 scale at deadzone 48 -> 0", scale_r2(48) == 0);
    check("r2 scale midpoint 2064 -> 511", scale_r2(2064) == 511);
    check("r2 scale full 4080 -> 1023", scale_r2(4080) == 1023);
    check("r2 scale max raw 4095 -> 1023", scale_r2(4095) == 1023);

    // -- R2 emit gating -----------------------------------------------------
    let mut r2 = R2Filter::new();
    check("r2 first value emitted", r2.filter_raw(0) == Some(0));
    check("r2 repeat suppressed", r2.filter_raw(0).is_none());
    check("r2 jump emitted", r2.filter_raw(2064) == Some(511));
    check("r2 flutter <4 suppressed", r2.filter_raw(2072).is_none()); // scales to 513, delta 2
    check("r2 rail 1023 always emitted", r2.filter_raw(4092) == Some(1023));
    check("r2 rail 0 always emitted", r2.filter_raw(0) == Some(0));

    // -- stick filter -------------------------------------------------------
    let mut st = StickFilter::new();
    check("stick first zero emitted", st.filter(500, 800) == Some(0));
    check("stick repeated zero suppressed", st.filter(300, 800).is_none());
    check("stick deflection emitted", st.filter(5000, 800) == Some(5000));
    check("stick jitter within 300 suppressed", st.filter(5200, 800).is_none());
    check("stick move beyond jitter emitted", st.filter(5700, 800) == Some(5700));
    check("stick return to centre emitted", st.filter(100, 800) == Some(0));
    check("stick negative beyond deadzone emitted", st.filter(-20000, 800) == Some(-20000));
    check("stick deadzone 799 -> 0 emitted after deflection", st.filter(799, 800) == Some(0));
    check("stick deadzone edge 800 emitted", st.filter(800, 800) == Some(800));

    // -- D-pad mapper -------------------------------------------------------
    let mut dp = DpadMapper::new();
    check("dpad centre -> no events", dp.update(0, 0).is_empty());
    check(
        "dpad right press",
        dp.update(1, 0) == vec![(BTN_DPAD_RIGHT, 1)],
    );
    check(
        "dpad diagonal adds down",
        dp.update(1, 1) == vec![(BTN_DPAD_DOWN, 1)],
    );
    check(
        "dpad release to centre",
        dp.update(0, 0) == vec![(BTN_DPAD_DOWN, 0), (BTN_DPAD_RIGHT, 0)],
    );
    check(
        "dpad up-left diagonal",
        dp.update(-1, -1) == vec![(BTN_DPAD_UP, 1), (BTN_DPAD_LEFT, 1)],
    );
    check(
        "dpad slide left->up releases left only",
        dp.update(0, -1) == vec![(BTN_DPAD_LEFT, 0)],
    );
    check("dpad final release", dp.update(0, 0) == vec![(BTN_DPAD_UP, 0)]);

    println!("selftest: {} passed, {} failed", passed, failed);
    failed == 0
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_remap_table() {
        assert_eq!(remap_button(BTN_SOUTH), Some(BTN_SOUTH));
        assert_eq!(remap_button(BTN_EAST), Some(BTN_EAST));
        assert_eq!(remap_button(BTN_NORTH), Some(BTN_WEST));
        assert_eq!(remap_button(BTN_C), Some(BTN_NORTH));
        assert_eq!(remap_button(BTN_WEST), Some(BTN_TL));
        assert_eq!(remap_button(BTN_Z), Some(BTN_TR));
        assert_eq!(remap_button(BTN_TR), Some(BTN_START));
        assert_eq!(remap_button(BTN_TL), Some(BTN_SELECT));
        assert_eq!(remap_button(BTN_MODE), Some(BTN_MODE));
        assert_eq!(remap_button(BTN_SELECT), Some(BTN_MODE));
        assert_eq!(remap_button(BTN_TL2), Some(BTN_THUMBL));
        assert_eq!(remap_button(BTN_TR2), Some(BTN_THUMBR));
    }

    #[test]
    fn button_remap_drops_unknown() {
        assert_eq!(remap_button(0x120), None); // BTN_TRIGGER, not in the set
        assert_eq!(remap_button(BTN_DPAD_UP), None); // synthesised from HAT
        assert_eq!(remap_button(0x2c0), None);
    }

    #[test]
    fn every_remap_target_is_a_virtual_button() {
        for &phys in PHYSICAL_BUTTONS {
            let virt = remap_button(phys).expect("physical button must map");
            assert!(VIRTUAL_BUTTONS.contains(&virt), "target {:#x} not virtual", virt);
        }
    }

    #[test]
    fn report6_parse_ok() {
        let mut report = [0u8; 16];
        report[0] = 0x06;
        report[10] = 0x34;
        report[11] = 0x02;
        assert_eq!(parse_r2_report(&report), Some(0x0234));
    }

    #[test]
    fn report6_parse_masks_to_12_bits() {
        let mut report = [0u8; 12];
        report[0] = 0x06;
        report[10] = 0xFF;
        report[11] = 0xFF;
        assert_eq!(parse_r2_report(&report), Some(0x0FFF));
    }

    #[test]
    fn report6_parse_wrong_id() {
        let mut report = [0u8; 16];
        report[0] = 0x01;
        assert_eq!(parse_r2_report(&report), None);
    }

    #[test]
    fn report6_parse_short_buffer() {
        let report = [0x06u8; 11];
        assert_eq!(parse_r2_report(&report), None);
        assert_eq!(parse_r2_report(&[]), None);
    }

    #[test]
    fn r2_scaling_rails_and_deadzone() {
        assert_eq!(scale_r2(0), 0);
        assert_eq!(scale_r2(47), 0);
        assert_eq!(scale_r2(48), 0);
        assert_eq!(scale_r2(4080), 1023);
        assert_eq!(scale_r2(4092), 1023);
        assert_eq!(scale_r2(4095), 1023);
    }

    #[test]
    fn r2_scaling_midpoint() {
        // (2064 - 48) * 1023 / (4080 - 48) = 511 (integer division)
        assert_eq!(scale_r2(2064), 511);
        // Just above the deadzone the output is still ~0.
        assert_eq!(scale_r2(49), 0);
        // Monotonic across the range.
        let mut prev = -1;
        for raw in (48..=4080).step_by(64) {
            let v = scale_r2(raw as u16);
            assert!(v >= prev && (0..=1023).contains(&v));
            prev = v;
        }
    }

    #[test]
    fn r2_filter_gates_flutter_but_not_rails() {
        let mut f = R2Filter::new();
        assert_eq!(f.filter_raw(0), Some(0));
        assert_eq!(f.filter_raw(0), None);
        assert_eq!(f.filter_raw(2064), Some(511));
        assert_eq!(f.filter_raw(2072), None); // 513, delta 2 < 4
        assert_eq!(f.filter_raw(2200), Some(546)); // delta 35
        assert_eq!(f.filter_raw(4092), Some(1023)); // rail always emitted
        assert_eq!(f.filter_raw(4085), None); // 1023 still (saturated)
        assert_eq!(f.filter_raw(0), Some(0)); // rail always emitted
    }

    #[test]
    fn stick_deadzone() {
        let mut f = StickFilter::new();
        assert_eq!(f.filter(799, 800), Some(0));
        let mut g = StickFilter::new();
        assert_eq!(g.filter(-799, 800), Some(0));
        let mut h = StickFilter::new();
        assert_eq!(h.filter(800, 800), Some(800)); // 800 is NOT < 800
    }

    #[test]
    fn stick_jitter_suppression() {
        let mut f = StickFilter::new();
        assert_eq!(f.filter(10000, 800), Some(10000));
        assert_eq!(f.filter(10200, 800), None); // within 300
        assert_eq!(f.filter(10300, 800), None); // exactly 300 away
        assert_eq!(f.filter(10301, 800), Some(10301)); // beyond the window
    }

    #[test]
    fn stick_repeated_zero_suppressed_but_transition_emitted() {
        let mut f = StickFilter::new();
        assert_eq!(f.filter(0, 800), Some(0));
        assert_eq!(f.filter(0, 800), None);
        assert_eq!(f.filter(400, 800), None); // still in deadzone -> zero
        assert_eq!(f.filter(9000, 800), Some(9000));
        assert_eq!(f.filter(0, 800), Some(0)); // transition to zero emitted
        assert_eq!(f.filter(0, 800), None);
    }

    #[test]
    fn dpad_press_release_and_diagonals() {
        let mut d = DpadMapper::new();
        assert!(d.update(0, 0).is_empty());
        assert_eq!(d.update(1, 0), vec![(BTN_DPAD_RIGHT, 1)]);
        assert_eq!(d.update(1, 1), vec![(BTN_DPAD_DOWN, 1)]); // diagonal
        assert_eq!(d.update(1, 0), vec![(BTN_DPAD_DOWN, 0)]);
        assert_eq!(d.update(0, 0), vec![(BTN_DPAD_RIGHT, 0)]);
        assert_eq!(
            d.update(-1, -1),
            vec![(BTN_DPAD_UP, 1), (BTN_DPAD_LEFT, 1)]
        );
        assert_eq!(
            d.update(0, 0),
            vec![(BTN_DPAD_UP, 0), (BTN_DPAD_LEFT, 0)]
        );
        assert!(d.update(0, 0).is_empty());
    }

    #[test]
    fn selftest_vectors_pass() {
        // The CLI selftest prints lines; just assert the boolean here.
        // (Output is captured by the test harness.)
        assert!(run_selftest());
    }
}
