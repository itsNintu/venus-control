//! Three named presets per camera, kept as files the user can read.

use crate::{
    controls,
    i18n::tr,
    json::{self, Q},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::{CString, OsString},
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process,
};

// Where Qt keeps the settings of the application named "venus".
fn config() -> OsString {
    let mut root = env::var_os("XDG_CONFIG_HOME")
        .filter(|folder| folder.as_bytes().first() == Some(&b'/'))
        .unwrap_or_else(|| {
            let mut home = env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .unwrap_or_else(|| "/".into());
            home.push("/.config");
            home
        });
    root.push("/venus");
    root
}

pub fn path(serial: &str, slot: i32, base: Option<&Path>) -> PathBuf {
    let mut file = base
        .filter(|base| !base.as_os_str().is_empty())
        .map_or_else(config, |base| base.as_os_str().to_owned());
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

fn writable(path: &Path) -> bool {
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|name| {
        // SAFETY: `name` is a terminated string which outlives the call.
        unsafe { libc::access(name.as_ptr(), libc::W_OK) == 0 }
    })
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
    // A link stays in place and what it points to is replaced.
    let mut existing = file.to_owned();
    let mut depth = 32;
    loop {
        depth -= 1;
        if depth == 0 || !existing.is_symlink() {
            break;
        }
        let Ok(link) = fs::read_link(&existing) else {
            break;
        };
        existing = existing.parent().unwrap_or(Path::new("")).join(link);
    }
    let target = if depth > 0 { existing.as_path() } else { file };
    let mode = fs::metadata(&existing)
        .ok()
        .map(|about| about.permissions().mode() & 0o777);
    let mut last = io::Error::from_raw_os_error(libc::EEXIST);
    for attempt in 0..16 {
        let mut name = target.as_os_str().to_owned();
        name.push(format!(".{}-{attempt}", process::id()));
        // Private until it takes over the permissions of the file it replaces.
        let mut output = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if mode.is_some() { 0o600 } else { 0o666 })
            .open(&name)
        {
            Ok(output) => output,
            Err(error) if error.raw_os_error() == Some(libc::EEXIST) => {
                last = error;
                continue;
            }
            Err(error) => return Err(reason(&error)),
        };
        if let Some(mode) = mode {
            let _ = output.set_permissions(Permissions::from_mode(mode));
        }
        let saved = output.write_all(data).and_then(|()| {
            let _ = output.sync_data();
            fs::rename(&name, target)
        });
        return saved.map_err(|error| {
            let _ = fs::remove_file(&name);
            reason(&error)
        });
    }
    Err(reason(&last))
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
    if fs::create_dir_all(file.parent().unwrap_or(file)).is_err() {
        return Err(tr("Could not create the preset folder."));
    }
    let doc = json!({"version": 1, "name": name.trim(), "settings": settings});
    replace(file, json::indented(&doc).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
