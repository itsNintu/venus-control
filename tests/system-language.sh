#!/usr/bin/env bash
# What the system says of a failure reaches the user in their own language,
# as it did from the Qt app. This needs the C library's German messages and
# is skipped where they are not installed.
set -euo pipefail
core=$1
[[ -r /usr/share/locale/de/LC_MESSAGES/libc.mo ]] || exit 77
command -v localedef >/dev/null || exit 77
root=$(mktemp -d)
trap 'rm -r -- "$root"' EXIT
mkdir -p "$root/locale" "$root/home" "$root/config"
localedef -i de_DE -f UTF-8 "$root/locale/de_DE.UTF-8" >/dev/null 2>&1 || true
[[ -d $root/locale/de_DE.UTF-8 ]] || exit 77
# The settings folder is a file here, so no preset in it can be opened.
: > "$root/config/venus"
said() {
  env -i HOME="$root/home" XDG_CONFIG_HOME="$root/config" LOCPATH="$root/locale" LANG="$1" \
    "$core" load 1 --demo 2>&1 || true
}
english=$(said C.UTF-8)
german=$(said de_DE.UTF-8)
if [[ $english != "Not a directory" || $german != "Ist kein Verzeichnis" ]]; then
  printf 'C.UTF-8: %s\nde_DE.UTF-8: %s\n' "$english" "$german" >&2
  exit 1
fi
