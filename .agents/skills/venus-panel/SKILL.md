---
name: venus-panel
description: Change or debug the shared Venus Control desktop UI and Omarchy dropdown, including smooth crop and zoom, preview, keyboard navigation, translations, spacing and stale widget builds.
---

# Venus desktop and dropdown

## Trace a panel change

Edit `src/CameraPanel.qml` and its shared controls. `src/Main.qml` hosts the floating and resizable app. `share/venus.control/Panel.qml` supplies shell sizing, focus, colors and translations. Keep the complete controls inline in the dropdown. Check narrow layouts for clipped edges, balanced divider padding and keyboard focus scrolling into view.

For new shared components, include them in `src/resources.qrc` and check CMake’s shared UI file selection. Use `src/Glyph.qml` and `src/Pixelarticons.js` for icons. Add strings in `src/i18n/{en,da,ar}.json`. Bar-only error strings live under `share/venus.control/i18n/`. Exercise right-to-left layout when alignment changes.

## Prevent stale state

- `share/venus.control/UsbPresence.qml` watches udev seat entries for USB character devices and checks sysfs for the Air’s product ID. Keep the shell idle between events. The short settle timer absorbs model rebuilds on unrelated USB changes. Preserve the preview exception and close the session on removal. `Backend::unplugged` closes the desktop host only after it has seen the camera.
- `src/CropPad.qml` follows the pointer locally and commits on release. A second drag can start during pending crop readback. Keep the newest position visible, clamp to the crop bounds and let `src/backend.cpp` coalesce same-control edits. Test quick re-grabs and a return to 1× zoom.
- The bar opens a private `venus widget` process for each session. Match typed operations in `src/widget.cpp` and `share/venus.control/Session.qml`. Keep `Model.js` validation in sync. Older sequence numbers must never override newer input. Preserve preview frame acknowledgements and release resources on close.
- CMake hashes the shared tree into the widget URL. If an old dropdown reappears, check the `barWidget` entry in the staged and installed manifests, which `venus` the shell resolves, and the plugin link. Rebuild from source before deploying. `venus bar setup` refreshes the installed integration when that change is intended.

## Verify

```sh
bin/build
QT_QPA_PLATFORM=offscreen build/venus_tests rapidEdits framingWhileCameraIsBusy dropdownAdjustsInPlace dropdownButtonEdges dividerSpacing widgetSession
ctest --test-dir build -R 'bar_install|widget_revision|usb_presence' --output-on-failure
```

On Omarchy with the bar build enabled, inspect the staged widget and synthetic desktop view. Run the plugin preview in an active Hyprland session. If the preview reports a dark display alongside a JSON parse error, check `hyprctl monitors -j` and match `HYPRLAND_INSTANCE_SIGNATURE` to the current Wayland socket in `hyprctl instances -j`. The panel needs a live compositor.

```sh
omarchy plugin validate "$PWD/build/venus.control"
omarchy agent look plugin "$PWD/build/venus.control"
omarchy agent look app --size 470x790 --keys D -- ./build/venus open --demo
```

The plugin image checks the bar icon. Use the dropdown tests for the interactive panel. For the wide layout run `build/venus open --demo` and press Space for the synthetic preview. Run `bin/test` after the focused checks.
