//! Three named presets per camera, kept as files the user can read.

use crate::{
    controls, device,
    i18n::tr,
    json::{self, Q},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::{CString, OsStr, OsString},
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
};

// A path as `QDir::cleanPath` leaves it: without "." parts, doubled or
// closing slashes, and with each ".." taken out along with the folder
// before it. Qt's own steps are kept, since they leave a second slash
// behind here and there: after the root when parts before more slashes are
// taken out, and after a ".." with nothing left to take out.
fn clean(path: &[u8]) -> Vec<u8> {
    let (size, rooted) = (path.len(), usize::from(path.starts_with(b"/")));
    // The length of the part which starts here, if that is "." or "..".
    let dots = |at: usize| {
        let part = path[at..].split(|&byte| byte == b'/').next();
        part.filter(|part| matches!(*part, b"." | b".."))
            .map_or(0, <[u8]>::len)
    };
    // Nothing changes before the first part or slash which has to go.
    let (mut at, mut parted) = (rooted, true);
    while at < size && !(parted && dots(at) > 0) {
        if parted && path[at] == b'/' && at > 0 {
            at -= 1;
            break;
        }
        parted = path[at] == b'/';
        at += 1;
    }
    let (mut tidy, mut floor) = (path[..at].to_vec(), rooted);
    while at < size {
        if path[at] == b'/' {
            tidy.push(b'/');
            while at < size && path[at] == b'/' {
                at += 1;
            }
        }
        match dots(at) {
            0 => {
                let part = path[at..].split(|&byte| byte == b'/').next();
                tidy.extend_from_slice(part.unwrap_or_default());
                at += part.map_or(0, <[u8]>::len);
            }
            2 if tidy.len() == floor => {
                // Nothing is left to take out, so this one stays and
                // nothing after it gets above it.
                tidy.extend_from_slice(b"..");
                at += 2;
                if at < size {
                    tidy.push(b'/');
                    at += 1;
                }
                floor = tidy.len();
            }
            dots => {
                if dots == 2 {
                    tidy.truncate(tidy.len().saturating_sub(1).max(floor));
                    while tidy.len() > floor && !tidy.ends_with(b"/") {
                        tidy.pop();
                    }
                }
                at += dots;
                while at < size && tidy.len() > floor && tidy.ends_with(b"/") {
                    tidy.pop();
                }
                if tidy.len() == floor {
                    at = size.min(at + 1);
                    while rooted == 0 && at < size && path[at] == b'/' {
                        at += 1;
                    }
                }
            }
        }
    }
    if tidy.is_empty() && size > 0 {
        tidy.push(b'.');
    }
    if tidy.len() > 1 && tidy.ends_with(b"/") {
        tidy.pop();
    }
    tidy
}

// Where Qt keeps the settings of the application named "venus", given the
// XDG_CONFIG_HOME and HOME of the environment.
fn config(folder: &[u8], home: &[u8]) -> String {
    let (folder, home) = (device::text(folder), device::text(home));
    if folder.starts_with('/') {
        return folder + "/venus";
    }
    let home = clean(if home.is_empty() { "/" } else { &home }.as_bytes());
    String::from_utf8_lossy(&home).into_owned() + "/.config/venus"
}

pub fn path(serial: &str, slot: i32, base: Option<&Path>) -> PathBuf {
    let variable = |name| env::var_os(name).unwrap_or_default().into_vec();
    let mut file = base
        .filter(|base| !base.as_os_str().is_empty())
        .map_or_else(
            || config(&variable("XDG_CONFIG_HOME"), &variable("HOME")).into(),
            |base| base.as_os_str().to_owned(),
        );
    let id: String = Sha256::digest(serial)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    file.push(format!("/presets/{id}/{slot}.json"));
    file.into()
}

// The words Qt has for a failed system call: its own for the common ones
// and the system's for the rest.
fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    match error.raw_os_error() {
        Some(libc::EACCES) => "Permission denied".into(),
        Some(libc::EMFILE) => "Too many open files".into(),
        Some(libc::ENOENT) => "No such file or directory".into(),
        Some(libc::ENOSPC) => "No space left on device".into(),
        _ => text[..text.rfind(" (os error ").unwrap_or(text.len())]
            .trim()
            .to_owned(),
    }
}

pub fn read(file: &Path) -> Result<Value, String> {
    if file.as_os_str().is_empty() {
        return Err("No file name specified".into());
    }
    let input = File::open(file).map_err(|error| reason(&error))?;
    let size = |input: &File| input.metadata().map_or(0, |about| about.len());
    if input.metadata().is_ok_and(|about| about.is_dir()) {
        return Err("file to open is a directory".into());
    }
    let mut bytes = Vec::new();
    let _ = (&input).take(65537).read_to_end(&mut bytes);
    let doc = json::parse(&bytes).unwrap_or_default();
    let name = doc["name"].text();
    if size(&input) > 65536
        || doc["version"].int(0) != 1
        || doc["settings"].entries().next().is_none()
        || name.trim().is_empty()
        || name.encode_utf16().count() > 36
    {
        return Err(tr("Invalid preset file."));
    }
    Ok(doc)
}

