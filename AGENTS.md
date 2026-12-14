# Working on Venus Control

Venus Control is a native Linux app for the Hollyland VenusLiv Air. The C++17 backend, Qt 6 desktop panel, CLI and optional Omarchy dropdown build from this repository. Start at [the README](README.md) for dependencies, supported features and known hardware limits. Use this checkout as the root for all commands.

## Pick the relevant guide

- [Camera controls](.agents/skills/venus-camera/SKILL.md) covers imaging, USB identity, capture modes, the camera microphone, presets and firmware checks. Use `$venus-camera` for device and CLI work.
- [Desktop and bar](.agents/skills/venus-panel/SKILL.md) covers the shared QML panel, crop gestures, widget communication, translations and stale dropdowns. Use `$venus-panel` for interface work.

These are development guides. The optional `venus skill install` command installs a separate end-user CLI guide in the home directory. Development and testing need no global skills or other app checkouts.

## Build and verify

```sh
bin/test
build/venus status --demo --json
build/venus --demo
```

`bin/test` configures a Release build, builds the desktop app and widget, then runs CTest offscreen. Use `bin/test -V` for individual Qt results. `build/venus open --demo` opens the resizable window. Space shows a synthetic chart. Use demo mode for screenshots and routine testing. Each demo CLI invocation starts with a fresh simulated camera.

## Keep both interfaces working

- `src/CameraPanel.qml` is the full control surface in both hosts. Keep everyday image adjustments together, zoom on one horizontal track and preview opt-in. Preserve the compact native typography, Pixelarticons and equal space around dividers.
- `src/backend.cpp` coordinates camera operations and confirmed state. `src/cli.cpp` and `src/widget.cpp` expose typed requests. Check callers in all three when changing a setting.
- Keep real device changes limited to the requested operation. Settings can affect other apps. Preserve local presets and avoid exposing serials, raw replies, personal images or USB credentials in fixtures, screenshots and logs. [USB notes](docs/usb.md) document the tested boundary.

## Local installation

For an intended per-user deployment, `cmake --install build --prefix "$HOME/.local"` installs the app and runs bar setup when the widget is enabled. To inspect staged files without changing the desktop, use `DESTDIR="$(mktemp -d)" cmake --install build --prefix /usr`. Work on the source checkout and let the build generate the versioned widget.

## Arch releases

Set the same version in `CMakeLists.txt`, the widget manifest and the README download links. After committing, run `packaging/arch/prepare` to export the committed source and matching PKGBUILD into `dist/`. Run `makepkg` there as a regular user. Check the packaged CLI in demo mode, the widget manifest and the checksums before publishing. Include only the tracked demo screenshots.
