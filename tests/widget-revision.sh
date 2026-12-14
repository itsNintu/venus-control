#!/bin/bash
# A running Omarchy shell can keep QML components compiled for the same
# URL. Check the installed entry path changes even for a nested UI edit.
set -euo pipefail
scratch=$(mktemp -d)
trap 'rm -r -- "$scratch"' EXIT
project="$scratch/venus"
build="$scratch/build"
mkdir "$project"
cp -R "$1"/{CMakeLists.txt,src,share,tests} "$project/"
cmake_bin=$2

# Configure from outside the source tree, as a package builder or IDE can.
cd "$scratch"
entry_point() {
  "$cmake_bin" -S "$project" -B "$build" >&2 || return 1
  grep -Eo 'widget-[a-f0-9]{16}/Panel.qml' "$build/venus.control/manifest.json"
}
original=$(entry_point)
[[ -f "$build/venus.control/$original" ]]
for file in src/CameraPanel.qml src/Pixelarticons.js share/venus.control/Panel.qml share/venus.control/UsbPresence.qml share/venus.control/Model.js src/i18n/en.json; do
  cp "$project/$file" prior
  printf '\n' >>"$project/$file"
  changed=$(entry_point)
  [[ "$changed" != "$original" && -f "$build/venus.control/$changed" ]]
  mv prior "$project/$file"
done
# Identical inputs, including a desktop-only edit, reuse the original URL.
printf '\n' >>"$project/src/Main.qml"
[[ $(entry_point) == "$original" ]]