// Whether the user may do this with the file, as `access` answers it.
fn may(path: &Path, how: libc::c_int) -> bool {
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|name| {
        // SAFETY: `name` is a terminated string which outlives the call.
        unsafe { libc::access(name.as_ptr(), how) == 0 }
    })
}

// The folder a file is in, going by its whole and tidied name alone as
// Qt does.
fn folder(file: &[u8]) -> Vec<u8> {
    let mut whole = Vec::new();
    if !file.starts_with(b"/") {
        whole = env::current_dir().map_or(whole, |here| here.into_os_string().into_vec());
    }
    if file != b"." {
        if !whole.is_empty() && !whole.ends_with(b"/") {
            whole.push(b'/');
        }
        whole.extend_from_slice(file);
    }
    let mut tidy = clean(&whole);
    if !whole.ends_with(b"/") {
        match tidy.iter().rposition(|&byte| byte == b'/') {
            Some(at) => tidy.truncate(at.max(1)),
            None => tidy = b".".to_vec(),
        }
    }
    tidy
}

// What a save replaces: the file itself or what it links to. Qt follows
// the links by name, whatever the folders on the way really are, reads
// those names as text, and keeps to the first link after 128 of them.
fn target(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().as_bytes().to_vec();
    for hop in 1.. {
        let Ok(link) = fs::read_link(OsStr::from_bytes(&name)) else {
            break;
        };
        if hop == 128 {
            return file.to_owned();
        }
        let link = device::text(link.as_os_str().as_bytes());
        name = clean(&if link.starts_with('/') {
            link.into_bytes()
        } else {
            [&folder(&name), &b"/"[..], link.as_bytes()].concat()
        });
    }
    OsString::from_vec(name).into()
}

// A spare name next to a file, as Qt makes them up: six random letters
// after a dot.
fn spare(target: &Path) -> PathBuf {
    let mut letters = [0u8; 6];
    // SAFETY: the buffer is as long as stated.
    unsafe { libc::getrandom(letters.as_mut_ptr().cast(), letters.len(), 0) };
    let letters = letters.map(|drawn| {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"[usize::from(drawn) % 52]
    });
    let name = [target.as_os_str().as_bytes(), &b"."[..], &letters[..]].concat();
    OsString::from_vec(clean(&name)).into()
}

// The file to fill. It has no name until it is whole where the system can
// keep one so, which Qt asks for first, and a spare name elsewhere.
fn fresh(target: &Path, mode: u32, nameless: bool) -> io::Result<(File, Option<PathBuf>)> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).mode(mode);
    if nameless {
        let name = spare(target);
        let folder = name
            .parent()
            .filter(|folder| !folder.as_os_str().is_empty());
        match options
            .clone()
            .custom_flags(libc::O_TMPFILE)
            .open(folder.unwrap_or(Path::new(".")))
        {
            Err(error) if matches!(error.raw_os_error(), Some(libc::EOPNOTSUPP | libc::EISDIR)) => {
            }
            opened => return Ok((opened?, None)),
        }
    }
    let mut taken = io::Error::from_raw_os_error(libc::EEXIST);
    for _ in 0..16 {
        let name = spare(target);
        match options.clone().create_new(true).open(&name) {
            Err(error) if error.raw_os_error() == Some(libc::EEXIST) => taken = error,
            opened => return Ok((opened?, Some(name))),
        }
    }
    Err(taken)
}

// Give a file without a name one.
fn link(output: &File, name: &Path) -> io::Result<()> {
    let from = CString::new(format!("/proc/self/fd/{}", output.as_raw_fd()))?;
    let to = CString::new(name.as_os_str().as_bytes())?;
    // SAFETY: both names are terminated strings which outlive the call.
    let linked = unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::AT_SYMLINK_FOLLOW,
        )
    };
    if linked == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

// Fill a new file and give it the place of the old one, all of it or none.
// It is private until it takes over the permissions the old one leaves.
fn install(target: &Path, mode: Option<u32>, data: &[u8], nameless: bool) -> Result<(), String> {
    let (mut output, mut name) =
        fresh(target, mode.map_or(0o666, |_| 0o600), nameless).map_err(|error| reason(&error))?;
    if let Some(mode) = mode {
        let _ = output.set_permissions(Permissions::from_mode(mode));
    }
    let named = |error: io::Error| reason(&error);
    let saved = output.write_all(data).map_err(named).and_then(|()| {
        let _ = output.sync_data();
        if name.is_none() {
            match link(&output, target) {
                Err(error) if error.raw_os_error() == Some(libc::EEXIST) => {}
                linked => return linked.map_err(named),
            }
            // Only a file with a name can take the place of another.
            name = (0..16)
                .map(|_| spare(target))
                .find(|spare| link(&output, spare).is_ok());
        }
        let name = name.as_ref().ok_or("Unknown error")?;
        fs::rename(name, target).map_err(named)
    });
    if let (Err(_), Some(name)) = (&saved, name) {
        let _ = fs::remove_file(name);
    }
    saved
}

