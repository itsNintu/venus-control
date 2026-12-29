//! The camera's own microphone, through the mixer of its sound card.
//! This is a mixer, never a PCM stream. Only the capture controls on the
//! sound card belonging to this physical camera may be read or changed.

use crate::{
    device::Device,
    i18n::tr,
    json::{self, Q},
    v4l2::Ioctl,
};
use libc::{c_int, c_long, c_ulong};
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs, io,
    mem::size_of,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    ptr,
};

const IFACE_MIXER: i32 = 2;
const TYPE_BOOLEAN: i32 = 1;
const TYPE_INTEGER: i32 = 2;
const ACCESS_READ: u32 = 1;
const ACCESS_WRITE: u32 = 2;
const ACCESS_INACTIVE: u32 = 0x100;

const fn request(number: c_ulong, size: usize) -> c_ulong {
    3 << 30 | (size as c_ulong) << 16 | (b'U' as c_ulong) << 8 | number
}
const ELEM_INFO: c_ulong = request(0x11, size_of::<ElemInfo>());
const ELEM_READ: c_ulong = request(0x12, size_of::<ElemValue>());
const ELEM_WRITE: c_ulong = request(0x13, size_of::<ElemValue>());

// The kernel's sound control layouts on 64-bit Linux, checked when compiling.
macro_rules! layout {
    ($($name:ident = $size:literal),*) => {$(
        const _: () = assert!(size_of::<$name>() == $size);
        impl Default for $name {
            fn default() -> Self {
                // SAFETY: every field is a plain integer, for which all-zero is valid.
                unsafe { std::mem::zeroed() }
            }
        }
    )*};
}
layout!(ElemId = 64, ElemInfo = 272, ElemValue = 1224);

