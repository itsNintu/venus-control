//! The capture modes of the camera's video node: which the driver offers,
//! which is set, and a change to another one. Nothing here streams.

use crate::{
    device::Device,
    i18n::tr,
    json,
    v4l2::{self, Ioctl},
};
use libc::{c_int, c_ulong};
use serde_json::{Value, json};
use std::{
    ffi::CString,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    ptr,
};

/// A USB capture mode. The V4L2 interval is seconds per frame, including for
/// rates which cannot be expressed as an integer number of frames per second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoMode {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub numerator: u32,
    pub denominator: u32,
}

impl VideoMode {
    pub fn fps(&self) -> f64 {
        if self.numerator == 0 {
            0.0
        } else {
            f64::from(self.denominator) / f64::from(self.numerator)
        }
    }

    pub fn id(&self) -> String {
        if self.width == 0 || self.height == 0 || self.numerator == 0 || self.denominator == 0 {
            return String::new();
        }
        format!("{}x{}@{}", self.width, self.height, general(self.fps()))
    }

    pub fn fourcc(&self) -> String {
        self.format
            .to_le_bytes()
            .into_iter()
            .map(char::from)
            .collect()
    }

    pub fn json(&self) -> Value {
        json!({
            "id": self.id(),
            "width": self.width as i32,
            "height": self.height as i32,
            "fps": json::num(self.fps()),
            "format": self.fourcc(),
        })
    }
}

// A finite number as `QString::number(value, 'g', 6)` writes it: `%g` with six
// significant digits of the exact value, except that a half rounds away from
// zero where C rounds it to even.
pub fn general(value: f64) -> String {
    // No double has more than 767 significant digits, so none here is rounded.
    let exact = format!("{:.766e}", value.abs());
    let (mantissa, exponent) = exact.split_once('e').unwrap_or((&exact, "0"));
    let mut point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let leading = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .take(7)
        .fold(0, |sum, digit| sum * 10 + u32::from(digit - b'0'));
    let mut kept = (leading + 5) / 10;
    if kept == 1_000_000 {
        kept = 100_000;
        point += 1;
    }
    let digits = format!("{kept:06}");
    let digits = match digits.trim_end_matches('0') {
        "" => "0",
        digits => digits,
    };
    let count = digits.len() as i32;
    let sign = if value < 0.0 { "-" } else { "" };
    if point <= -4 || point > 6 {
        let fraction = if count > 1 { "." } else { "" };
        let direction = if point < 1 { '-' } else { '+' };
        let power = (point - 1).abs();
        format!(
            "{sign}{}{fraction}{}e{direction}{power:02}",
            &digits[..1],
            &digits[1..]
        )
    } else if point <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat(-point as usize))
    } else if point < count {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{sign}{whole}.{fraction}")
    } else {
        format!("{sign}{digits}{}", "0".repeat((point - count) as usize))
    }
}

#[derive(Clone, Debug, Default)]
pub struct VideoModes {
    pub current: VideoMode,
    pub choices: Vec<VideoMode>,
    pub error: String,
    pub busy: bool,
    pub variants: Vec<VideoMode>,
}

impl VideoModes {
    pub fn formats(&self, id: &str) -> Vec<String> {
        self.variants
            .iter()
            .filter(|mode| mode.id() == id)
            .map(VideoMode::fourcc)
            .collect()
    }

    pub fn json(&self) -> Value {
        let modes: Vec<Value> = self
            .choices
            .iter()
            .map(|mode| {
                let mut data = mode.json();
                json::set(&mut data, "formats", self.formats(&mode.id()).into());
                data
            })
            .collect();
        let current = if self.current.id().is_empty() {
            json::object()
        } else {
            self.current.json()
        };
        json!({"current": current, "modes": modes, "error": self.error})
    }

    pub fn run(camera: &Device, requested: &str) -> VideoModes {
        let failed = |error, busy| VideoModes {
            error,
            busy,
            ..VideoModes::default()
        };
        let access = if requested.is_empty() {
            libc::O_RDONLY
        } else {
            libc::O_RDWR
        };
        let fd = match open(&camera.video, access) {
            Ok(fd) => fd,
            Err(error) => {
                let text = tr("Cannot open video device (%1)").replace("%1", &reason(&error));
                return failed(text, false);
            }
        };
        if !Device::discover(Path::new("/sys/class")).contains(camera) {
            return failed(tr("Camera changed. Reconnect and try again."), false);
        }
        if !requested.is_empty() && !lock(&fd) {
            let text = tr("Camera in use. Stop video in the other app before changing resolution.");
            return failed(text, true);
        }
        VideoModes::negotiate(
            &mut |request, argument| loop {
                // SAFETY: `negotiate` hands each request the structure it is defined
                // for, and the descriptor stays open until this function returns.
                let status = unsafe { libc::ioctl(fd.as_raw_fd(), request, argument) };
                if status >= 0 || errno() != libc::EINTR {
                    break status;
                }
            },
            requested,
        )
    }

