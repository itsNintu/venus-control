---
name: venus-panel
description: Change or debug the shared Venus Control desktop UI and Omarchy dropdown, including smooth crop and zoom, preview, keyboard navigation, translations, spacing and stale widget builds.
---

# Venus desktop and dropdown

## Trace a panel change

Edit `src/ui/CameraPanel.qml` and its shared controls. `src/Main.qml` hosts the floating and resizable app. `share/venus.control/Panel.qml` supplies shell sizing, focus, colors and translations. Both declare the same `Client` and `Preview` from `src/ui/` and differ only in how they start `venusctl`. Keep the complete controls inline in the dropdown. Check narrow layouts for clipped edges, balanced divider padding and keyboard focus scrolling into view.

New shared components go in `src/ui/`, which CMake compiles into the app and `bin/stage-panel` copies into the widget. Use `src/ui/Glyph.qml` and `src/ui/Pixelarticons.js` for icons. Add strings in `src/i18n/{en,da,ar}.json`, including the messages the core translates with `tr()`. Exercise right-to-left layout when alignment changes.

## Prevent stale state

- `share/venus.control/UsbPresence.qml` watches udev seat entries for USB character devices and checks sysfs for the Air’s product ID. Keep the shell idle between events. The short settle timer absorbs model rebuilds on unrelated USB changes. Preserve the preview exception and close the session on removal. The core's `unplugged` notice closes the desktop host only after it has seen the camera.
- `src/ui/CropPad.qml` follows the pointer locally and commits on release. A second drag can start during pending crop readback. Keep the newest position visible, clamp to the crop bounds and let `core/session.rs` coalesce same-control edits. Test quick re-grabs and a return to 1× zoom.
- Each host opens a private `venusctl watch` process for a session. Match typed operations in `core/session.rs` and `src/ui/Client.qml`. Keep `src/ui/Model.js` validation in sync. Older sequence numbers must never override newer input. Preserve preview frame acknowledgements and release resources on close. `src/ui/Preview.qml` reports the size it draws, at the window's own scale, so the core sends no more pixels than that.
- A host keeps the client's `running` true from `launch()` until the program has gone, and reports that with `exited()` even when it never started. Quickshell does neither by itself, so `share/venus.control/Session.qml` does. The client holds requests made while a session is starting and writes them after its first state. Test a dropdown opened and closed in one breath, and a retry after the core has died.
- Never let the shell hold what a helper writes without a limit. `share/venus.control/Lines.qml` gives up on a line over 1 MiB or one not finished within 5 s, and `Session.qml` kills a core which has not left 4 s after being told to stop. `tests/bar-session.sh` runs the panel against cores that flood, stall and ignore both `close` and the signal.
- `bin/stage-panel` hashes the shared tree into the widget URL. If an old dropdown reappears, check the `barWidget` entry in the staged and installed manifests, which `venusctl` the shell resolves, and the plugin link. Rebuild from source before deploying. `venus bar setup` refreshes the installed integration when that change is intended.

## Verify

```sh
bin/build
QT_QPA_PLATFORM=offscreen build/venus_tests framingWhileCameraIsBusy dropdownAdjustsInPlace dropdownButtonEdges dividerSpacing clientSession clientKeepsRequestsForASessionOnItsWay
cargo test session
ctest --test-dir build -R 'bar_install|widget_revision|usb_presence|bar_session|preview_scale' --output-on-failure
```

On Omarchy with the bar build enabled, inspect the staged widget and synthetic desktop view. Run the plugin preview in an active Hyprland session. If the preview reports a dark display alongside a JSON parse error, check `hyprctl monitors -j` and match `HYPRLAND_INSTANCE_SIGNATURE` to the current Wayland socket in `hyprctl instances -j`. The panel needs a live compositor.

```sh
omarchy plugin validate "$PWD/build/venus.control"
omarchy agent look plugin "$PWD/build/venus.control"
omarchy agent look app --size 470x790 --keys D -- ./build/venus open --demo
```

The plugin image checks the bar icon. Use the dropdown tests for the interactive panel. For the wide layout run `build/venus open --demo` and press Space for the synthetic preview. Run `bin/test` after the focused checks.
