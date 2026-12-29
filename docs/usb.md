# VenusLiv Air USB implementation notes

The tested camera enumerates as USB `3547:0501`. Its VideoControl camera terminal and processing unit advertise zero standard controls. Its HID interface 04 has one input and one output report, both ID 5, each with 1023 data bytes. This implementation uses Linux hidraw for controls and V4L2 for optional preview. It matches the USB parent of each node in sysfs and checks vendor, product and serial when opening HID.

These observations are specific to the camera and firmware tested. The message layout was identified by inspecting [HollyStudio from Hollyland](https://www.hollyland.com/download/venusliv-air) for interoperability and checking read/write results on the device. No vendor code or runtime is included.

## USB video modes

Video resolution and cadence belong to the Linux V4L2 capture node. The app enumerates discrete formats, sizes and frame intervals from the video interface with index 0. It offers one choice per size and rate, preferring MJPEG for USB bandwidth and then NV12 or YUYV. The tested Air advertises seven combinations. Each resolution and frame rate has its own list of selectable formats. A format-only change keeps the size and interval that the driver reports immediately before the write.

| Capture mode | Available pixel formats |
| --- | --- |
| 1920 × 1080 at 30 fps | MJPEG, NV12, YUYV |
| 1920 × 1080 at 60 fps | NV12, YUYV |
| 3840 × 2160 at 30 fps | MJPEG, NV12 |

Opening the app or bar only queries the current mode. Selection applies [the capture format](https://docs.kernel.org/userspace-api/media/v4l/vidioc-g-fmt.html) followed by [the frame interval](https://docs.kernel.org/userspace-api/media/v4l/vidioc-g-parm.html) and verifies both. A driver may adjust the request. On a partial switch the app attempts to restore the prior mode. An initial busy rejection leaves the other stream alone. Venus downscales its preview for display and limits preview redraws independently of the USB mode.

## Camera microphone

A separate USB audio interface exposes ALSA mixer controls. The sound card and camera must have the same USB parent. Missing or ambiguous matches stop the operation. After opening the mixer, Venus verifies the camera identity and sound card again. It opens only the matching control node and uses ALSA control ioctls, without opening a PCM stream or selecting a system-wide source.

The tested mono controls are `Mic Volume control & mute Capture Volume` (integer 0–7248) and `Mic Volume control & mute Capture Switch` (1 means capture is on). Venus checks the types and permissions and derives the displayed percentage from the reported range. It writes only one requested element and verifies it with a fresh read. These settings have no representation in presets or image history.

## Camera details

Opening Device & audio or running `venus device` requests a separate read-only inventory. The reply to command 17 can include wireless credentials and a serial number. Only a numeric, dotted firmware version is retained. Profile replies 584 and 590 supply display names only. This camera listed “Cool” with an empty adjustment list. No profile is written or selected.

Firmware 3.2.8.05 reported unavailable controls using `enable` 0 or 98 and unsupported switches using `cur` 2. The inventory checks mount orientation (20), face auto exposure (561), focus mode (562), HDR (568 and 581), in-camera gain (575), reverb (576), audio source (583), auto framing (586), gestures (587), pan and tilt (588) and skin saturation (589). The separate USB microphone mixer worked even though the in-camera gain control was unavailable. Command 571 changes exposure compensation. No screen power or backlight command was verified.

## Camera power

The Air uses a separate 12 V supply. No USB command for startup, shutdown or camera standby has been verified on firmware 3.2.8.05. Linux can suspend the idle USB interface while the camera remains powered. See the [manufacturer’s instructions for the physical power button](https://download.hollyland.com/User_manual/VenusLiv%20Air/VenusLiv%20Air%20-%20Quick%20Guide%20%E3%80%90English%E3%80%91.pdf#page=11).

## Firmware checks

Opening the panel, reading device details and refreshing settings all work offline. **Check for updates** and `venus firmware` request the [model’s public downloads page](https://www.hollyland.com/download/venusliv-air) over HTTPS. The request has a fixed URL with no device data, cookies or redirects. It runs asynchronously with a 10 second timeout and a 1 MiB response limit. The shell receives only a status and an optional dotted version.

Venus verifies the model heading and reads version titles from the Air firmware section. Software and manual versions are excluded. Dotted numbers are compared by component, so 3.2.10 follows 3.2.9. The public page can omit a release offered on the camera. Checking and installing over the camera’s own network connection remains the [official update method](https://faq.hollyland.com/firmware-updates/cameras/venusliv-air). The app has no USB firmware write command.

## Bar session

The Omarchy widget reuses the desktop QML in a native keyboard panel. While open it runs `venusctl watch` over anonymous pipes, as the desktop window does. The core accepts typed edits with increasing request numbers. The panel ignores superseded responses while a drag is in flight. Preview is opt-in and limited to one in-flight JPEG, scaled to the size the panel shows. Closing the panel stops capture, completes pending changes and exits. No preview files, network endpoints or persistent background service are created.

## Ordinary settings messages

Each report has a 10-byte header and up to 1014 bytes of UTF-8 JSON. Multi-report fragments share a token and start at sequence zero. The final fragment is zero padded.

| Byte | Meaning |
| --- | --- |
| 0 | Report ID 5 |
| 1–4 | Fragment group token, unsigned little-endian |
| 5 | 0 for continuation or 1 for last |
| 6–9 | Fragment index, unsigned little-endian |
| 10–1023 | JSON fragment |

Requests have an integer `id`, a `type` and an array named `data`. A read uses type 1. An example is `{"id":42,"type":1,"data":[{"cmd":573}]}`. The camera returns type 2 with the same JSON ID and its own fragment token. Type 0 sets values. No direct acknowledgement was observed for writes. The app verifies with a fresh read, with one delayed read retry for processing lag. It never retries a write automatically.

| Command | Setting | Value |
| --- | --- | --- |
| 560 | Aperture | List index |
| 563 | Focus point | Center coordinates in the returned base dimensions |
| 564 | Anti-flicker | List index |
| 565 | Shutter speed | List index and mode |
| 566 | Zoom | Multiplier |
| 567 | ISO | List index and mode |
| 570 | White balance | Kelvin and mode |
| 571 | Exposure compensation | EV |
| 572, 573, 574 | Contrast, saturation, sharpness | Numbers in advertised ranges |
| 578 | Exposure lock switch | Off or on index |
| 579 | Face autofocus | 0 or 1 |
| 582 | Color mixer | Enabled state, selected color and per-color list |
| 585 | Crop | Center, size, base dimensions and digital zoom |

The camera uses `enable` 1 for writable values and 2 for disabled values. Unsupported controls can return 0. In list settings the same index can represent a different value after changing anti-flicker. The app separates these writes during preset recall. Auto exposure readings and the face tracking box can move without software intervention.

Only the imaging commands from the table are accepted for HID writes. Preset files contain editable values. A preset cannot supply a command number or a raw packet. No firmware, pairing, Wi-Fi, streaming or account commands are needed.
