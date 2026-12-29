#!/bin/bash
# Run every installation operation inside a throwaway home against a fake
# Omarchy IPC client. A test must never talk to a real desktop.
set -euo pipefail
if (( EUID == 0 )); then exit 77; fi
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
unset OMARCHY_PATH HYPRLAND_INSTANCE_SIGNATURE WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS DESTDIR
export HOME="$scratch/home with spaces"
export XDG_STATE_HOME="$HOME/.local/state" XDG_CONFIG_HOME="$HOME/.config" XDG_RUNTIME_DIR="$scratch/runtime"
export PATH="$scratch/stub:/usr/bin:/bin"
mkdir -p "$scratch/stub" "$HOME/.local/bin" "$XDG_RUNTIME_DIR"
prefix="$HOME/.local"
link="$HOME/.config/omarchy/plugins/venus.control"
installed="$prefix/share/venus/venus.control"
# A build is driven through the core, which owns the bar commands. An
# installed tree is driven through the launcher, as a user types them.
venus="$prefix/bin/venusctl"
mkdir -p "$HOME/.config/omarchy/plugins"
echo '{"bar":{"layout":{"right":[{"id":"unrelated"}]}}}' >"$HOME/.config/omarchy/shell.json"
cp "$HOME/.config/omarchy/shell.json" "$scratch/original"
cat >"$scratch/stub/omarchy" <<'EOF'
#!/bin/bash
set -euo pipefail
echo "$*" >> "$HOME/log"
link="$HOME/.config/omarchy/plugins/venus.control"
case "$1 $2" in
  'plugin list')
    if [[ -e "$HOME/unavailable" ]]; then exit 1; fi
    if ! [[ -f "$link/manifest.json" ]]; then
      echo '[]'
    elif [[ -e "$HOME/enabled" ]]; then
      echo '[{"id":"venus.control","enabled":true}]'
    else
      echo '[{"id":"venus.control","enabled":false}]'
    fi ;;
  'plugin validate')
    entry=$(sed -nE 's|.*"barWidget" *: *"(widget-[a-f0-9]{16}/Panel.qml)".*|\1|p' "$3/manifest.json")
    [[ -n "$entry" && -f "$3/$entry" ]]
    dir="$3/${entry%/*}"
    [[ -f "$dir/Session.qml" && -f "$dir/UsbPresence.qml" && -f "$dir/i18n/en.json" ]]
    [[ -f "$dir/ui/CameraPanel.qml" && -f "$dir/ui/Client.qml" && -f "$dir/ui/Preview.qml" && -f "$dir/ui/Model.js" ]]
    [[ ! -e "$dir/Main.qml" && ! -e "$dir/ui/Main.qml" ]] ;;
  'bar put')
    [[ "$*" == 'bar put venus.control --section right --before omarchy.audio' ]]
    [[ -L "$link" && -f "$link/manifest.json" ]]
    if [[ ! -e "$HOME/refuse" ]]; then touch "$HOME/enabled"; fi ;;
  'plugin disable') [[ "$3" == venus.control ]]; rm -f "$HOME/enabled" ;;
  *) exit 2 ;;
esac
EOF
cat >"$scratch/stub/omarchy-shell" <<'EOF'
#!/bin/bash
set -eu
[[ "$*" == 'shell rescanPlugins' ]]
echo "$*" >> "$HOME/log"
EOF
chmod +x "$scratch"/stub/*
if [[ "${3:-}" == --cmake ]]; then
  DESTDIR="$scratch/package" cmake --install "$1" --prefix "$prefix" >/dev/null
  [[ -e "$scratch/package$installed/manifest.json" && ! -e "$link" && ! -e "$HOME/log" ]]
  cmake --install "$1" --prefix "$scratch/system" >/dev/null
  [[ -e "$scratch/system/share/venus/venus.control/manifest.json" && ! -e "$link" && ! -e "$HOME/log" ]]
  cmake --install "$1" --prefix "$prefix" >/dev/null
  venus="$prefix/bin/venus"
else
  cp "$1" "$venus"
  mkdir -p "$prefix/share/venus"
  cp -R "$2" "$installed"
  # An unattended build or unavailable desktop must be safe to retry.
  touch "$HOME/unavailable"
  if "$venus" bar setup 2>/dev/null; then exit 1; fi
  [[ ! -e "$link" ]]
  rm "$HOME/unavailable"
  touch "$HOME/refuse"
  if "$venus" bar setup 2>/dev/null; then exit 1; fi
  [[ ! -e "$HOME/enabled" ]]
  rm "$HOME/refuse"
  "$venus" bar setup
fi
[[ -L "$link" && "$(readlink "$link")" == "$installed" && -e "$HOME/enabled" ]]
[[ -s "$XDG_STATE_HOME/venus/omarchy-bar" ]]
cp "$HOME/log" "$scratch/first"
if [[ "${3:-}" == --cmake ]]; then cmake --install "$1" --prefix "$prefix" >/dev/null; fi
"$venus" bar setup
cmp "$HOME/log" "$scratch/first"
# A linked pre-1.3.1 widget may still be cached in a running shell. Adopt
# the new URL with one rescan, without moving it back to the default slot.
marker="$XDG_STATE_HOME/venus/omarchy-bar"
echo installed > "$marker"
: > "$HOME/log"
"$venus" bar setup
grep -Eq '^widget-[a-f0-9]{16}/Panel.qml$' "$marker"
[[ $(grep -c '^shell rescanPlugins$' "$HOME/log") == 1 ]]
if grep -q '^bar put' "$HOME/log"; then exit 1; fi
cp "$HOME/log" "$scratch/upgrade"
"$venus" bar setup
cmp "$HOME/log" "$scratch/upgrade"
# Keep a user's subsequent disabled state. Re-enable only on request.
rm "$HOME/enabled"
printf 'installed\nwidget-deadbeefdeadbeef/Panel.qml\n' >"$marker"
touch "$HOME/unavailable"
if "$venus" bar setup 2>/dev/null; then exit 1; fi
grep -q deadbeef "$marker"
rm "$HOME/unavailable"
"$venus" bar setup
[[ $(grep -c '^shell rescanPlugins$' "$HOME/log") == 2 ]]
[[ ! -e "$HOME/enabled" ]]
"$venus" bar install --json | grep -q '"installed":true'
[[ -e "$HOME/enabled" ]]
"$venus" bar remove --json | grep -q '"installed":false'
[[ ! -e "$HOME/enabled" && ! -L "$link" && -f "$installed/manifest.json" ]]
"$venus" bar setup
[[ ! -L "$link" ]]
# Refuse to touch somebody else's directory and symlink, even if dangling.
mkdir "$link"
echo 'untouched' >"$link/notes"
if "$venus" bar install 2>/dev/null; then exit 1; fi
if "$venus" bar remove 2>/dev/null; then exit 1; fi
grep -q 'untouched' "$link/notes"
mv "$link" "$scratch/unrelated"
ln -s "$scratch/missing" "$link"
if "$venus" bar remove 2>/dev/null; then exit 1; fi
[[ -L "$link" ]]
cmp "$HOME/.config/omarchy/shell.json" "$scratch/original"
