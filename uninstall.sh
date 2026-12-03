#!/usr/bin/env bash
# scufbridge uninstaller — reverses install.sh. Idempotent.
set -uo pipefail

echo "==> Stopping and removing the systemd user service..."
systemctl --user disable --now scufbridge.service 2>/dev/null || true
rm -f "$HOME/.config/systemd/user/scufbridge.service"
systemctl --user daemon-reload

echo "==> Removing the udev rule (sudo)..."
sudo rm -f /etc/udev/rules.d/99-scufbridge.rules
sudo udevadm control --reload-rules

echo "==> Removing the SDL entry from /etc/environment (sudo)..."
if grep -q '^SDL_GAMECONTROLLER_IGNORE_DEVICES=' /etc/environment 2>/dev/null; then
    sudo sed -i '/^SDL_GAMECONTROLLER_IGNORE_DEVICES=/d' /etc/environment
    echo "    Removed. (Your session keeps the variable until next login.)"
else
    echo "    Not present, nothing to do."
fi

echo "==> Removing the binary (sudo)..."
sudo rm -f /usr/local/bin/scufbridge

echo "Done. scufbridge is uninstalled."
