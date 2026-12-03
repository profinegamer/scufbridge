#!/usr/bin/env bash
# scufbridge installer (Arch Linux focused, idempotent — safe to re-run).
#
#   1. Builds the release binary and installs it to /usr/local/bin
#   2. Installs the udev rule granting your user access to the controller
#   3. Adds the SDL ignore-devices entry to /etc/environment (once)
#   4. Installs + enables the systemd USER service
#
# sudo is used only for the system-level steps (2 and the binary copy).
set -euo pipefail
cd "$(dirname "$0")"

SDL_LINE='SDL_GAMECONTROLLER_IGNORE_DEVICES=0x2e95/0x434d,0x2e95/0x434e,0x1b1c/0x3a05,0x1b1c/0x3a06'

echo "==> [1/4] Building scufbridge (release)..."
cargo build --release

echo "==> [2/4] Installing binary to /usr/local/bin (sudo)..."
sudo install -Dm755 target/release/scufbridge /usr/local/bin/scufbridge

echo "==> Installing udev rules to /etc/udev/rules.d/ (sudo)..."
sudo install -Dm644 99-scufbridge.rules /etc/udev/rules.d/99-scufbridge.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=input --subsystem-match=hidraw || true

echo "==> [3/4] SDL ignore-devices entry in /etc/environment..."
if grep -q '^SDL_GAMECONTROLLER_IGNORE_DEVICES=' /etc/environment 2>/dev/null; then
    echo "    Already present, leaving /etc/environment untouched."
else
    echo "$SDL_LINE" | sudo tee -a /etc/environment >/dev/null
    echo "    Added. (Takes effect at next login.)"
fi

echo "==> [4/4] Installing systemd user service..."
mkdir -p "$HOME/.config/systemd/user"
install -Dm644 scufbridge.service "$HOME/.config/systemd/user/scufbridge.service"
systemctl --user daemon-reload
systemctl --user enable --now scufbridge.service

echo
echo "Done. Plug in the controller (or its dongle) and check:"
echo "  scufbridge list"
echo "  systemctl --user status scufbridge"
echo "The virtual pad appears as \"Virtual SCUF Envision Pro\" in your games."
