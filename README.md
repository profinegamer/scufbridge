# scufbridge

A compatibility layer that makes the **SCUF Envision Pro** controller work
properly on Linux (built for Arch, should work on any modern distro).

🤖 Completely vibe coded

## Why this exists

The Envision Pro is officially a Windows-only controller: SCUF supports it
through Corsair iCUE, which doesn't exist for Linux. The hardware does show
up when you plug it into a Linux machine — but what you get is broken in
three ways:

1. **The inputs are split across two devices.** Buttons, both sticks, the
   D-pad and the L2 trigger arrive on an *evdev* node, but the R2 trigger
   only exists as a raw value buried in HID report 6 on a separate *hidraw*
   node. Most games never see R2 at all.
2. **The evdev axis layout is non-standard.** The right stick is on
   `ABS_Z`/`ABS_RZ`, L2 is on `ABS_RX`, and `ABS_RY` is pure noise. Games
   reading the raw device get a scrambled controller.
3. **The buttons are shuffled** relative to a standard Xbox-style pad.

scufbridge fixes all three: it reads both interfaces, translates every
input, grabs the physical device so games don't see double input, and
republishes everything as one clean virtual gamepad —
**"Virtual SCUF Envision Pro"** — via uinput, with an Xbox 360-class USB
identity (045e:02ea) so games and SDL treat it like a standard controller.

The input mappings are adapted from Julian Cotto / Mozi's
"scuf-envision-pro-linux" community bridge, where they were worked out and
proven on real hardware.

## Supported hardware

| Model | Connection | USB ID |
|---|---|---|
| Envision Pro V1 | wireless dongle | `2e95:434d` |
| Envision Pro V1 | wired | `2e95:434e` |
| Envision Pro V2 | wireless | `1b1c:3a05` |
| Envision Pro V2 | wired | `1b1c:3a06` |

## Install (Arch)

```sh
./install.sh
```

The script is idempotent and prints each step. It:

1. builds the release binary and installs it to `/usr/local/bin`,
2. installs a udev rule (`TAG+="uaccess"`) so your user can open the
   controller's evdev/hidraw nodes,
3. appends `SDL_GAMECONTROLLER_IGNORE_DEVICES=0x2e95/0x434d,0x2e95/0x434e,0x1b1c/0x3a05,0x1b1c/0x3a06`
   to `/etc/environment` (once) so SDL games ignore the raw, scrambled
   physical device and only see the virtual pad,
4. installs and enables a systemd **user** service (`scufbridge.service`,
   `Restart=on-failure`, so unplug/replug just works).

Then plug the controller in and check `scufbridge list`. Log out and back in
once so the `/etc/environment` change takes effect.

Remove everything with `./uninstall.sh`. A `PKGBUILD` is included if you'd
rather build a local pacman package (`makepkg -si`).

## Usage

```
scufbridge run [--deadzone <n>] [--evdev <path>] [--hidraw <path>]
scufbridge list       # show detected evdev + hidraw candidates
scufbridge probe      # dump raw evdev events + hidraw reports (for debugging)
scufbridge selftest   # run the built-in mapping/filter test vectors
```

Device paths can also be forced with the `SCUF_EVDEV_PATH` and
`SCUF_HIDRAW_PATH` environment variables. The default stick deadzone is
800 (the controller's measured resting noise floor); raise it if your pad
drifts, e.g. `scufbridge run --deadzone 1200` or by editing the service.

## How the mapping works

### Axes

| Physical source | Virtual output | Notes |
|---|---|---|
| evdev `ABS_X` / `ABS_Y` | `ABS_X` / `ABS_Y` | left stick, deadzone + jitter filtered |
| evdev `ABS_Z` | `ABS_RX` | right stick X |
| evdev `ABS_RZ` | `ABS_RY` | right stick Y |
| evdev `ABS_RX` (0..1023) | `ABS_Z` | L2 trigger, emitted on change |
| hidraw report 6, bytes 10..11 & 0x0FFF | `ABS_RZ` (0..1023) | R2 trigger, scaled (rest 48, full 4080) |
| evdev `ABS_RY` | — | noisy/unused, ignored |
| evdev `ABS_HAT0X/Y` | `ABS_HAT0X/Y` **and** `BTN_DPAD_*` | both representations published |

Stick filtering: deadzone 800 (values below it read as 0), plus jitter
suppression — a non-zero value within 300 of the last emitted one is
dropped, and repeated 0s are dropped. R2 additionally gates mid-range
flutter (changes smaller than 4 are held back; the 0 and 1023 rails are
always emitted immediately).

### Buttons

| Physical (evdev) | Virtual | Pad label |
|---|---|---|
| `BTN_SOUTH` | `BTN_SOUTH` | A |
| `BTN_EAST` | `BTN_EAST` | B |
| `BTN_NORTH` | `BTN_WEST` | X |
| `BTN_C` | `BTN_NORTH` | Y |
| `BTN_WEST` | `BTN_TL` | LB |
| `BTN_Z` | `BTN_TR` | RB |
| `BTN_TL` | `BTN_SELECT` | Back / View |
| `BTN_TR` | `BTN_START` | Menu |
| `BTN_MODE` | `BTN_MODE` | Guide |
| `BTN_SELECT` | `BTN_MODE` | centre power button = Guide |
| `BTN_TL2` | `BTN_THUMBL` | L3 |
| `BTN_TR2` | `BTN_THUMBR` | R3 |

Any button code outside this table is dropped.

## Honest limits (v0.1.0)

- **Back paddles and G-keys are not mapped.** In v0.1.0 they are configured
  through the controller's own onboard profiles (set them up in iCUE on
  Windows once; the profiles live on the controller). Run
  `scufbridge probe` and press them — any codes they emit are printed raw,
  which is how support for them can be added in a future version.
- **No RGB control, no iCUE profiles, no remapping UI.** This is a bridge,
  not an iCUE replacement.
- **Not yet tested on real hardware.** The mapping/filter logic is
  unit-tested (`cargo test`, and `scufbridge selftest` runs the same
  vectors) and the mappings come from a community bridge proven on the real
  controller — but this Rust implementation itself has only been verified on
  a machine with no controller attached. The first real-hardware run is the
  real test; `scufbridge list` and `scufbridge probe` are the tools to
  check what your unit actually reports.

## Development

```sh
cargo build --release
cargo test
./target/release/scufbridge selftest
```

The translation logic lives in `src/mapping.rs` as pure, I/O-free functions
and state machines; device discovery is in `src/detect.rs`, the uinput
virtual pad in `src/uinput.rs`, and the CLI/event loop in `src/main.rs`.
Only the `libc` crate is used — evdev, hidraw and uinput are driven through
raw file descriptors and ioctls.

## License

MIT — see [LICENSE](LICENSE).