#[repr(C)]
#[derive(Clone, Copy)]
struct ElemId {
    numid: u32,
    iface: i32,
    device: u32,
    subdevice: u32,
    name: [u8; 44],
    index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ElemInfo {
    id: ElemId,
    kind: i32,
    access: u32,
    count: u32,
    owner: i32,
    // The integer range, which opens the kernel's union.
    min: c_long,
    max: c_long,
    step: c_long,
    rest: [u8; 168],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ElemValue {
    id: ElemId,
    indirect: u32,
    value: [c_long; 128],
    reserved: [u8; 128],
}

const NAMES: [&str; 2] = [
    "Mic Volume control & mute Capture Volume",
    "Mic Volume control & mute Capture Switch",
];

// `QFileInfo::canonicalFilePath`: every link followed, or nothing when the
// path cannot be resolved, whatever the reason.
fn canonical(path: &str) -> String {
    fs::canonicalize(path)
        .map(|resolved| resolved.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// The directory of a resolved path, which is absolute and has no `.` or `..`.
fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(end) => &path[..end],
    }
}

// The number of a sound card directory. `card[0-9]*` is matched as a
// directory filter does, which ignores case, and the rest is read as
// `QString::toInt` reads it.
fn card(name: &str) -> Option<i32> {
    let bytes = name.as_bytes();
    if bytes.len() < 5 || !bytes[..4].eq_ignore_ascii_case(b"card") || !bytes[4].is_ascii_digit() {
        return None;
    }
    name[4..]
        .trim_matches(|c| matches!(c, ' ' | '\t'..='\r'))
        .parse()
        .ok()
}

/// The control node of the one sound card on the camera's USB device.
pub fn node(camera: &Device, sys: &Path) -> String {
    if camera.video.is_empty() {
        return String::new();
    }
    let sys = sys.to_string_lossy();
    let video = camera.video.rsplit('/').next().unwrap_or_default();
    let interface = canonical(&format!("{sys}/video4linux/{video}/device"));
    if interface.is_empty() {
        return String::new();
    }
    let usb = parent(&interface);
    let mut found = String::new();
    // Whichever order the cards come in, one match is the answer and two are none.
    for entry in fs::read_dir(format!("{sys}/sound"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(index) = card(&name) else {
            continue;
        };
        if !entry.path().is_dir() {
            continue;
        }
        let audio = canonical(&format!("{sys}/sound/{name}/device"));
        if audio.is_empty() || parent(&audio) != usb {
            continue;
        }
        if !found.is_empty() {
            return String::new();
        }
        found = format!("/dev/snd/controlC{index}");
    }
    found
}

pub fn accepts(key: &str, value: i32) -> bool {
    (key == "level" && (0..=100).contains(&value)) || (key == "mute" && (value == 0 || value == 1))
}

// `qRound`: halves away from zero.
fn round(value: f64) -> i32 {
    (value + 0.5_f64.copysign(value)) as i32
}

fn ask<T>(call: Ioctl, request: c_ulong, argument: &mut T) -> c_int {
    call(request, ptr::from_mut(argument).cast())
}

pub fn transact(call: Ioctl, key: &str, value: i32) -> Value {
    let failure = json!({"error": tr("Cannot access the camera microphone controls.")});
    if !key.is_empty() && !accepts(key, value) {
        return failure;
    }
    // This USB mixer has two separate mono controls. Require both selectors
    // and their exact types before writing anything. Never unmute on a drag.
    let mut info = [ElemInfo::default(); 2];
    let mut raw = [ElemValue::default(); 2];
    for i in 0..2 {
        info[i].id.iface = IFACE_MIXER;
        info[i].id.name[..NAMES[i].len()].copy_from_slice(NAMES[i].as_bytes());
        if ask(call, ELEM_INFO, &mut info[i]) < 0
            || info[i].count != 1
            || info[i].kind != [TYPE_INTEGER, TYPE_BOOLEAN][i]
            || info[i].access & ACCESS_READ == 0
            || info[i].access & ACCESS_INACTIVE != 0
        {
            return failure;
        }
        raw[i].id = info[i].id;
        if ask(call, ELEM_READ, &mut raw[i]) < 0 {
            return failure;
        }
    }
    let (low, high) = (info[0].min, info[0].max);
    let (level, on) = (raw[0].value[0], raw[1].value[0]);
    if low < -1_000_000
        || high > 1_000_000
        || high <= low
        || level < low
        || level > high
        || (on != 0 && on != 1)
    {
        return failure;
    }
    let percent = |level: c_long| round(100.0 * (level - low) as f64 / (high - low) as f64);
    if !key.is_empty() {
        let i = usize::from(key == "mute");
        if info[i].access & ACCESS_WRITE == 0 {
            return failure;
        }
        let shown = if i == 1 {
            i32::from(on == 0)
        } else {
            percent(level)
        };
        if shown != value {
            let target = if i == 1 {
                c_long::from(value == 0)
            } else {
                low + c_long::from(round(((high - low) * c_long::from(value)) as f64 / 100.0))
            };
            raw[i].value[0] = target;
            if ask(call, ELEM_WRITE, &mut raw[i]) < 0
                || ask(call, ELEM_READ, &mut raw[i]) < 0
                || raw[i].value[0] != target
            {
                return json!({"error": tr("Microphone change unconfirmed. Refresh to check.")});
            }
        }
    }
    json!({
        "level": percent(raw[0].value[0]),
        "mute": raw[1].value[0] == 0,
        "levelWritable": info[0].access & ACCESS_WRITE != 0,
        "muteWritable": info[1].access & ACCESS_WRITE != 0,
    })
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

pub fn run(camera: &Device, key: &str, value: i32) -> Value {
    let sys = Path::new("/sys/class");
    let file = node(camera, sys);
    if file.is_empty() {
        return json!({"error": tr("Camera microphone unavailable.")});
    }
    let access = if key.is_empty() {
        libc::O_RDONLY
    } else {
        libc::O_RDWR
    };
    let Ok(fd) = open(&file, access) else {
        return json!({"error": tr("Cannot access the camera microphone controls.")});
    };
    if !Device::discover(sys).contains(camera) || node(camera, sys) != file {
        return json!({"error": tr("Camera changed. Reconnect and try again.")});
    }
    transact(
        &mut |request, argument| loop {
            // SAFETY: `transact` hands each request the structure it is defined
            // for, and the descriptor stays open until this function returns.
            let status = unsafe { libc::ioctl(fd.as_raw_fd(), request, argument) };
            if status >= 0 || io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break status;
            }
        },
        key,
        value,
    )
}

pub fn demo(previous: &Value, key: &str, value: i32) -> Value {
    let mut state = if previous.entries().next().is_none() {
        json!({"level": 75, "mute": false, "levelWritable": true, "muteWritable": true})
    } else {
        previous.clone()
    };
    if accepts(key, value) {
        let edit = if key == "mute" {
            Value::from(value != 0)
        } else {
            Value::from(value)
        };
        json::set(&mut state, key, edit);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use libc::c_void;
    use std::cell::{Cell, RefCell};

    #[test]
    fn camera_mixer() {
        let actual = [Cell::new(7200), Cell::new(1)];
        let writes = RefCell::new(Vec::new());
        let (read_only, wrong_shape, ignore_write) =
            (Cell::new(false), Cell::new(false), Cell::new(false));
        let mut mixer = |op: c_ulong, arg: *mut c_void| -> c_int {
            if op == ELEM_INFO {
                // SAFETY: this request arrives with the structure it is defined for.
                let info = unsafe { &mut *arg.cast::<ElemInfo>() };
                let end = info.id.name.iter().position(|&byte| byte == 0);
                let name = &info.id.name[..end.unwrap_or(info.id.name.len())];
                if info.id.iface != IFACE_MIXER {
                    return -1;
                }
                let i = name == b"Mic Volume control & mute Capture Switch";
                if !i && name != b"Mic Volume control & mute Capture Volume" {
                    return -1;
                }
                info.id.numid = 13 + u32::from(i);
                info.count = if wrong_shape.get() && i { 2 } else { 1 };
                info.access = ACCESS_READ | if read_only.get() { 0 } else { ACCESS_WRITE };
                info.kind = if i { TYPE_BOOLEAN } else { TYPE_INTEGER };
                info.max = if i { 1 } else { 7248 };
                return 0;
            }
            // SAFETY: both other requests arrive with this structure.
            let value = unsafe { &mut *arg.cast::<ElemValue>() };
            let i = value.id.numid.wrapping_sub(13) as usize;
            if i > 1 {
                return -1;
            }
            if op == ELEM_READ {
                value.value[0] = actual[i].get();
            } else if op == ELEM_WRITE {
                writes.borrow_mut().push(i);
                if !ignore_write.get() {
                    actual[i].set(value.value[0]);
                }
            } else {
                return -1;
            }
            0
        };
        let initial = transact(&mut mixer, "", -1);
        assert_eq!(initial["level"].int(0), 99);
        assert!(!initial["mute"].flag(false));
        assert!(transact(&mut mixer, "level", 101).has("error"));
        assert!(transact(&mut mixer, "mute", 2).has("error"));
        assert!(transact(&mut mixer, "unknown", 0).has("error"));
        assert!(!transact(&mut mixer, "level", 99).has("error"));
        wrong_shape.set(true);
        assert!(transact(&mut mixer, "level", 50).has("error"));
        wrong_shape.set(false);
        read_only.set(true);
        assert!(!transact(&mut mixer, "", -1)["muteWritable"].flag(false));
        assert!(transact(&mut mixer, "mute", 1).has("error"));
        read_only.set(false);
        assert!(writes.borrow().is_empty());
        assert!(transact(&mut mixer, "mute", 1)["mute"].flag(false));
        assert_eq!(actual[0].get(), 7200);
        assert_eq!(actual[1].get(), 0);
        let result = transact(&mut mixer, "level", 50);
        assert_eq!(result["level"].int(0), 50);
        assert!(result["mute"].flag(false));
        assert_eq!(actual[0].get(), 3624);
        assert_eq!(*writes.borrow(), [1, 0]);
        ignore_write.set(true);
        assert!(transact(&mut mixer, "mute", 0).has("error"));
        assert_eq!(actual[1].get(), 0);
    }
}