fn writable(path: &Path) -> bool {
    may(path, libc::W_OK)
}

// Replace the file in one step, with the checks, modes and messages of the
// QSaveFile which wrote presets before.
pub fn replace(file: &Path, data: &[u8]) -> Result<(), String> {
    if file.exists() && !writable(file) {
        return Err(format!("Existing file {} is not writable", file.display()));
    }
    if file.is_dir() {
        return Err("Filename refers to a directory".into());
    }
    let target = target(file);
    if fs::metadata(&target).is_ok_and(|about| !about.is_file()) {
        return Err(format!(
            "QSaveFile cannot open '{}' without direct write fallback enabled: target exists and is not a regular file.",
            file.display()
        ));
    }
    // The new file takes over the permissions of the one it replaces, and
    // its owner may do with it whatever the user could with the old one.
    let mode = fs::metadata(file).ok().map(|about| {
        [
            (libc::R_OK, 0o400),
            (libc::W_OK, 0o200),
            (libc::X_OK, 0o100),
        ]
        .iter()
        .filter(|(how, _)| may(file, *how))
        .fold(about.permissions().mode() & 0o777, |mode, (_, bit)| {
            mode | bit
        })
    });
    // A file made without a name gets one by way of /proc, so without
    // that it has one from the start.
    install(&target, mode, data, Path::new("/proc/version").exists())
}

