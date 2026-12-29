---
name: venus-camera
description: Develop or troubleshoot VenusLiv Air controls in Venus Control. Use for camera readback, CLI and preset behavior, V4L2 capture modes, preview, USB mic controls or firmware lookup.
---

# VenusLiv Air controls

Run examples from the repo root. Start with [the tested USB behavior](../../../docs/usb.md) and the affected subsystem. The camera core is the Rust program `venusctl`, built from `core/`. The supported Air is `3547:0501`. `core/device.rs` matches nodes through sysfs. Preserve identity checks across reconnects and reject ambiguous matches.

## Follow the setting

- **Image controls** go through `core/controls.rs`, `core/camera.rs` and the HID transport in `core/hid.rs` and `core/protocol.rs`. Accept only known writable controls and values offered by the device. For a list, `cur` is an index and the CLI takes the displayed label. `isAuto` values 0, 1 and 2 mean automatic, manual and fixed respectively.
- **Readback** confirms a write. The camera may take time to apply it. Keep the delayed retry confined to reads. Test failure and partial changes along with success. During preset recall, anti-flicker can change the shutter list. Resolve values against the refreshed list and keep presets limited to editable image values.
- **Capture** uses `core/videomodes.rs` and `core/preview.rs`. Enumerate size, frame interval and format together. Preserve dimensions and cadence on a format-only edit. Test busy devices, adjusted responses and restoring the previous mode after a partial switch. Preview is opt-in and must release its stream on close. Frames are scaled while they are decoded, to the size the interface asked for, and one picture is in flight at a time.
- **USB microphone** uses `core/microphone.rs` and the ALSA card sharing the camera’s physical USB parent. Volume and mute are independent. Audio and capture modes stay outside image presets and undo.
- **Firmware** uses `core/firmware.rs`. Keep the public lookup user-initiated and free of device identifiers. The camera handles installation. The current USB implementation has no verified screen-off or power control.

## Exercise without hardware

```sh
bin/build
build/venus status --demo --json
build/venus set iso 160 --demo
build/venus modes --demo --json
build/venus device --demo --json
build/venus firmware --demo --json
cargo test controls
cargo test videomodes
cargo test session
```

The demo firmware response is `unlisted` and uses no network. For a new field, update the synthetic fixture in `core/example.json` if applicable, add success and rejected-input cases beside the code in `core/`, and exercise CLI behavior via CTest. Check `src/ui/Model.js` when the state changes. Run `cargo clippy --locked --all-targets -- -D warnings` and `bin/test`, and distinguish simulated results from physical camera verification.
