//! Three named presets per camera, kept as files the user can read.

use crate::{
    controls, device, files,
    i18n::tr,
    json::{self, Q},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

// Where Qt keeps the settings of the application named "venus", given the
// XDG_CONFIG_HOME and HOME of the environment.
fn config(folder: &[u8], home: &[u8]) -> String {
    let (folder, home) = (device::text(folder), device::text(home));
    if folder.starts_with('/') {
        return folder + "/venus";
    }
    files::clean(if home.is_empty() { "/" } else { &home }) + "/.config/venus"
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

pub fn read(file: &Path) -> Result<Value, String> {
    if file.as_os_str().is_empty() {
        return Err("No file name specified".into());
    }
    let input = File::open(file).map_err(|error| files::reason(&error))?;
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
    if named.is_empty() || fs::create_dir_all(OsStr::from_bytes(&files::folder(named))).is_err() {
        return Err(tr("Could not create the preset folder."));
    }
    let doc = json!({"version": 1, "name": name.trim(), "settings": settings});
    files::replace(file, json::indented(&doc).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::Permissions,
        os::unix::fs::{PermissionsExt, symlink},
        process,
    };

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
        if files::may(&locked, libc::W_OK) {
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
}
