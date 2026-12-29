# Working on Venus Control

Venus Control is a native Linux app for the Hollyland VenusLiv Air. A Rust core, `venusctl`, owns the camera, its video and the command line. The Qt 6 desktop window and the optional Omarchy dropdown are thin hosts for the same QML, and each talks to a private `venusctl watch` over a pipe. Everything builds from this repository, laid out like its sibling BEACN Control. Start at [the README](README.md) for dependencies, supported features and known hardware limits. Use this checkout as the root for all commands.

## Pick the relevant guide

- [Camera controls](.agents/skills/venus-camera/SKILL.md) covers imaging, USB identity, capture modes, the camera microphone, presets and firmware checks. Use `$venus-camera` for device and CLI work.
- [Desktop and bar](.agents/skills/venus-panel/SKILL.md) covers the shared QML panel, crop gestures, the session with the core, translations and stale dropdowns. Use `$venus-panel` for interface work.

These are development guides. The optional `venus skill install` command installs a separate end-user CLI guide in the home directory. Development and testing need no global skills or other app checkouts.

## Code map

- `core/protocol.rs` and `core/hid.rs` carry the camera's HID messages. `core/controls.rs` accepts only known writable controls, and `core/camera.rs` confirms every write by reading it back. `core/device.rs` matches the Air's nodes through sysfs.
- `core/videomodes.rs` negotiates capture modes and `core/preview.rs` turns camera frames into pictures at the size an interface draws. `core/microphone.rs`, `core/firmware.rs` and `core/presets.rs` cover the USB mixer, the public firmware listing and the local presets. `core/files.rs` cleans paths and replaces whole files the way Qt did, for the presets, the agent guide and the bar's marker.
- `core/session.rs` serves one interface: confirmed state, coalesced edits, undo and the preview. `core/cli.rs` exposes the same operations on the command line and `core/bar.rs` registers the Omarchy widget. `core/i18n.rs` translates the core's messages from `src/i18n/`.
- `src/ui/` is shared by both hosts. `src/ui/CameraPanel.qml` is the full control surface, `src/ui/Client.qml` is the one client of the session and `src/ui/Model.js` bounds everything the core sends. `src/helper.cpp` and `share/venus.control/Session.qml` only start `venusctl` and carry its lines. `share/venus.control/Lines.qml` reads them within a size and time limit, so a broken helper cannot fill the shell's memory. BEACN Control has the same file.
- `bin/stage-panel` generates a versioned QML import path. Rebuild and install from the repository so Quickshell sees the new path. Editing files in the installed plugin will not change the source.

## Build and verify

The project uses Rust stable, CMake and Qt 6, with the system's libjpeg-turbo and libcurl. The project mise config activates Rust if installed.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
bin/test
build/venus status --demo --json
build/venus --demo
```

`bin/test` configures a Release build, builds the core with Cargo, the desktop app and the widget, then runs the Rust and Qt tests through CTest offscreen. Use `bin/test -V` for individual results. `build/venus open --demo` opens the resizable window. Space shows a synthetic chart. Use demo mode for screenshots and routine testing. Each demo invocation starts with a fresh simulated camera. `venus` passes every command except `panel` and `open` to the `venusctl` beside it.

## Keep both interfaces working

- `src/ui/CameraPanel.qml` is the full control surface in both hosts. Keep everyday image adjustments together, zoom on one horizontal track and preview opt-in. Preserve the compact native typography, Pixelarticons and equal space around dividers.
- `core/session.rs` coordinates camera operations and confirmed state. `core/cli.rs` and `src/ui/Client.qml` send typed requests. Check all three when changing a setting, and `src/ui/Model.js` when the state changes.
- Keep real device changes limited to the requested operation. Settings can affect other apps. Preserve local presets and avoid exposing serials, raw replies, personal images or USB credentials in fixtures, screenshots and logs. [USB notes](docs/usb.md) document the tested boundary.

## The session

`venusctl watch` serves one interface over its standard streams and `venusctl demo` does the same with a simulated camera. A request is one JSON object per line with an increasing `seq` and an `op`. The `Request` enum in `core/session.rs` defines the fields. The reply is the whole state whenever it changes, `@` and a base64 JPEG for each preview picture, or `{"event":"unplugged"}`. Send `ready` after drawing a picture and `close` to finish. Anything malformed ends the session with status 2. A fault inside the core is printed and ends it with status 101, and the interface offers a retry. An edit that arrives before the camera has been read is passed over, so wait for the first state, as `src/ui/Client.qml` does.

```sh
{ sleep 1; echo '{"seq":1,"op":"set","key":"zoom","value":2}'; sleep 1; echo close; } | build/venusctl demo
```

Camera names, errors and labels may contain markup characters, so always render them with plain-text controls.

## Local installation

For an intended per-user deployment, `cmake --install build --prefix "$HOME/.local"` installs the app and runs bar setup when the widget is enabled. To inspect staged files without changing the desktop, use `DESTDIR="$(mktemp -d)" cmake --install build --prefix /usr`. Work on the source checkout and let the build generate the versioned widget.

## Arch releases

Set the same version in `Cargo.toml`, the widget manifest and the README download links, and let Cargo update `Cargo.lock`. After committing, run `packaging/arch/prepare` to export the committed source and matching PKGBUILD into `dist/`. Run `makepkg` there as a regular user. Check the packaged CLI in demo mode, the widget manifest and the checksums before publishing. Include only the tracked demo screenshots.