pub fn save(file: &Path, name: &str, state: &Value, overwrite: bool) -> Result<(), String> {
    if !overwrite && file.exists() {
        return Err(tr("This slot is already in use."));
    }
    if name.trim().is_empty()
        || name.encode_utf16().count() > 36
        || state.entries().next().is_none()
    {
        return Err(tr("Choose a preset name up to 36 characters long."));
    }
    let mut settings = controls::snapshot(state);
    for (key, raw) in state.entries() {
        if raw["enable"].int(0) != 1 {
            json::take(&mut settings, key);
        }
    }
    if state["face"]["cur"].int(0) == 1 {
        json::take(&mut settings, "spot");
    }
    let named = file.as_os_str().as_bytes();
    if named.is_empty() || fs::create_dir_all(OsStr::from_bytes(&folder(named))).is_err() {
        return Err(tr("Could not create the preset folder."));
    }
    let doc = json!({"version": 1, "name": name.trim(), "settings": settings});
    replace(file, json::indented(&doc).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink, process};

    // A folder of its own for one test, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let folder = env::temp_dir().join(format!("venus-presets-{name}-{}", process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn parsed(text: &str) -> Value {
        json::parse(text.as_bytes()).unwrap_or_default()
    }

    fn sample() -> Value {
        controls::unpack(parsed(include_str!("example.json")).items())
    }

    fn mode(file: &Path) -> u32 {
        fs::metadata(file).map_or(0, |about| about.permissions().mode() & 0o7777)
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .map(|entries| {
                entries
                    .map_while(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn named(file: &Path) -> String {
        read(file).unwrap_or_default()["name"].text().to_owned()
    }

    // Whether files can be made without a name here, as nearly everywhere.
    fn nameless(scratch: &Scratch) -> bool {
        let made = fresh(
            &scratch.file("probe"),
            0o600,
            Path::new("/proc/version").exists(),
        );
        match made {
            Ok((_, Some(name))) => {
                let _ = fs::remove_file(name);
                false
            }
            made => made.is_ok(),
        }
    }

    const INVALID: &str = "Invalid preset file.";
    const NAME: &str = "Choose a preset name up to 36 characters long.";

    #[test]
    fn paths_are_named_after_the_serial() {
        let named = |serial: &str, slot: i32, base: &str| {
            path(serial, slot, Some(Path::new(base)))
                .to_str()
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(
            named("example", 1, "/base"),
            "/base/presets/50d858e0985ecc7f/1.json"
        );
        assert_eq!(
            named("", 3, "/base"),
            "/base/presets/e3b0c44298fc1c14/3.json"
        );
        assert_eq!(
            named("EXAMPLE", 2, "/base"),
            "/base/presets/f2e8378c30d317ab/2.json"
        );
        assert_eq!(
            named(" example ", 1, "/base"),
            "/base/presets/49ca6d9832a8a629/1.json"
        );
        assert_eq!(
            named("К\u{e1}мера-\u{2713}", 1, "/base"),
            "/base/presets/edad95d117b2fe77/1.json"
        );
        assert_eq!(
            named("with/slash", 1, "/base"),
            "/base/presets/bdd3e041c458db22/1.json"
        );
        // Neither the slot nor the folder is checked or tidied here.
        assert_eq!(
            named("example", -1, "/base"),
            "/base/presets/50d858e0985ecc7f/-1.json"
        );
        assert_eq!(
            named("example", i32::MAX, "/base"),
            "/base/presets/50d858e0985ecc7f/2147483647.json"
        );
        assert_eq!(
            named("example", 1, "relative/dir"),
            "relative/dir/presets/50d858e0985ecc7f/1.json"
        );
        assert_eq!(
            named("example", 1, "/trailing/"),
            "/trailing//presets/50d858e0985ecc7f/1.json"
        );
        let usual = path("example", 1, None);
        assert!(usual.ends_with("venus/presets/50d858e0985ecc7f/1.json"));
        assert_eq!(path("example", 1, Some(Path::new(""))), usual);
    }

    #[test]
    fn presets_survive_a_restart() {
        let scratch = Scratch::new("restart");
        let file = scratch.file("a/b/1.json");
        let state = sample();
        assert_eq!(save(&file, "  Padded name \t", &state, false), Ok(()));
        let doc = read(&file).unwrap_or_default();
        assert_eq!(doc.keys(), ["name", "settings", "version"]);
        assert_eq!(
            (doc["version"].clone(), doc["name"].text()),
            (json!(1), "Padded name")
        );
        // Face tracking is on, so the focus point is its to choose.
        let mut settings = controls::snapshot(&state);
        json::take(&mut settings, "spot");
        assert_eq!(doc["settings"], settings);
        assert_eq!(
            fs::read_to_string(&file).unwrap_or_default(),
            json::indented(&doc)
        );

        assert_eq!(
            save(&file, "Other", &state, false),
            Err("This slot is already in use.".into())
        );
        assert_eq!(
            save(&file, "", &state, false),
            Err("This slot is already in use.".into())
        );
        assert_eq!(
            read(&file).unwrap_or_default()["name"].text(),
            "Padded name"
        );
        let mut free = state.clone();
        free["face"]["cur"] = json!(0);
        free["ev"]["enable"] = json!(2);
        assert_eq!(save(&file, "Other", &free, true), Ok(()));
        let doc = read(&file).unwrap_or_default();
        assert_eq!(doc["name"].text(), "Other");
        assert!(doc["settings"].has("spot") && !doc["settings"].has("ev"));
        assert_eq!(
            fs::read_dir(scratch.file("a/b"))
                .map(Iterator::count)
                .unwrap_or(0),
            1
        );

        // Only what is switched on is kept, whatever else the state holds.
        let odd = parsed(
            r#"{"zoom":{"cur":2,"isAuto":2,"enable":1},"junk":5,"no_enable":{"cur":1},"off":{"cur":3,"isAuto":2,"enable":0}}"#,
        );
        assert_eq!(save(&file, "Junk", &odd, true), Ok(()));
        assert_eq!(
            fs::read_to_string(&file).unwrap_or_default(),
            "{\n    \"name\": \"Junk\",\n    \"settings\": {\n        \"zoom\": {\n            \"cur\": 2,\n            \"isAuto\": 2\n        }\n    },\n    \"version\": 1\n}\n"
        );
        // Which can leave a preset nothing reads back.
        let off = parsed(r#"{"zoom":{"cur":2,"isAuto":2,"enable":2}}"#);
        assert_eq!(save(&file, "Nothing", &off, true), Ok(()));
        assert_eq!(
            fs::read_to_string(&file).unwrap_or_default(),
            "{\n    \"name\": \"Nothing\",\n    \"settings\": {\n    },\n    \"version\": 1\n}\n"
        );
        assert_eq!(read(&file), Err(INVALID.into()));
    }

    #[test]
    fn names_fit_the_button() {
        let scratch = Scratch::new("names");
        let state = sample();
        let smile = "\u{1f600}";
        for (at, (name, kept)) in [
            ("n".repeat(36), Some("n".repeat(36))),
            (format!(" {} ", "n".repeat(34)), Some("n".repeat(34))),
            (smile.repeat(18), Some(smile.repeat(18))),
            (
                "N\u{e4}me \u{2713}".into(),
                Some("N\u{e4}me \u{2713}".into()),
            ),
            (
                "a\u{1}b\tc\u{7f}\u{2028}".into(),
                Some("a\u{1}b\tc\u{7f}".into()),
            ),
            ("line1\nline2".into(), Some("line1\nline2".into())),
            (String::new(), None),
            ("   ".into(), None),
            ("\u{a0}\u{a0}".into(), None),
            ("n".repeat(37), None),
            // Counted before the spaces around it go.
            (format!(" {} ", "n".repeat(35)), None),
            (smile.repeat(19), None),
        ]
        .into_iter()
        .enumerate()
        {
            let file = scratch.file(&format!("{at}.json"));
            match kept {
                Some(kept) => {
                    assert_eq!(save(&file, &name, &state, false), Ok(()), "{name:?}");
                    assert_eq!(read(&file).unwrap_or_default()["name"].text(), kept);
                }
                None => {
                    assert_eq!(
                        save(&file, &name, &state, false),
                        Err(NAME.into()),
                        "{name:?}"
                    );
                    assert_eq!(read(&file), Err("No such file or directory".into()));
                }
            }
        }
        let file = scratch.file("empty.json");
        assert_eq!(save(&file, "Desk", &json!({}), false), Err(NAME.into()));
        assert!(!file.exists());
        let text = fs::read_to_string(scratch.file("3.json")).unwrap_or_default();
        assert!(text.starts_with("{\n    \"name\": \"N\u{e4}me \u{2713}\",\n"));
        let text = fs::read_to_string(scratch.file("4.json")).unwrap_or_default();
        assert!(text.starts_with("{\n    \"name\": \"a\\u0001b\\tc\u{7f}\",\n"));
    }

    #[test]
    fn only_sound_presets_are_read() {
        let scratch = Scratch::new("read");
        let file = scratch.file("1.json");
        let loaded = |bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            read(&file).map(|doc| json::compact(&doc))
        };
        let good = r#"{"version":1,"name":"Desk","settings":{"zoom":{"cur":2,"isAuto":2}}}"#;
        let sorted = r#"{"name":"Desk","settings":{"zoom":{"cur":2,"isAuto":2}},"version":1}"#;
        assert_eq!(loaded(good.as_bytes()), Ok(sorted.into()));
        // The name field of the earlier app cut a 36th unit off an emoji.
        let cut = good.replace("Desk", &format!("{}\\ud83d", "n".repeat(35)));
        let mended = sorted.replace("Desk", &format!("{}\u{fffd}", "n".repeat(35)));
        assert_eq!(loaded(cut.as_bytes()), Ok(mended));
        assert_eq!(
            loaded(format!("\u{feff}{good}").as_bytes()),
            Ok(sorted.into())
        );
        assert_eq!(
            loaded(b"{\r\n \"version\" : 1.0,\r\n \"name\" : \"  Desk  \",\r\n \"settings\" : { \"wb\" : { \"cur\" : 5.0e3 } }, \"more\": [1]\r\n}\r\n"),
            Ok(r#"{"more":[1],"name":"  Desk  ","settings":{"wb":{"cur":5000}},"version":1}"#.into())
        );
        assert_eq!(
            loaded(br#"{"version":2,"name":"First","settings":{"a":1},"version":1,"name":"Last"}"#),
            Ok(r#"{"name":"Last","settings":{"a":1},"version":1}"#.into())
        );
        let padded = |size: usize| format!("{good}{}", " ".repeat(size - good.len()));
        assert_eq!(loaded(padded(65536).as_bytes()), Ok(sorted.into()));
        assert_eq!(loaded(padded(65537).as_bytes()), Err(INVALID.into()));
        assert_eq!(loaded(padded(100_000).as_bytes()), Err(INVALID.into()));
        let name = |name: &str| {
            loaded(format!(r#"{{"version":1,"name":{name},"settings":{{"a":1}}}}"#).as_bytes())
                .is_ok()
        };
        assert!(
            name(&format!("\"{}\"", "n".repeat(36))) && !name(&format!("\"{}\"", "n".repeat(37)))
        );
        assert!(
            name(&format!("\"{}\"", "\u{1f600}".repeat(18)))
                && !name(&format!("\"{}\"", "\u{1f600}".repeat(19)))
        );
        assert!(name(r#""N\u00e4me \u2713 \ud83d\ude00""#));
        assert!(!name(&format!("\" {} \"", "n".repeat(35))));
        for unnamed in [r#""""#, r#""   ""#, "5", "null"] {
            assert!(!name(unnamed), "{unnamed}");
        }
        for bad in [
            "{bad",
            "",
            " \n ",
            r#"[{"version":1,"name":"Desk","settings":{"a":1}}]"#,
            r#"{"version":1,"name":"Desk","settings":{"a":1}}x"#,
            r#"{"version":1,"name":"Desk","settings":{"a":1},}"#,
            r#"{"version":2,"name":"Desk","settings":{"a":1}}"#,
            r#"{"version":"1","name":"Desk","settings":{"a":1}}"#,
            r#"{"version":1.5,"name":"Desk","settings":{"a":1}}"#,
            r#"{"version":true,"name":"Desk","settings":{"a":1}}"#,
            r#"{"name":"Desk","settings":{"a":1}}"#,
            r#"{"version":1,"name":"Desk","settings":{}}"#,
            r#"{"version":1,"name":"Desk","settings":[1]}"#,
            r#"{"version":1,"name":"Desk","settings":"zoom"}"#,
            r#"{"version":1,"name":"Desk"}"#,
            r#"{"version":1,"settings":{"a":1}}"#,
        ] {
            assert_eq!(loaded(bad.as_bytes()), Err(INVALID.into()), "{bad}");
        }
        assert_eq!(
            read(&scratch.file("missing.json")),
            Err("No such file or directory".into())
        );
        assert_eq!(read(&scratch.0), Err("file to open is a directory".into()));

        // As after a preset someone broke by hand: the slot stays in use.
        let slot = path("example", 1, Some(&scratch.0));
        fs::create_dir_all(slot.parent().unwrap_or(&scratch.0)).unwrap();
        fs::write(&slot, "{bad").unwrap();
        assert_eq!(read(&slot), Err(INVALID.into()));
        assert_eq!(
            save(&slot, "Wide", &sample(), false),
            Err("This slot is already in use.".into())
        );
        assert_eq!(save(&slot, "Wide", &sample(), true), Ok(()));
        assert_eq!(read(&slot).unwrap_or_default()["name"].text(), "Wide");
    }

    #[test]
    fn a_blocked_folder_is_reported() {
        let scratch = Scratch::new("blocked");
        fs::write(scratch.file("blocked"), "not a directory").unwrap();
        let file = scratch.file("blocked/presets/1.json");
        assert_eq!(
            save(&file, "Desk", &sample(), false),
            Err("Could not create the preset folder.".into())
        );
        assert!(!file.exists());
        assert_eq!(
            fs::read_to_string(scratch.file("blocked")).unwrap_or_default(),
            "not a directory"
        );
    }

    // Every result below is what Qt 6.12 gave for the same input.
    #[test]
    fn paths_are_tidied_as_qt_did() {
        for (path, tidy) in [
            ("", ""),
            ("/", "/"),
            ("//", "/"),
            (".", "."),
            ("./", "."),
            ("..", ".."),
            ("../", ".."),
            ("a", "a"),
            ("a/", "a"),
            ("a//", "a"),
            ("a/.", "a"),
            ("a/..", "."),
            ("a/../..", ".."),
            ("a/../../a", "../a"),
            ("/..", "/.."),
            ("/../", "/.."),
            ("/../..", "/../.."),
            ("/a/..", "/"),
            ("/a/../a", "/a"),
            ("/a/../..", "/.."),
            ("/a/../../a", "/../a"),
            ("/a/./a", "/a/a"),
            ("a//./a", "a/a"),
            ("a/a/../.", "a"),
            ("///a//a/", "/a/a"),
            ("a/.../../a", "a/a"),
            ("/.a/./a.", "/.a/a."),
            ("..a/../a..", "a.."),
            ("/home//u/./x/../y", "/home/u/y"),
            ("./relative/../home/", "home"),
            ("/b.c/x y/. /..//.a", "/b.c/x y/.a"),
            // Its oddities: a second slash after the root or after a ".."
            // which leads nowhere, and none where the path starts.
            ("/a/..//a", "//a"),
            ("a/..//a", "a"),
            ("/.//a", "//a"),
            (".//a", "a"),
            ("//.//a", "//a"),
            ("/a/a/..//a", "/a/a"),
            ("..//a", "..//a"),
            ("/..//a", "/..//a"),
            ("//..//a", "/..//a"),
            (".././/a", "../a"),
            ("/.././/a", "/..//a"),
            ("a/../..//a", "..//a"),
            ("/..//", "/../"),
            ("..//.", "../"),
            ("..//../a./-/ ", "../a./-/ "),
        ] {
            assert_eq!(
                String::from_utf8_lossy(&clean(path.as_bytes())),
                tidy,
                "{path:?}"
            );
        }
    }

    #[test]
    fn the_settings_folder_follows_the_environment() {
        for (folder, home, kept) in [
            (&b"/abs/xdg"[..], &b"/home/u"[..], "/abs/xdg/venus"),
            (b"/abs/xdg/", b"/home/u", "/abs/xdg//venus"),
            (
                b"/abs//xdg/./x/../y",
                b"/home/u",
                "/abs//xdg/./x/../y/venus",
            ),
            (b"/", b"/home/u", "//venus"),
            (b"relative/xdg", b"/home/u", "/home/u/.config/venus"),
            (b"~/x", b"/home/u", "/home/u/.config/venus"),
            (b"", b"/home/u", "/home/u/.config/venus"),
            (b"", b"/home/u/", "/home/u/.config/venus"),
            (b"", b"/home//u/./x/../y", "/home/u/y/.config/venus"),
            (b"", b"/home/u/..", "/home/.config/venus"),
            (b"", b"/..", "/../.config/venus"),
            (b"", b"relative/home", "relative/home/.config/venus"),
            (b"", b"../up", "../up/.config/venus"),
            (b"", b".", "./.config/venus"),
            (b"", b"", "//.config/venus"),
            (b"", b"/", "//.config/venus"),
            (b"", b"//", "//.config/venus"),
            (b"", b"/home/u ", "/home/u /.config/venus"),
            // Read as text, which loses what is not.
            (b"\xef\xbb\xbf/home/u", b"/h", "/home/u/venus"),
            (b"/ho\xffme/u", b"/h", "/ho\u{fffd}me/u/venus"),
            (b"\xff", b"/h", "/h/.config/venus"),
            (b"", b"\xef\xbb\xbf", "//.config/venus"),
            (b"", b"/home/\xc3", "/home/\u{fffd}/.config/venus"),
            (b"", b"/\xc0\xaf/..", "//.config/venus"),
        ] {
            assert_eq!(config(folder, home), kept, "{folder:?} {home:?}");
        }
    }

    #[test]
    fn a_link_stays_and_what_it_names_is_replaced() {
        let scratch = Scratch::new("links");
        let state = sample();
        let folder = |name: &str| {
            let folder = scratch.file(name);
            fs::create_dir_all(&folder).unwrap();
            folder
        };

        let plain = folder("plain");
        fs::write(plain.join("real.json"), "old").unwrap();
        fs::set_permissions(plain.join("real.json"), Permissions::from_mode(0o640)).unwrap();
        symlink("real.json", plain.join("1.json")).unwrap();
        assert_eq!(save(&plain.join("1.json"), "Desk", &state, true), Ok(()));
        assert!(plain.join("1.json").is_symlink());
        assert_eq!(named(&plain.join("real.json")), "Desk");
        assert_eq!(mode(&plain.join("real.json")), 0o640);
        assert_eq!(names(&plain), ["1.json", "real.json"]);

        // A link to nothing is no preset yet, and saving makes its file.
        let loose = folder("loose/in");
        symlink(".././/new.json/", loose.join("1.json")).unwrap();
        assert_eq!(save(&loose.join("1.json"), "Desk", &state, false), Ok(()));
        assert!(loose.join("1.json").is_symlink());
        assert_eq!(named(&scratch.file("loose/new.json")), "Desk");

        // The names decide, not where the folders on the way really are.
        let (near, far) = (folder("by-name/b"), folder("by-name/a/deep"));
        symlink("../a/deep", near.join("in")).unwrap();
        symlink("../real.json", far.join("1.json")).unwrap();
        fs::write(scratch.file("by-name/a/real.json"), "old").unwrap();
        assert_eq!(save(&near.join("in/1.json"), "Desk", &state, true), Ok(()));
        assert_eq!(named(&near.join("real.json")), "Desk");
        assert_eq!(
            fs::read_to_string(scratch.file("by-name/a/real.json")).unwrap_or_default(),
            "old"
        );

        // So does the text of a name, which loses what is not text.
        let odd = folder("odd");
        fs::write(odd.join(OsStr::from_bytes(b"re\xffal.json")), "old").unwrap();
        symlink(OsStr::from_bytes(b"re\xffal.json"), odd.join("1.json")).unwrap();
        assert_eq!(save(&odd.join("1.json"), "Desk", &state, true), Ok(()));
        assert_eq!(named(&odd.join("re\u{fffd}al.json")), "Desk");
        assert_eq!(named(&odd.join("1.json")), "");

        // After 127 links Qt stops looking and replaces the first of them.
        for (links, followed) in [(127, true), (128, false)] {
            let chain = folder(&format!("chain-{links}"));
            fs::write(chain.join("real.json"), "old").unwrap();
            for link in 0..links {
                let from = if link == 0 {
                    "1.json".into()
                } else {
                    format!("l{link}")
                };
                let to = if link + 1 == links {
                    "real.json".into()
                } else {
                    format!("l{}", link + 1)
                };
                symlink(to, chain.join(from)).unwrap();
            }
            assert_eq!(save(&chain.join("1.json"), "Desk", &state, true), Ok(()));
            assert_eq!(chain.join("1.json").is_symlink(), followed);
            assert_eq!(named(&chain.join("real.json")) == "Desk", followed);
        }
        let ring = folder("ring");
        symlink("b.json", ring.join("1.json")).unwrap();
        symlink("c.json", ring.join("b.json")).unwrap();
        symlink("1.json", ring.join("c.json")).unwrap();
        assert_eq!(save(&ring.join("1.json"), "Desk", &state, false), Ok(()));
        assert!(!ring.join("1.json").is_symlink() && ring.join("b.json").is_symlink());
        assert_eq!(names(&ring), ["1.json", "b.json", "c.json"]);
    }

    #[test]
    fn only_files_are_replaced() {
        let scratch = Scratch::new("kinds");
        let state = sample();
        let folder = scratch.file("1.json");
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(
            save(&folder, "Desk", &state, true),
            Err("Filename refers to a directory".into())
        );
        // A name which ends in a slash is made a folder first.
        let slashed = scratch.file("made/");
        assert_eq!(
            save(&slashed, "Desk", &state, false),
            Err("Filename refers to a directory".into())
        );
        assert!(slashed.is_dir());

        let device = scratch.file("null.json");
        symlink("/dev/null", &device).unwrap();
        assert_eq!(
            save(&device, "Desk", &state, true),
            Err(format!(
                "QSaveFile cannot open '{}' without direct write fallback enabled: target exists and is not a regular file.",
                device.display()
            ))
        );
        assert!(device.is_symlink());

        // The folder is made from the tidied name and the file from the
        // name as it stands.
        let detour = scratch.file("x/./a/../b/1.json");
        assert_eq!(
            save(&detour, "Desk", &state, false),
            Err("No such file or directory".into())
        );
        assert_eq!(names(&scratch.file("x")), ["b"]);
        fs::create_dir(scratch.file("x/a")).unwrap();
        assert_eq!(save(&detour, "Desk", &state, false), Ok(()));
        assert_eq!(named(&scratch.file("x/b/1.json")), "Desk");

        assert_eq!(
            save(Path::new(""), "Desk", &state, true),
            Err("Could not create the preset folder.".into())
        );
        assert_eq!(read(Path::new("")), Err("No file name specified".into()));
    }

    #[test]
    fn a_saved_preset_keeps_its_permissions() {
        let scratch = Scratch::new("modes");
        let state = sample();
        for (before, after) in [
            (0o644, 0o644),
            (0o600, 0o600),
            (0o640, 0o640),
            (0o755, 0o755),
            (0o666, 0o666),
            (0o604, 0o604),
            (0o4755, 0o755),
            (0o2644, 0o644),
            (0o1644, 0o644),
        ] {
            let file = scratch.file(&format!("{before:o}.json"));
            fs::write(&file, "old").unwrap();
            fs::set_permissions(&file, Permissions::from_mode(before)).unwrap();
            assert_eq!(save(&file, "Desk", &state, true), Ok(()), "{before:o}");
            assert_eq!(mode(&file), after, "{before:o}");
        }
        // A new one gets what any new file gets.
        let (new, usual) = (scratch.file("new.json"), scratch.file("usual"));
        File::create(&usual).unwrap();
        assert_eq!(save(&new, "Desk", &state, false), Ok(()));
        assert_eq!(mode(&new), mode(&usual));

        let locked = scratch.file("locked.json");
        fs::write(&locked, "old").unwrap();
        fs::set_permissions(&locked, Permissions::from_mode(0o444)).unwrap();
        let saved = save(&locked, "Desk", &state, true);
        if may(&locked, libc::W_OK) {
            // Whoever may write it all the same ends up owning a file to write.
            assert_eq!((saved, mode(&locked)), (Ok(()), 0o644));
        } else {
            assert_eq!(
                saved,
                Err(format!(
                    "Existing file {} is not writable",
                    locked.display()
                ))
            );
            assert_eq!(fs::read_to_string(&locked).unwrap_or_default(), "old");
            // What the user may do goes to the owner of the new file.
            let open = scratch.file("open.json");
            fs::write(&open, "old").unwrap();
            fs::set_permissions(&open, Permissions::from_mode(0o277)).unwrap();
            assert_eq!(save(&open, "Desk", &state, true), Ok(()));
            assert_eq!(mode(&open), 0o277);
        }
    }

    #[test]
    fn nothing_is_left_behind() {
        let scratch = Scratch::new("spare");
        let (long, data) = (format!("{}.json", "n".repeat(250)), b"{}\n");
        for nameless in [nameless(&scratch), false] {
            let folder = scratch.file(if nameless { "nameless" } else { "named" });
            fs::create_dir_all(&folder).unwrap();
            let file = folder.join("1.json");
            assert_eq!(install(&file, None, data, nameless), Ok(()));
            assert_eq!(install(&file, Some(0o640), b"[]\n", nameless), Ok(()));
            assert_eq!(fs::read_to_string(&file).unwrap_or_default(), "[]\n");
            assert_eq!(mode(&file), 0o640);
            // A name of full length leaves no room for a spare one beside
            // it, which only a file made without a name can do without.
            let full = folder.join(&long);
            if nameless {
                assert_eq!(install(&full, None, data, nameless), Ok(()));
                assert_eq!(
                    install(&full, Some(0o600), b"[]\n", nameless),
                    Err("Unknown error".into())
                );
                assert_eq!(fs::read_to_string(&full).unwrap_or_default(), "{}\n");
                assert_eq!(names(&folder), ["1.json", long.as_str()]);
            } else {
                assert_eq!(
                    install(&full, None, data, nameless),
                    Err("File name too long".into())
                );
                assert_eq!(names(&folder), ["1.json"]);
            }
        }
    }
}
