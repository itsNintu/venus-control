#!/bin/bash
# A running Omarchy shell can keep QML components compiled for the same
# URL. Check the staged entry path changes even for a nested UI edit.
set -euo pipefail
scratch=$(mktemp -d)
trap 'rm -r -- "$scratch"' EXIT
project="$scratch/venus"
staged="$scratch/venus.control"
mkdir "$project"
cp -R "$1"/{bin,src,share} "$project/"

# Stage from outside the source tree, as a package builder or IDE can.
cd "$scratch"
entry_point() {
  "$project/bin/stage-panel" "$staged" >&2 || return 1
  grep -Eo 'widget-[a-f0-9]{16}/Panel.qml' "$staged/manifest.json"
}
original=$(entry_point)
[[ -f "$staged/$original" ]]
for file in src/ui/CameraPanel.qml src/ui/Pixelarticons.js src/ui/Model.js src/ui/Client.qml share/venus.control/Panel.qml share/venus.control/UsbPresence.qml share/venus.control/Session.qml src/i18n/en.json; do
  cp "$project/$file" prior
  printf '\n' >>"$project/$file"
  changed=$(entry_point)
  [[ "$changed" != "$original" && -f "$staged/$changed" ]]
  # Only the revision the manifest names is kept.
  [[ $(find "$staged" -maxdepth 1 -name 'widget-*' | wc -l) == 1 ]]
  mv prior "$project/$file"
done
# Identical inputs, including a desktop-only edit, reuse the original URL.
printf '\n' >>"$project/src/Main.qml"
[[ $(entry_point) == "$original" ]]
