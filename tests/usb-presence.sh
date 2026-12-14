#!/usr/bin/env bash
# Exercise the real Quickshell delegate without loading the user's shell or USB devices.
set -euo pipefail
root=$(mktemp -d)
pid=
cleanup() {
  if [[ -n $pid ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -r -- "$root"
}
trap cleanup EXIT
seat=$root/run/udev/tags/seat
mkdir -p "$seat" "$root/config" "$root/runtime"
chmod 700 "$root/runtime"
cp "$1" "$root/config/UsbPresence.qml"
cat > "$root/config/shell.qml" <<'EOF'
import QtQuick
import Quickshell

ShellRoot {
    UsbPresence {
        rootPath: Quickshell.env("USB_TEST_ROOT")
        onConnectedChanged: console.log("PRESENCE", connected)
    }
}
EOF
attach() {
  local path="$root/sys/dev/char/189:$1"
  mkdir -p "$path"
  printf 'DEVTYPE=usb_device\nPRODUCT=%s/102\nBUSNUM=005\n' "$2" > "$path/uevent"
  touch "$seat/c189:$1"
}
detach() { unlink "$seat/c189:$1"; }
expect() {
  for attempt in {1..75}; do
    if [[ $(grep -c 'PRESENCE' "$root/log" || true) == "$1" ]] &&
       grep 'PRESENCE' "$root/log" | tail -1 | grep -q "PRESENCE $2$"; then
      return
    fi
    sleep .04
  done
  cat "$root/log" >&2
  exit 1
}
attach 10 3547/5011
attach 11 3547/501
unset WAYLAND_DISPLAY DISPLAY
XDG_RUNTIME_DIR="$root/runtime" USB_TEST_ROOT="$root" QT_QPA_PLATFORM=offscreen \
  QT_QUICK_BACKEND=software "$2" -p "$root/config" --no-color > "$root/log" 2>&1 &
pid=$!
expect 1 true
# An unrelated change must not briefly close an active panel.
attach 12 abcd/501
sleep .45
detach 11
expect 2 false
attach 14 3547/0501
expect 3 true
detach 14
expect 4 false
