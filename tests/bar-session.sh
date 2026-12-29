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
cp -R "$widget/$revision/"{Session.qml,Lines.qml,ui} "$root/config/"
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
stop

# A broken core must not fill the shell's memory, keep the dropdown waiting or
# stay behind. Each of these stands in for one, all under shells of their own.
# They repeat what the real one says once it has saved this preset.
coproc core { env -i HOME="$root/home" "$root/bin/venusctl" demo; }
while read -r -t 10 state <&"${core[0]}"; do
  case $state in
    *[^\ -~]*) echo 'The session wrote more than ASCII.' >&2; exit 1 ;;
    *'"online":true'*'"seq":0'*) echo '{"seq":1,"op":"save","slot":1,"name":"Büro 😀","replace":false}' >&"${core[1]}" ;;
    *'B\u00fcro \ud83d\ude00'*) break ;;
  esac
done
echo close >&"${core[1]}"
printf '%s\n' "$state" > "$root/state"
grep -qF 'B\u00fcro \ud83d\ude00' "$root/state"
mkdir "$root/broken"
cp -R "$root/config/"{Session.qml,Lines.qml,ui} "$root/broken/"
cat > "$root/broken/shell.qml" <<'QML'
import QtQuick
import Quickshell

ShellRoot {
    QtObject { id: strings; function t(text) { return text } }
    Session {
        id: backend
        property double asked: Date.now()
        property int answers: 0
        Component.onCompleted: begin()
        onConnectedChanged: if (connected) Qt.callLater(advance)
        function advance() {
            console.log("SESSION answer", ++answers, presets[0])
            // Close it and open it again before it has gone.
            if (Quickshell.env("REOPEN") && answers === 1) { end(); begin() }
            else if (Quickshell.env("EDIT")) setValue("zoom", 2)
        }
        onFailedChanged: if (failed) console.log("SESSION failed", Date.now() - asked < 2500 ? "at once" : "in time")
        onRunningChanged: if (!running) console.log("SESSION gone")
    }
}
QML
broken() {
  local name=$1 shell log=$root/$1.log line
  mkdir -p "$root/$name.bin" "$root/$name.run"
  chmod 700 "$root/$name.run"
  { echo '#!/bin/bash'; cat; } > "$root/$name.bin/venusctl"
  chmod +x "$root/$name.bin/venusctl"
  : > "$log"
  env -i HOME="$root/home" XDG_RUNTIME_DIR="$root/$name.run" PATH="$root/$name.bin" STATE="$root/state" REOPEN="${REOPEN-}" EDIT="${EDIT-}" \
    QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software "$quickshell" -p "$root/broken" --no-color > "$log" 2>&1 &
  shell=$!
  shift
  for line; do
    for attempt in {1..400}; do
      if grep -q "SESSION $line\$" "$log"; then continue 2; fi
      sleep .04
    done
    echo "$name: no '$line'" >&2
    cat "$log" >&2
    pkill -KILL -P "$shell" || true
    kill -KILL "$shell"
    return 1
  done
  # What is still there is the helper which was opened last, if any.
  pkill -KILL -P "$shell" || true
  kill "$shell"
  wait "$shell" 2>/dev/null || true
}
# A line without an end.
broken flood 'failed at once' 'gone' <<'SH' &
exec /usr/bin/tr '\0' x < /dev/zero
SH
flood=$!
# A state in pieces, then half of another.
broken stall 'answer 1 Büro 😀' 'failed in time' 'gone' <<'SH' &
state=$(< "$STATE")
for ((at = 0; at < ${#state}; at += 97)); do printf %s "${state:at:97}"; done
printf '\n{"seq":'
exec /usr/bin/sleep 60
SH
stall=$!
# One state, and then no answer to anything.
EDIT=1 broken silent 'answer 1 Büro 😀' 'failed in time' 'gone' <<'SH' &
/usr/bin/cat "$STATE"
exec /usr/bin/sleep 60
SH
silent=$!
# Deaf to "close" and to being told to stop.
REOPEN=1 broken deaf 'answer 1 Büro 😀' 'gone' 'answer 2 Büro 😀' <<'SH' &
trap '' TERM
/usr/bin/cat "$STATE"
exec /usr/bin/sleep 60
SH
deaf=$!
status=0
for case in "$flood" "$stall" "$silent" "$deaf"; do wait "$case" || status=1; done
exit $status