    pub fn demo(requested: &str, current: VideoMode) -> VideoModes {
        let mode = |width, height, format, denominator| VideoMode {
            width,
            height,
            format,
            numerator: 1,
            denominator,
        };
        let mut result = VideoModes {
            variants: vec![
                mode(1920, 1080, v4l2::MJPEG, 30),
                mode(1920, 1080, v4l2::NV12, 30),
                mode(1920, 1080, v4l2::YUYV, 30),
                mode(1920, 1080, v4l2::NV12, 60),
                mode(1920, 1080, v4l2::YUYV, 60),
                mode(3840, 2160, v4l2::MJPEG, 30),
                mode(3840, 2160, v4l2::NV12, 30),
            ],
            ..VideoModes::default()
        };
        result.current = if current.id().is_empty() {
            result.variants[0]
        } else {
            current
        };
        result.current = target(&mut result, requested);
        result
    }

    pub fn negotiate(call: Ioctl, requested: &str) -> VideoModes {
        let mut result = VideoModes {
            current: read(call),
            variants: enumerate(call),
            ..VideoModes::default()
        };
        let next = target(&mut result, requested);
        let before = result.current;
        if !result.error.is_empty() || (before.id() == next.id() && before.format == next.format) {
            return result;
        }
        let (change, failure) = select(call, next);
        result.current = read(call);
        if change != Change::Applied
            || result.current.id() != next.id()
            || result.current.format != next.format
        {
            // A driver can silently substitute a mode, or accept the size but
            // reject the interval. Undo a partial switch and show actual readback.
            // Never overwrite a different stream when the initial write failed.
            if change != Change::Rejected
                && (result.current.id() != before.id() || result.current.format != before.format)
            {
                select(call, before);
                result.current = read(call);
            }
            result.busy = change != Change::Applied && failure == libc::EBUSY;
            result.error = if result.busy {
                tr("Camera in use. Stop video in the other app before changing resolution.")
            } else {
                tr("The camera did not confirm this video mode. Refresh to check.")
            };
        }
        result
    }
}

fn errno() -> i32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

// What the system calls an error, without the number Rust adds to it.
fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    match error.raw_os_error() {
        Some(code) => text
            .strip_suffix(&format!(" (os error {code})"))
            .unwrap_or(&text)
            .to_owned(),
        None => text,
    }
}

