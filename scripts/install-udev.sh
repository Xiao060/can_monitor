#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RULE_SRC="$SCRIPT_DIR/../docs/udev/99-can-monitor.rules"
RULE_DST="/etc/udev/rules.d/99-can-monitor.rules"

if [[ ! -f "$RULE_SRC" ]]; then
  echo "Error: cannot find $RULE_SRC" >&2
  exit 1
fi

echo "Installing CAN Monitor (TOSUN TSMaster / Armfly H7-TOOL / ZQWL) udev rules to $RULE_DST (requires sudo)..."
sudo install -Dm644 "$RULE_SRC" "$RULE_DST"
sudo udevadm control --reload-rules
sudo udevadm trigger

# Add current user to serial group if present (Arch uses uucp, Debian/Ubuntu uses dialout)
for grp in uucp dialout; do
  if getent group "$grp" >/dev/null 2>&1; then
    if ! id -nG "$USER" | grep -qw "$grp"; then
      echo "Adding $USER to group '$grp'..."
      sudo usermod -aG "$grp" "$USER"
    fi
  fi
done

echo "Done! Please unplug and replug your CAN analyzer."
