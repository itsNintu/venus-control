//! Finds the camera's video and control nodes through sysfs.

use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub hid: String,
    pub video: String,
    pub serial: String,
    pub model: String,
}

const DESCRIPTOR: &[u8] = &[0x06, 0x02, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x05];

// Whatever could be read, as `QFile::readAll` returns it.
fn read(path: &Path) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Ok(mut file) = File::open(path) {
        let _ = file.read_to_end(&mut bytes);
    }
    bytes
}

/// Without the white space `QByteArray::trimmed` removes, which includes
/// the vertical tab.
pub fn trimmed(bytes: &[u8]) -> &[u8] {
    let space = |byte: &u8| matches!(byte, b'\t'..=b'\r' | b' ');
    let start = bytes
        .iter()
        .position(|byte| !space(byte))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !space(byte))
        .map_or(start, |at| at + 1);
    &bytes[start..end]
}

/// Text as `QString::fromUtf8` reads it: a leading byte order mark is
/// dropped and each byte which is not UTF-8 becomes a replacement character.
pub fn text(bytes: &[u8]) -> String {
    let mut rest = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut text = String::new();
    loop {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                text.push_str(valid);
                return text;
            }
            Err(error) => {
                let (valid, invalid) = rest.split_at(error.valid_up_to());
                text.push_str(&String::from_utf8_lossy(valid));
                text.push('\u{fffd}');
                rest = &invalid[1..];
            }
        }
    }
}

// Folders whose names start with the prefix, as `QDir::entryList` lists
// them: whatever the case of the name, sorted without regard to case.
fn nodes(folder: &Path, prefix: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map_while(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

impl Device {
    pub fn discover(sys: &Path) -> Vec<Device> {
        // Match siblings on one physical USB device. Minor numbers can change at any replug.
        let mut devices = Vec::new();
        let (cameras, hidraw) = (sys.join("video4linux"), sys.join("hidraw"));
        for node in nodes(&cameras, "video") {
            let path = cameras.join(&node);
            if trimmed(&read(&path.join("index"))) != b"0" {
                continue;
            }
            let Ok(interface) = fs::canonicalize(path.join("device")) else {
                continue;
            };
            let usb = interface.parent().unwrap_or(&interface);
            if trimmed(&read(&usb.join("idVendor"))) != b"3547"
                || trimmed(&read(&usb.join("idProduct"))) != b"0501"
            {
                continue;
            }
            let model = text(&read(&interface.join("interface"))).trim().to_owned();
            if !model.starts_with("VenusLiv Air") {
                continue;
            }
            let mut device = Device {
                hid: String::new(),
                video: format!("/dev/{node}"),
                serial: text(&read(&usb.join("serial"))).trim().to_owned(),
                model,
            };
            let below = [usb.as_os_str().as_encoded_bytes(), b"/"].concat();
            for hid in nodes(&hidraw, "hidraw") {
                let Ok(parent) = fs::canonicalize(hidraw.join(&hid).join("device")) else {
                    continue;
                };
                if !parent.as_os_str().as_encoded_bytes().starts_with(&below) {
                    continue;
                }
                let Some(hid_interface) = parent.parent() else {
                    continue;
                };
                if hid_interface.parent() == Some(usb)
                    && trimmed(&read(&hid_interface.join("bInterfaceNumber"))) == b"04"
                    && read(&parent.join("report_descriptor")).starts_with(DESCRIPTOR)
                {
                    device.hid = format!("/dev/{hid}");
                    break;
                }
            }
            devices.push(device);
        }
        devices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn device_discovery_matches_siblings() {
        let root = std::env::temp_dir().join(format!("venusctl-device-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let usb = root.join("usb/4-1");
        let hid = usb.join("4-1:1.4/0003:3547:0501.0001");
        fs::create_dir_all(&hid).unwrap();
        fs::create_dir_all(usb.join("4-1:1.0")).unwrap();
        fs::create_dir_all(root.join("video4linux/video17")).unwrap();
        fs::create_dir_all(root.join("hidraw/hidraw6")).unwrap();
        fs::write(usb.join("idVendor"), "3547").unwrap();
        fs::write(usb.join("idProduct"), "0501").unwrap();
        fs::write(usb.join("serial"), "example").unwrap();
        fs::write(usb.join("4-1:1.0/interface"), "VenusLiv Air-CAM_example").unwrap();
        fs::write(usb.join("4-1:1.4/bInterfaceNumber"), "04").unwrap();
        fs::write(hid.join("report_descriptor"), DESCRIPTOR).unwrap();
        fs::write(root.join("video4linux/video17/index"), "0").unwrap();
        symlink(usb.join("4-1:1.0"), root.join("video4linux/video17/device")).unwrap();
        symlink(&hid, root.join("hidraw/hidraw6/device")).unwrap();
        let devices = Device::discover(&root);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].hid, "/dev/hidraw6");
        assert_eq!(devices[0].video, "/dev/video17");
        assert_eq!(devices[0].serial, "example");
        assert_eq!(devices[0].model, "VenusLiv Air-CAM_example");
        fs::write(usb.join("4-1:1.4/bInterfaceNumber"), "00").unwrap();
        assert!(Device::discover(&root)[0].hid.is_empty());
        fs::write(usb.join("idProduct"), "0007").unwrap();
        assert!(Device::discover(&root).is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn text_reads_as_the_original_did() {
        assert_eq!(trimmed(b" \t\x0b\x0c\r\n3547\n"), b"3547");
        assert_eq!(trimmed(b"\n \n"), b"");
        assert_eq!(text(b"\xef\xbb\xbfAir"), "Air");
        assert_eq!(text(b"a\xe2\x82z\xff"), "a\u{fffd}\u{fffd}z\u{fffd}");
        assert_eq!(text("\u{20ac}".as_bytes()), "\u{20ac}");
    }
}
