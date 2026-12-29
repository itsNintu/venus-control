//! The camera's control interface, through hidraw.

use crate::{
    device::{self, Device},
    i18n::tr,
};
use libc::{c_int, c_ulong};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    mem::size_of,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[repr(C)]
#[derive(Default)]
struct RawInfo {
    bustype: u32,
    vendor: i16,
    product: i16,
}

// _IOR('H', number, size), as linux/hidraw.h builds its requests.
const fn request(number: c_ulong, size: usize) -> c_ulong {
    2 << 30 | (size as c_ulong) << 16 | (b'H' as c_ulong) << 8 | number
}
const RAW_INFO: c_ulong = request(3, size_of::<RawInfo>());
const RAW_UNIQ: c_ulong = request(8, size_of::<[u8; 256]>());

fn ioctl<T>(file: &File, number: c_ulong, argument: &mut T) -> c_int {
    // SAFETY: each request above is sized from the type it is passed with.
    unsafe { libc::ioctl(file.as_raw_fd(), number, std::ptr::from_mut(argument)) }
}

// The advisory lock every instance takes, without waiting for it.
fn lock(file: &File) -> io::Result<()> {
    // SAFETY: the descriptor is open for as long as `file` is borrowed.
    match unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

// The system's own words for an error, as `strerror` gives them.
fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    let end = text.rfind(" (os error ").unwrap_or(text.len());
    text[..end].to_owned()
}

#[derive(Default)]
pub struct Hid {
    pub error: String,
    file: Option<File>,
}

