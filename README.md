# Venus Control

Control a **Hollyland VenusLiv Air** over USB on Linux. Adjust exposure and color, frame your shot, and recall three local presets from a native Qt app, the command line, or an optional Omarchy bar widget.

[Download the latest release](https://github.com/itsNintu/venus-control/releases/latest) · [Install](#install) · [Screenshots](#screenshots) · [Camera controls](#camera-controls) · [CLI](#terminal) · [MIT license](LICENSE)

![Venus Control on Linux showing a synthetic preview, framing grid, exposure sliders, color mixer and a saved preset](docs/venus-desktop.png)

## Supported cameras

The first supported model is the **VenusLiv Air**, USB ID `3547:0501`. This independent project was tested on Omarchy with camera firmware `3.2.8.05`. Connect one Air at a time using its power adapter and the USB 3.0 data port. Camera controls work offline. The optional firmware check contacts Hollyland only when you request it.

**Automatic USB detection** shows the Omarchy icon when the Air connects, including at login. Connecting the camera leaves the preview off and keeps your current window focused. Unplugging it closes the controls and hides the icon. The shell watches device events, so Venus needs no background camera process or periodic USB scans.

Have another Hollyland camera? [Request support for your model](https://github.com/itsNintu/venus-control/issues/new?template=camera-support.md). The USB control protocol can vary by model. Please include the model name, firmware version and USB vendor/product ID. Keep serial numbers and raw USB traffic private.

## Install

### Arch Linux and Omarchy

Download the [x86-64 package](https://github.com/itsNintu/venus-control/releases/download/v2.0.0/venus-control-2.0.0-1-x86_64.pkg.tar.zst) and [SHA256SUMS](https://github.com/itsNintu/venus-control/releases/download/v2.0.0/SHA256SUMS) from the [2.0.0 release](https://github.com/itsNintu/venus-control/releases/tag/v2.0.0). In the download directory, verify the package, then install it.

```sh
sha256sum --check --ignore-missing SHA256SUMS
sudo pacman -U ./venus-control-2.0.0-1-x86_64.pkg.tar.zst
venus
```

On Omarchy, open Venus once after installing or upgrading to register the webcam icon. It appears near the volume control while the Air is connected. On other Linux desktops, use the launcher or run `venus open` for a resizable window. If the camera appears but controls are unavailable, see [USB access](#usb-access).

### Build from source

You need current stable Rust with Cargo, a C++17 compiler, CMake 3.21 or newer, pkg-config, libjpeg-turbo, libcurl and Qt 6.8 or newer with Core, GUI, Network, QML, Quick, Quick Controls, Test and SVG support. Install the Qt Wayland plugin on Wayland. The release was built and tested with Qt 6.12 on Arch Linux. Package names vary on other distributions.

On Arch, install the build dependencies. If you already manage Rust with rustup or mise, omit `rust` from the package list.

```sh
sudo pacman -S --needed git base-devel cmake rust curl libjpeg-turbo dbus qt6-base qt6-declarative qt6-svg qt6-wayland
```

Build and test the current source as your normal user. The test suite runs offscreen against simulated devices. To reproduce the packaged release, add `--branch v2.0.0` to the clone command.

```sh
git clone https://github.com/itsNintu/venus-control.git
cd venus-control
bin/test
cmake --install build --prefix "$HOME/.local"
```

Keep `~/.local/bin` on your desktop session’s `PATH`. For a desktop-only build, run `cmake -S . -B build -DVENUS_OMARCHY_BAR=OFF` before `bin/test`.

### Try it without a camera

Run `venus --demo` and press **Space** for a synthetic test chart. Demo mode uses its own presets and never opens a USB device. Press **?** for keyboard shortcuts.

## Screenshots

All screenshots use demo mode. Click any image to view it at full size.

| Floating desktop panel | Omarchy dropdown |
| --- | --- |
| [![Compact desktop controls](docs/venus.png)](docs/venus.png) | [![Camera controls in the bar](docs/venus-bar.png)](docs/venus-bar.png) |

| Digital framing at 2× | Pinned preview with focus point |
| --- | --- |
| [![Draggable crop box and directional controls](docs/venus-zoomed.png)](docs/venus-zoomed.png) | [![Test chart with focus marker, preview and framing controls](docs/venus-preview.png)](docs/venus-preview.png) |

| USB video and microphone | Firmware check |
| --- | --- |
| [![USB formats, microphone level and mute](docs/venus-device.png)](docs/venus-device.png) | [![Installed firmware and the official on-camera update steps](docs/venus-firmware.png)](docs/venus-firmware.png) |

## Use it

Open **Venus Control** from the launcher or run `venus`. The floating panel follows Omarchy’s colors, monospace font, type size and spacing. The bar, launcher and controls use [Pixelarticons](https://pixelarticons.com/) bundled with Venus. For a resizable window, run `venus open` or choose **Open resizable window** from the desktop action menu.

### Omarchy bar

Click the webcam icon near the speaker with either mouse button. The full panel opens in the bar, including live preview, exposure, color, focus, framing, and local presets. Choose **Device & audio** or press **D** for USB formats, microphone controls and device details. Press **R** to refresh. **Esc** goes back one level and closes the panel from the overview. Clicking outside or pressing **Q** dismisses the panel.

Each opening runs one private `venusctl` process, the same camera core the desktop window uses. It reads settings, starts video only on request and exits after closing, finishing any pending change. Preview frames go through a private pipe to the dropdown, already scaled to the size it shows. There is no idle camera service.

The standard user install above adds the native `venus.control` widget on a running Omarchy desktop. For a system package, open Venus Control once after installing or upgrading. Staged builds, demo mode and other desktops leave the bar alone. An update gives changed QML files a fresh path and asks the shell to rescan once. It preserves a widget you have moved, disabled or removed.

If the bar still offers **Open Venus Control**, shows separate **Exposure**, **Color** and **Framing** buttons or reports that camera controls are unavailable after upgrading, run `venus bar setup` in your desktop session. The current dropdown shows the image sliders together.

Run `venus bar remove` to remove the widget before uninstalling, or `venus bar install` to add it again. To build without the integration, configure CMake with `-DVENUS_OMARCHY_BAR=OFF`. The plugin uses Omarchy’s own bar commands and never replaces your shell layout.

### Camera controls

Drag the zoom bar or click the large number to enter an exact zoom level. When the camera supports digital framing, the crop map appears below the track as soon as you zoom in. Returning to 1× hides it.

Under **Image**, drag a slider to adjust it or click a label or value for the precise editor. With a slider focused, use the arrow keys for single steps. A filled **Auto** button means the camera is adjusting that setting. Click it to switch modes. When the camera supplies a default, the editor shows its value. Clicking **Default** applies just that value and makes it undoable.

Settings apply directly to the camera and can affect other programs using it. Changing a value in Auto switches that setting to manual. Press **R** to read changes made elsewhere.

- **Image** keeps aperture, shutter speed, ISO and exposure compensation beside white balance, contrast, saturation and sharpness. Set ISO or shutter speed to Auto to enable compensation on the tested camera. Anti-flicker changes the available shutter speeds.
- **Color mixer** reveals controls for hue, saturation and lightness. Select a swatch to edit that channel.
- **Crop** by clicking the map or dragging the rectangle. The box follows your pointer and sends its position on release. You can grab it again immediately. If the camera is still busy with the first move, only the latest position is sent next. Use the directional pad for fine adjustments and its center button to recenter.
- **Focus** by turning off face tracking and clicking the live preview. The target icon beside **Camera** returns focus to the center.
- **Local presets** store settings in three slots per camera. Click an empty slot to save, a saved name to recall, or the pencil to replace a preset. The app asks before replacing a slot. A shaded slot means the confirmed settings match that preset. All three slots are available from the overview. Files live under `$XDG_CONFIG_HOME/venus/presets` (usually `~/.config/venus/presets`). These are local snapshots. The app does not overwrite camera templates. Automatic settings store the mode, so the measured value may vary. Undo and redo are session-only.
- **Resolution** selects the Linux USB capture mode. Use a quick button in the bar, click the resolution reading in the desktop app or press **V**. The tested Air offers 1080p at 30 or 60 fps and 4K at 30 fps. Options come from the connected camera. The app reads back the result. Other apps can negotiate another mode when they open the camera, so select the matching setting there too. A reconnect may reset the mode. This setting is separate from image presets and undo.
- **Device & audio** lets you choose MJPEG, NV12 or YUYV at the current resolution and frame rate. Each mode shows just the formats advertised over USB. The panel also shows the firmware, negotiated USB link speed and any color profile names the camera returns. Expand **Unavailable on this camera** for features the firmware marks as unavailable.
- **USB microphone** changes the camera’s own ALSA capture level and mute switch. Level and mute are independent. Image presets and Undo leave both alone. Venus matches the audio card by physical USB parent and never reads microphone samples. The level is a percentage of the USB mixer range.
- **Display brightness** is on the camera. Swipe down on its touchscreen and tap **Display Brightness**. The tested Air on firmware 3.2.8.05 exposed no verified USB command for turning its screen off. See the [Hollyland quick guide, pp. 13–14](https://download.hollyland.com/User_manual/VenusLiv%20Air/VenusLiv%20Air%20-%20Quick%20Guide%20%E3%80%90English%E3%80%91.pdf#page=14).
- **Power** uses a separate 12 V adapter. Press the camera’s power button to start it. To turn it off, hold the button for three seconds and choose **Shutdown**. Stopping preview leaves the camera powered. See [Hollyland’s power instructions](https://download.hollyland.com/User_manual/VenusLiv%20Air/VenusLiv%20Air%20-%20Quick%20Guide%20%E3%80%90English%E3%80%91.pdf#page=8).
- **Preview** starts only on request. It stays in view while you scroll through settings. Changing resolution here briefly restarts an active Venus preview. Leave preview off when OBS or a meeting app needs the feed. Stop video in other apps before switching modes. The app never records or uploads images. The grid is a local overlay.
- **Demo** runs with `venus --demo`. Press Space for a synthetic test chart. This mode has separate presets, never opens USB, and does not simulate image processing.

The controls that appear depend on camera replies. Changes are confirmed by reading settings back. A multi-control operation may partially apply if the camera rejects a value or is disconnected. Check the message in the panel and refresh before retrying. The connected Air supplied the control inventory, mixer readback and video modes. Video format and audio writes were tested with simulated drivers. Preview and the MJPEG, NV12 and YUYV decoders were tested with synthetic images. Live capture and focus-marker alignment still need confirmation on hardware.

### Firmware

Open **Device & audio** and select **Check for updates**. Venus reads the installed version over USB and checks [Hollyland’s VenusLiv Air downloads](https://www.hollyland.com/download/venusliv-air) for a public firmware version. Only this explicit check contacts the website. The version comparison runs locally. No camera identifiers, settings, video or audio leave the computer.

If Hollyland publishes no version, the camera can still offer an update. Connect the camera to the internet, swipe down on its touchscreen, then open **Settings → Version → Check for Updates**. Follow the prompts on the camera. **Hollyland guide** opens the [official illustrated instructions](https://faq.hollyland.com/firmware-updates/cameras/venusliv-air) in your browser. After the camera reconnects, press **R** to reread the installed version.

Venus never downloads or flashes firmware. It does not provide HollyStudio's virtual camera, recording, overlays, beautification, AI tuning, keying or cloud features.

## Keyboard

| Key | Action |
| --- | --- |
| Space | Start or stop preview |
| G | Toggle grid |
| Z | Enter a zoom level |
| V | Choose resolution and frame rate |
| D | Device & audio |
| I | Choose an ISO value |
| Arrow keys, Home | Nudge or center the crop while its map has keyboard focus |
| E, C | Focus the aperture or white balance slider |
| F | Focus the crop map when zoomed in, otherwise the zoom slider |
| R | Refresh |
| Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| 1, 2, 3 | Recall a slot |
| Ctrl+1, Ctrl+2, Ctrl+3 | Save to a slot |
| ? | Show or hide shortcuts |
| Escape | Dismiss a dialog, return from Device & audio or close the dropdown |
| Q | Quit |

## USB access

The control interface is a separate HID device. On supported desktops, **Allow until unplugged** requests administrator authentication through polkit and grants your account read/write access to the camera's stable `if04-hidraw` link for this connection only. It requires `pkexec`, `setfacl` and a desktop authentication agent. Run the app as your regular user.

For automatic access on future connections, the supplied rule uses systemd-logind to grant control to the active local seat. It matches the Hollyland product ID and interface 04 only. For the Arch package, install it with

```sh
sudo install -m 0644 /usr/share/venus/70-venus.rules /etc/udev/rules.d/70-venus.rules
sudo udevadm control --reload-rules
```

For a source build, run these commands from the project directory

```sh
sudo install -m 0644 share/70-venus.rules /etc/udev/rules.d/70-venus.rules
sudo udevadm control --reload-rules
```

Unplug and reconnect the camera. To remove that rule, delete `/etc/udev/rules.d/70-venus.rules`, reload the rules and reconnect again. No rule is installed by CMake itself.

## Terminal

```sh
venus status
venus status --json
venus device --json
venus firmware --json
venus modes
venus set resolution 3840x2160@30
venus set resolution 1920x1080@60
venus set format NV12
venus set mute on
venus set mic 75
venus save 1 "Desk"
venus set zoom 1.5
venus set shutter 1/60
venus set iso 200
venus set wb auto
venus load 1
```

Choose an ID from `venus modes`. The asterisk marks the current mode and brackets mark the active pixel format. Use `venus set format MJPG` for MJPEG. Use `venus status --quick --json` for zoom and video modes only. The separate `venus device` command reports firmware, device capabilities, and the camera mic level and mute state.

`venus firmware --json` returns the installed version when available, a status and the official guide URL. A verified public release adds `latest`. The status is `newer`, `matches`, `ahead` or `listed` (installed version unknown). `unlisted` means the page has no firmware version. `offline` and `invalid` indicate a failed check and return a nonzero exit code. In demo mode the check simulates an unlisted release without using the network.

Use `venus --help` for all commands. In JSON, `cur` is a zero-based index for controls with a list. Use the actual list label on the command line. The flag `isAuto` uses 0 for auto, 1 for manual and 2 for fixed-mode controls. CLI writes also verify the response. Saving into an occupied slot requires `--replace`. Use `--demo` after a camera command to run it without a camera. The optional `venus skill install` writes a short command guide under `~/.agents/skills/venus`.

## Contributing

Bug reports and patches are welcome. Please include your Linux distribution, desktop, Venus Control version and steps to reproduce the problem. Review any screenshots and logs for private information before sharing them.

The camera core is written in Rust and the window in Qt Quick, both built by CMake. Run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `bin/test` before submitting a change. The [development guide](AGENTS.md) covers the shared panel and the camera core. An [example Arch Linux test workflow](docs/ci/test.yml) is included for maintainers. The [USB implementation notes](docs/usb.md) describe the supported fields, privacy boundaries and how the app verifies edits. For additional camera models, start with a compatibility report so support can be tested against the right hardware.

## License

Venus Control is released under the [MIT license](LICENSE). The starter files from the Omarchy app templates (Omacut, Monologue and other Omarchy apps) are copyright David Heinemeier Hansson. [Pixelarticons](https://pixelarticons.com/) is copyright 2019 Gerrit Halfmann. Both are included under the same MIT license. This is an independent project with no affiliation to Hollyland.
