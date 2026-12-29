#!/usr/bin/env bash
# Exercise the dropdown's pipe to the camera core under the real Quickshell,
# with the simulated camera and without loading the user's shell.
set -euo pipefail
widget=$1
core=$2
quickshell=$3
root=$(mktemp -d)
pid=
stop() {
  if [[ -n $pid ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=
  fi
}
trap 'stop; rm -r -- "$root"' EXIT
revision=$(grep -Eo 'widget-[a-f0-9]{16}' "$widget/manifest.json" | head -1)
mkdir -p "$root/config" "$root/runtime" "$root/home" "$root/bin" "$root/empty"
chmod 700 "$root/runtime"
cp -R "$widget/$revision/Session.qml" "$widget/$revision/ui" "$root/config/"
ln -s "$(realpath "$core")" "$root/bin/venusctl"
cat > "$root/config/shell.qml" <<'QML'
import QtQuick
import Quickshell

ShellRoot {
    QtObject { id: strings; function t(text) { return text } }
    Session {
        id: backend
        demoMode: true
        property int step: 0
        property double asked: 0
        // Opened, closed and opened again before the shell has started anything.
        Component.onCompleted: {
            asked = Date.now()
            begin()
            end()
            begin()
        }
        // Act on a state once every binding has followed it.
        onValuesChanged: Qt.callLater(advance)
        function advance() {
            if (values.seq !== sequence || busy) return
            if (step === 0 && online) {
                step = 1
                console.log("SESSION online", demo, controls.zoom.cur)
                setValue("zoom", 2)
            } else if (step === 1) {
                step = 2
                console.log("SESSION zoom", controls.zoom.cur, canUndo)
                send("start")
            } else if (step === 5 && details.microphone) {
                step = 6
                console.log("SESSION details", details.microphone.level, controls.zoom.cur)
                end()
            }
        }
        onFrame: url => {
            if (step !== 2 || !url.startsWith("data:image/jpeg;base64,")) return
            step = 3
            console.log("SESSION picture")
            end()
        }
        onRunningChanged: if (!running) Qt.callLater(next)
        function next() {
            if (step === 3) {
                step = 4
                console.log("SESSION closed")
                // Opened and closed again at once, as a second click does.
                begin()
                end()
            } else if (step === 4) {
                step = 5
                console.log("SESSION dropped")
                // What is asked of a session on its way waits for it.
                begin()
                readDetails()
            } else if (step === 6) {
                step = 7
                console.log("SESSION done")
            }
        }
        onFailedChanged: Qt.callLater(() => {
            if (failed) console.log("SESSION failed:", error, Date.now() - asked < 2500 ? "at once" : "late")
        })
    }
}
QML
start() {
  env -i HOME="$root/home" XDG_CONFIG_HOME="$root/home/.config" XDG_RUNTIME_DIR="$root/runtime" PATH="$1" \
    QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software "$quickshell" -p "$root/config" --no-color > "$root/log" 2>&1 &
  pid=$!
}
expect() {
  for attempt in {1..200}; do
    if grep -q "SESSION $1\$" "$root/log"; then return; fi
    sleep .04
  done
  cat "$root/log" >&2
  exit 1
}
start "$root/bin"
expect 'online true 1'
expect 'zoom 2 true'
expect 'picture'
expect 'closed'
# A core started and stopped in one breath goes too, and the next opening
# has a camera of its own: no leftover answers for it.
expect 'dropped'
expect 'details 75 1'
expect 'done'
if grep -q 'SESSION failed' "$root/log"; then
  cat "$root/log" >&2
  exit 1
fi
# The core has gone with the dropdown: nothing is left running.
for attempt in {1..50}; do
  pgrep -P "$pid" >/dev/null || break
  sleep .04
done
if pgrep -P "$pid" >/dev/null; then
  pgrep -a -P "$pid" >&2
  exit 1
fi
stop

# Without the core the dropdown says so, and does not wait to.
start "$root/empty"
expect 'failed: Camera controls unavailable. Press R to retry. at once'
kill -0 "$pid"