impl Hid {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&mut self, device: &Device) -> bool {
        if device.hid.is_empty() {
            self.error = tr("Camera control interface missing. Check the USB cable.");
            return false;
        }
        let path = device.hid.split('\0').next().unwrap_or_default();
        self.file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => Some(file),
            Err(error) => {
                self.error = if error.raw_os_error() == Some(libc::EACCES) {
                    tr(
                        "USB controls need permission. Authorize this camera for the current connection or install the Venus udev rule.",
                    )
                } else {
                    tr("Cannot open camera controls (%1)").replace("%1", &reason(&error))
                };
                None
            }
        };
        let Some(file) = &self.file else {
            return false;
        };
        let mut info = RawInfo::default();
        let mut serial = [0u8; 256];
        if ioctl(file, RAW_INFO, &mut info) < 0
            || info.vendor != 0x3547
            || info.product != 0x0501
            || ioctl(file, RAW_UNIQ, &mut serial) < 0
            || device::text(serial.split(|byte| *byte == 0).next().unwrap_or_default())
                != device.serial
            || !Device::discover(Path::new("/sys/class")).contains(device)
        {
            self.error = tr("Camera changed. Reconnect and try again.");
            return false;
        }
        // Each operation holds a lock just through its readback. A terminal
        // command and a window starting together can share the camera in turn.
        let deadline = Instant::now() + Duration::from_millis(2400);
        let mut delay = 15;
        while let Err(error) = lock(file) {
            let waiting = matches!(error.raw_os_error(), Some(libc::EWOULDBLOCK | libc::EINTR));
            if !waiting || Instant::now() >= deadline {
                self.error = tr("Camera controls busy. Close the other instance and retry.");
                return false;
            }
            thread::sleep(Duration::from_millis(delay));
            delay = (delay * 2).min(100);
        }
        true
    }

    pub fn send(&mut self, data: &[u8]) -> bool {
        let sent = data.len() == 1024
            && data[0] == 5
            && self
                .file
                .as_ref()
                .is_some_and(|mut file| file.write(data).is_ok_and(|count| count == data.len()));
        if !sent {
            self.error = tr("USB write failed. Check the camera connection.");
        }
        sent
    }

    pub fn receive(&mut self, timeout_ms: i32) -> Vec<u8> {
        let mut poll = libc::pollfd {
            fd: self.file.as_ref().map_or(-1, AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll` is the one entry the count announces.
        let ready = unsafe { libc::poll(&mut poll, 1, timeout_ms) };
        if ready == 0
            || (ready < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR))
        {
            return Vec::new();
        }
        let mut bytes = vec![0; 1024];
        let count = match self.file.as_ref() {
            Some(mut file) if ready > 0 => file.read(&mut bytes),
            _ => Err(io::ErrorKind::NotConnected.into()),
        };
        match count {
            Ok(count) if count > 0 => {
                bytes.truncate(count);
                bytes
            }
            Err(error) if matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::EINTR)) => {
                Vec::new()
            }
            _ => {
                self.error = tr("Camera disconnected");
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn node(path: &Path) -> Device {
        Device {
            hid: path.to_string_lossy().into_owned(),
            ..Device::default()
        }
    }

    #[test]
    fn requests_match_the_kernel_headers() {
        assert_eq!(size_of::<RawInfo>(), 8);
        assert_eq!([RAW_INFO, RAW_UNIQ], [0x8008_4803, 0x8100_4808]);
    }

    #[test]
    fn refuses_what_is_not_the_camera() {
        let dir = std::env::temp_dir().join(format!("venusctl-hid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut hid = Hid::new();
        assert!(!hid.open(&Device::default()));
        assert_eq!(
            hid.error,
            "Camera control interface missing. Check the USB cable."
        );
        assert!(!hid.open(&node(&dir.join("missing"))));
        assert_eq!(
            hid.error,
            "Cannot open camera controls (No such file or directory)"
        );
        let file = dir.join("hidraw0");
        fs::write(&file, [5u8; 1024]).unwrap();
        std::os::unix::fs::symlink(&file, dir.join("link")).unwrap();
        assert!(!hid.open(&node(&dir.join("link"))));
        assert_eq!(
            hid.error,
            "Cannot open camera controls (Too many levels of symbolic links)"
        );
        // An ordinary file answers no HID request.
        assert!(!hid.open(&node(&file)));
        assert_eq!(hid.error, "Camera changed. Reconnect and try again.");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        // SAFETY: geteuid only reads the process's credentials.
        if unsafe { libc::geteuid() } != 0 {
            assert!(!hid.open(&node(&file)));
            assert!(hid.error.starts_with("USB controls need permission."));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reports_pass_through_unchanged() {
        let dir = std::env::temp_dir().join(format!("venusctl-hid-io-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut unopened = Hid::new();
        assert!(!unopened.send(&[5; 1024]));
        assert_eq!(
            unopened.error,
            "USB write failed. Check the camera connection."
        );
        let started = Instant::now();
        assert!(Hid::new().receive(30).is_empty());
        assert!(started.elapsed() >= Duration::from_millis(30));

        let file = dir.join("reports");
        let open = || {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&file)
                .unwrap()
        };
        let mut hid = Hid {
            error: String::new(),
            file: Some(open()),
        };
        let mut report = vec![5u8; 1024];
        report[1] = 9;
        assert!(hid.send(&report));
        assert!(!hid.send(&report[..1023]));
        report[0] = 4;
        assert!(!hid.send(&report));
        report[0] = 5;
        assert_eq!(fs::read(&file).unwrap(), report);
        hid.error.clear();
        // The descriptor now sits at the end of the file, where a read gives nothing.
        assert!(hid.receive(10).is_empty());
        assert_eq!(hid.error, "Camera disconnected");
        let mut hid = Hid {
            error: String::new(),
            file: Some(open()),
        };
        assert_eq!(hid.receive(10), report);
        assert!(hid.error.is_empty());

        let other = open();
        assert!(lock(&other).is_ok());
        assert_eq!(
            lock(hid.file.as_ref().unwrap()).unwrap_err().raw_os_error(),
            Some(libc::EWOULDBLOCK)
        );
        drop(other);
        // A program which another test is starting holds a copy of every
        // open file, and so of the lock, until it is on its own.
        let released = Instant::now();
        while lock(hid.file.as_ref().unwrap()).is_err() {
            assert!(released.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(2));
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