// The node itself: never a link to it, and never waiting for the device.
fn open(path: &str, access: c_int) -> io::Result<OwnedFd> {
    // A C string ends at its first zero byte, wherever that is.
    let name = path.split('\0').next().unwrap_or_default();
    let name = CString::new(name).unwrap_or_default();
    let flags = access | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    // SAFETY: `name` is a terminated string which outlives the call.
    let fd = unsafe { libc::open(name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor was opened just now and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

// The whole device for this process, or false while another one holds it.
fn lock(fd: &OwnedFd) -> bool {
    // SAFETY: the descriptor is open for as long as it is borrowed.
    unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) >= 0 }
}

fn ask<T>(call: Ioctl, request: c_ulong, argument: &mut T) -> c_int {
    call(request, ptr::from_mut(argument).cast())
}

fn read(call: Ioctl) -> VideoMode {
    let mut format = v4l2::Format {
        kind: v4l2::CAPTURE,
        ..Default::default()
    };
    let mut rate = v4l2::StreamParm {
        kind: v4l2::CAPTURE,
        ..Default::default()
    };
    if ask(call, v4l2::G_FMT, &mut format) < 0 || ask(call, v4l2::G_PARM, &mut rate) < 0 {
        return VideoMode::default();
    }
    VideoMode {
        width: format.pix.width,
        height: format.pix.height,
        format: format.pix.pixelformat,
        numerator: rate.timeperframe.numerator,
        denominator: rate.timeperframe.denominator,
    }
}

// Prefer MJPEG for USB bandwidth, then NV12 for 60 fps. Retain the actual
// format for the current choice, even if an external app selected YUYV.
fn priority(format: u32) -> u8 {
    match format {
        v4l2::MJPEG => 3,
        v4l2::NV12 => 2,
        v4l2::YUYV => 1,
        _ => 0,
    }
}

fn enumerate(call: Ioctl) -> Vec<VideoMode> {
    let mut modes: Vec<VideoMode> = Vec::new();
    for index in 0..32 {
        let mut format = v4l2::FmtDesc {
            index,
            kind: v4l2::CAPTURE,
            ..Default::default()
        };
        if ask(call, v4l2::ENUM_FMT, &mut format) < 0 {
            break;
        }
        if priority(format.pixelformat) == 0 {
            continue;
        }
        for index in 0..64 {
            let mut size = v4l2::FrameSize {
                index,
                pixel_format: format.pixelformat,
                ..Default::default()
            };
            if ask(call, v4l2::ENUM_FRAMESIZES, &mut size) < 0 {
                break;
            }
            if size.kind != v4l2::DISCRETE {
                continue;
            }
            let (width, height) = (size.width, size.height);
            if width == 0
                || height == 0
                || width > 4096
                || height > 4096
                || width % 2 != 0
                || height % 2 != 0
            {
                continue;
            }
            for index in 0..64 {
                let mut interval = v4l2::FrameInterval {
                    index,
                    pixel_format: format.pixelformat,
                    width,
                    height,
                    ..Default::default()
                };
                if ask(call, v4l2::ENUM_FRAMEINTERVALS, &mut interval) < 0 {
                    break;
                }
                if interval.kind != v4l2::DISCRETE {
                    continue;
                }
                let next = VideoMode {
                    width,
                    height,
                    format: format.pixelformat,
                    numerator: interval.interval.numerator,
                    denominator: interval.interval.denominator,
                };
                if next.fps() <= 0.0 || next.fps() > 240.0 {
                    continue;
                }
                let known = modes
                    .iter()
                    .any(|mode| next.format == mode.format && next.id() == mode.id());
                if !known {
                    modes.push(next);
                }
            }
        }
    }
    // No two of these compare equal, so the order does not depend on the sort.
    modes.sort_unstable_by(|a, b| {
        (a.height, a.width)
            .cmp(&(b.height, b.width))
            .then(a.fps().total_cmp(&b.fps()))
            .then(priority(b.format).cmp(&priority(a.format)))
    });
    modes
}

// A size/rate request uses the preferred format. A FourCC alone changes
// only the pixel format for the size and rate we just read from the driver.
fn target(result: &mut VideoModes, requested: &str) -> VideoMode {
    for mode in &result.variants {
        if result
            .choices
            .last()
            .is_none_or(|last| last.id() != mode.id())
        {
            result.choices.push(*mode);
        }
    }
    if result.current.id().is_empty() || result.choices.is_empty() {
        result.error = tr("Cannot read video modes. Check the USB connection.");
        return VideoMode::default();
    }
    if requested.is_empty() || result.current.id() == requested {
        return result.current;
    }
    for mode in &result.variants {
        if mode.id() == requested
            || (mode.id() == result.current.id() && mode.fourcc() == requested)
        {
            return *mode;
        }
    }
    // Four UTF-16 units, as the original measured the request.
    result.error = if requested.encode_utf16().count() == 4 {
        tr("This format is unavailable at the current resolution and frame rate.")
    } else {
        tr("Unsupported resolution or frame rate.")
    };
    result.current
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Rejected,
    Partial,
    Applied,
}

// The change made, and the error number a request which failed left behind.
fn select(call: Ioctl, mode: VideoMode) -> (Change, i32) {
    let mut format = v4l2::Format {
        kind: v4l2::CAPTURE,
        ..Default::default()
    };
    format.pix.width = mode.width;
    format.pix.height = mode.height;
    format.pix.pixelformat = mode.format;
    if ask(call, v4l2::S_FMT, &mut format) < 0 {
        return (Change::Rejected, errno());
    }
    if format.pix.width != mode.width
        || format.pix.height != mode.height
        || format.pix.pixelformat != mode.format
    {
        return (Change::Partial, libc::EINVAL);
    }
    // Setting the format can reset the frame rate, so always set it second.
    let mut rate = v4l2::StreamParm {
        kind: v4l2::CAPTURE,
        timeperframe: v4l2::Fraction {
            numerator: mode.numerator,
            denominator: mode.denominator,
        },
        ..Default::default()
    };
    if ask(call, v4l2::S_PARM, &mut rate) == 0 {
        (Change::Applied, 0)
    } else {
        (Change::Partial, errno())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Q;
    use libc::c_void;
    use std::{
        cell::{Cell, RefCell},
        fs,
        os::unix::fs::symlink,
    };

    fn mode(width: u32, height: u32, format: u32, denominator: u32) -> VideoMode {
        VideoMode {
            width,
            height,
            format,
            numerator: 1,
            denominator,
        }
    }

    fn fail(code: c_int) -> c_int {
        // SAFETY: the address is this thread's own error number.
        unsafe { *libc::__errno_location() = code };
        -1
    }

    #[test]
    fn rates_print_with_six_digits() {
        // What `QString::number(rate, 'g', 6)` printed for each of these.
        for (rate, text) in [
            (30.0, "30"),
            (29.97, "29.97"),
            (7.5, "7.5"),
            (60000.0 / 1001.0, "59.9401"),
            (24000.0 / 1001.0, "23.976"),
            (1.0 / 3.0, "0.333333"),
            (2.0 / 3.0, "0.666667"),
            (0.1 + 0.2, "0.3"),
            (9.9999995, "10"),
            (99999.95, "99999.9"),
            (999999.4, "999999"),
            (999999.5, "1e+06"),
            (1e6, "1e+06"),
            (1234567.0, "1.23457e+06"),
            (4294967295.0, "4.29497e+09"),
            (1e21, "1e+21"),
            (0.0001, "0.0001"),
            (0.000099999995, "0.0001"),
            (0.00001, "1e-05"),
            (0.000123456789, "0.000123457"),
            (1.0 / 4294967295.0, "2.32831e-10"),
            (0.0, "0"),
            // An exact half goes up, where C's `%g` would go to the even digit.
            (0.5, "0.5"),
            (2.5, "2.5"),
            (100000.5, "100001"),
            (123456.5, "123457"),
            (12345.25, "12345.3"),
            (100.0625, "100.063"),
            (1234565.0, "1.23457e+06"),
        ] {
            assert_eq!(general(rate), text, "{rate:e}");
        }
    }

    #[test]
    fn modes_are_named_by_size_and_rate() {
        let timed = |width, height, numerator, denominator| VideoMode {
            width,
            height,
            format: v4l2::YUYV,
            numerator,
            denominator,
        };
        for (mode, id) in [
            (timed(1280, 720, 1001, 30000), "1280x720@29.97"),
            (timed(640, 480, 1001, 24000), "640x480@23.976"),
            (timed(1920, 1080, 100, 2997), "1920x1080@29.97"),
            (timed(1920, 1080, 333333, 10000000), "1920x1080@30"),
            (timed(640, 480, 2, 15), "640x480@7.5"),
            (timed(640, 360, 3, 1), "640x360@0.333333"),
            (timed(640, 360, 100000, 1), "640x360@1e-05"),
            (timed(640, 360, 1, 1234567), "640x360@1.23457e+06"),
            (timed(0, 1080, 1, 30), ""),
            (timed(1920, 0, 1, 30), ""),
            (timed(1920, 1080, 0, 30), ""),
            (timed(1920, 1080, 1, 0), ""),
        ] {
            assert_eq!(mode.id(), id);
        }
        assert_eq!(timed(1920, 1080, 0, 30).fps(), 0.0);
        assert_eq!(
            json::compact(&timed(1280, 720, 1001, 30000).json()),
            r#"{"format":"YUYV","fps":29.97002997002997,"height":720,"id":"1280x720@29.97","width":1280}"#
        );
        // A format is four bytes, whatever they are, and a size is signed in JSON.
        let odd = VideoMode {
            format: 0xe9c3_207e,
            ..mode(1920, 1080, 0, 30)
        };
        assert_eq!(
            json::compact(&odd.json()),
            r#"{"format":"~ Ãé","fps":30,"height":1080,"id":"1920x1080@30","width":1920}"#
        );
        let huge = VideoMode {
            width: u32::MAX,
            height: u32::MAX,
            format: v4l2::NV12,
            numerator: u32::MAX,
            denominator: u32::MAX,
        };
        assert_eq!(
            json::compact(&huge.json()),
            r#"{"format":"NV12","fps":1,"height":-1,"id":"4294967295x4294967295@1","width":-1}"#
        );
    }

    #[test]
    fn demo_modes() {
        // What the bar's model was given in the original tests.
        let sample = VideoModes::demo("", VideoMode::default());
        assert_eq!(sample.json()["modes"].items().len(), 3);
        assert_eq!(sample.json()["current"]["id"].text(), "1920x1080@30");
        assert_eq!(
            json::compact(&sample.json()),
            concat!(
                r#"{"current":{"format":"MJPG","fps":30,"height":1080,"id":"1920x1080@30","width":1920},"error":"","modes":["#,
                r#"{"format":"MJPG","formats":["MJPG","NV12","YUYV"],"fps":30,"height":1080,"id":"1920x1080@30","width":1920},"#,
                r#"{"format":"NV12","formats":["NV12","YUYV"],"fps":60,"height":1080,"id":"1920x1080@60","width":1920},"#,
                r#"{"format":"MJPG","formats":["MJPG","NV12"],"fps":30,"height":2160,"id":"3840x2160@30","width":3840}]}"#
            )
        );
        let other = VideoModes::demo("NV12", sample.current);
        assert_eq!(other.current, mode(1920, 1080, v4l2::NV12, 30));
        assert!(other.error.is_empty());
        // Four UTF-16 units make a request a format, as the original counted them.
        let refused = |requested| VideoModes::demo(requested, other.current).error;
        assert_eq!(
            refused("\u{1f3a5}\u{1f3a5}"),
            "This format is unavailable at the current resolution and frame rate."
        );
        assert_eq!(
            refused("\u{1f3a5}\u{1f3a5}\u{1f3a5}\u{1f3a5}"),
            "Unsupported resolution or frame rate."
        );
        let kept = VideoModes::demo("3840x2160@60", other.current);
        assert_eq!(kept.current, other.current);
        assert_eq!(kept.error, "Unsupported resolution or frame rate.");
    }

    #[test]
    fn a_node_which_cannot_be_opened() {
        let folder = std::env::temp_dir().join(format!("venusctl-modes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let camera = |name: &str| Device {
            video: folder.join(name).to_string_lossy().into_owned(),
            ..Device::default()
        };
        assert_eq!(
            VideoModes::run(&camera("missing"), "").error,
            "Cannot open video device (No such file or directory)"
        );
        // Never through a link, whatever it leads to.
        fs::write(folder.join("file"), "").unwrap();
        symlink(folder.join("file"), folder.join("link")).unwrap();
        for requested in ["", "1920x1080@30"] {
            let result = VideoModes::run(&camera("link"), requested);
            assert_eq!(
                result.error,
                "Cannot open video device (Too many levels of symbolic links)"
            );
            assert!(!result.busy && result.choices.is_empty());
            assert_eq!(json::compact(&result.json()["current"]), "{}");
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn video_mode_negotiation() {
        // Emulate a UVC driver that resets fps on S_FMT and can silently
        // substitute the requested frame rate. Never stream from a real device.
        let actual = Cell::new(mode(1920, 1080, v4l2::MJPEG, 30));
        let writes = RefCell::new(Vec::new());
        let (busy, force30, fail_interval) = (Cell::new(false), Cell::new(false), Cell::new(false));
        let mut ioctl = |op: c_ulong, arg: *mut c_void| -> c_int {
            // SAFETY: each request arrives with the structure it is defined for.
            unsafe {
                match op {
                    v4l2::ENUM_FMT => {
                        let fmt = &mut *arg.cast::<v4l2::FmtDesc>();
                        if fmt.index > 2 {
                            return -1;
                        }
                        fmt.pixelformat = match fmt.index {
                            0 => v4l2::NV12,
                            1 => v4l2::YUYV,
                            _ => v4l2::MJPEG,
                        };
                    }
                    v4l2::ENUM_FRAMESIZES => {
                        let size = &mut *arg.cast::<v4l2::FrameSize>();
                        if size.index > 1 || (size.index != 0 && size.pixel_format == v4l2::YUYV) {
                            return -1;
                        }
                        size.kind = v4l2::DISCRETE;
                        (size.width, size.height) = if size.index != 0 {
                            (3840, 2160)
                        } else {
                            (1920, 1080)
                        };
                    }
                    v4l2::ENUM_FRAMEINTERVALS => {
                        let interval = &mut *arg.cast::<v4l2::FrameInterval>();
                        if interval.index > 1
                            || (interval.index != 0
                                && (interval.width == 3840 || interval.pixel_format == v4l2::MJPEG))
                        {
                            return -1;
                        }
                        interval.kind = v4l2::DISCRETE;
                        interval.interval = v4l2::Fraction {
                            numerator: 1,
                            denominator: if interval.index != 0 { 60 } else { 30 },
                        };
                    }
                    v4l2::G_FMT => {
                        let pix = &mut (*arg.cast::<v4l2::Format>()).pix;
                        pix.width = actual.get().width;
                        pix.height = actual.get().height;
                        pix.pixelformat = actual.get().format;
                    }
                    v4l2::G_PARM => {
                        (*arg.cast::<v4l2::StreamParm>()).timeperframe = v4l2::Fraction {
                            numerator: actual.get().numerator,
                            denominator: actual.get().denominator,
                        };
                    }
                    v4l2::S_FMT => {
                        writes.borrow_mut().push("format");
                        if busy.get() {
                            return fail(libc::EBUSY);
                        }
                        let pix = &(*arg.cast::<v4l2::Format>()).pix;
                        actual.set(mode(pix.width, pix.height, pix.pixelformat, 30));
                    }
                    v4l2::S_PARM => {
                        writes.borrow_mut().push("rate");
                        if fail_interval.get() {
                            return fail(libc::EINVAL);
                        }
                        let interval = (*arg.cast::<v4l2::StreamParm>()).timeperframe;
                        actual.set(VideoMode {
                            numerator: interval.numerator,
                            denominator: if force30.get() {
                                30
                            } else {
                                interval.denominator
                            },
                            ..actual.get()
                        });
                    }
                    _ => return -1,
                }
            }
            0
        };
        let initial = VideoModes::negotiate(&mut ioctl, "");
        assert_eq!(initial.choices.len(), 3);
        assert_eq!(initial.choices[0].id(), "1920x1080@30");
        assert_eq!(initial.choices[1].id(), "1920x1080@60");
        assert_eq!(initial.choices[2].id(), "3840x2160@30");
        assert_eq!(initial.choices[1].format, v4l2::NV12);
        assert_eq!(initial.choices[2].format, v4l2::MJPEG);
        assert_eq!(initial.variants.len(), 7);
        assert_eq!(initial.formats("1920x1080@30"), ["MJPG", "NV12", "YUYV"]);
        assert_eq!(initial.formats("1920x1080@60"), ["NV12", "YUYV"]);
        assert_eq!(initial.formats("3840x2160@30"), ["MJPG", "NV12"]);
        assert!(
            !VideoModes::negotiate(&mut ioctl, "3840x2160@60")
                .error
                .is_empty()
        );
        assert!(
            VideoModes::negotiate(&mut ioctl, "1920x1080@30")
                .error
                .is_empty()
        );
        assert!(writes.borrow().is_empty());
        let changed = VideoModes::negotiate(&mut ioctl, "1920x1080@60");
        assert!(changed.error.is_empty());
        assert_eq!(changed.current.id(), "1920x1080@60");
        assert_eq!(*writes.borrow(), ["format", "rate"]);
        writes.borrow_mut().clear();
        assert!(!VideoModes::negotiate(&mut ioctl, "MJPG").error.is_empty());
        assert!(writes.borrow().is_empty());
        let raw = VideoModes::negotiate(&mut ioctl, "YUYV");
        assert_eq!(raw.current.id(), "1920x1080@60");
        assert_eq!(raw.current.fourcc(), "YUYV");
        assert_eq!(*writes.borrow(), ["format", "rate"]);
        writes.borrow_mut().clear();
        assert_eq!(
            VideoModes::negotiate(&mut ioctl, "1920x1080@60")
                .current
                .fourcc(),
            "YUYV"
        );
        assert!(writes.borrow().is_empty());
        assert_eq!(
            VideoModes::negotiate(&mut ioctl, "3840x2160@30")
                .current
                .id(),
            "3840x2160@30"
        );
        busy.set(true);
        writes.borrow_mut().clear();
        let rejected = VideoModes::negotiate(&mut ioctl, "1920x1080@30");
        assert!(rejected.busy && !rejected.error.is_empty());
        assert_eq!(rejected.current.id(), "3840x2160@30");
        assert_eq!(*writes.borrow(), ["format"]);
        busy.set(false);
        force30.set(true);
        let substituted = VideoModes::negotiate(&mut ioctl, "1920x1080@60");
        assert!(!substituted.error.is_empty());
        assert_eq!(substituted.current.id(), "3840x2160@30");
        fail_interval.set(true);
        let partial = VideoModes::negotiate(&mut ioctl, "1920x1080@60");
        assert!(!partial.error.is_empty());
        assert_eq!(partial.current.id(), "3840x2160@30");
    }
}
