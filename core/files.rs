//! File names and whole files, handled as the Qt classes handled them before:
//! `QDir::cleanPath` for names, `QSaveFile` for writing and Qt's own words
//! for what goes wrong. The settings, the presets and the bar's marker all
//! pass through here.

use crate::device;
use std::{
    env,
    ffi::{CString, OsStr, OsString},
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Write},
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
fn cleaned(path: &[u8]) -> Vec<u8> {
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

/// The same for a path which is text.
pub fn clean(path: &str) -> String {
    String::from_utf8_lossy(&cleaned(path.as_bytes())).into_owned()
}

// The words Qt has for a failed system call: its own for the common ones
// and the system's for the rest.
pub fn reason(error: &io::Error) -> String {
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

// Whether the user may do this with the file, as `access` answers it.
pub fn may(path: &Path, how: libc::c_int) -> bool {
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|name| {
        // SAFETY: `name` is a terminated string which outlives the call.
        unsafe { libc::access(name.as_ptr(), how) == 0 }
    })
}

// The folder a file is in, going by its whole and tidied name alone as
// Qt does.
pub fn folder(file: &[u8]) -> Vec<u8> {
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
    let mut tidy = cleaned(&whole);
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
        name = cleaned(&if link.starts_with('/') {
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
    OsString::from_vec(cleaned(&name)).into()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink, process};

    // A folder of its own for one test, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let folder = env::temp_dir().join(format!("venus-files-{name}-{}", process::id()));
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
            ("a//b/", "a/b"),
            ("/a/./", "/a"),
            ("/a/b/../c", "/a/c"),
            ("../a/..", ".."),
            ("/a/../../b", "/../b"),
            ("/..a/.b/...", "/..a/.b/..."),
            (
                "//../share/venus/venus.control",
                "/../share/venus/venus.control",
            ),
            (
                "/home with spaces/.local/bin/../share/venus/venus.control",
                "/home with spaces/.local/share/venus/venus.control",
            ),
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
            assert_eq!(clean(path), tidy, "{path:?}");
        }
        // A name which is not text keeps its bytes.
        assert_eq!(cleaned(b"/a\xff/./b/../c\xc3"), b"/a\xff/c\xc3");
    }

    #[test]
    fn a_file_is_replaced_as_qt_replaced_it() {
        let scratch = Scratch::new("replace");
        let (file, alias) = (scratch.file("marker"), scratch.file("alias"));
        assert_eq!(replace(&file, b"one\n"), Ok(()));
        assert_eq!(fs::read(&file).unwrap_or_default(), b"one\n");
        fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();
        assert_eq!(replace(&file, b"two\n"), Ok(()));
        assert_eq!(fs::read(&file).unwrap_or_default(), b"two\n");
        assert_eq!(mode(&file), 0o640);
        // Through a link, also one which leads nowhere yet.
        symlink("marker", &alias).unwrap();
        assert_eq!(replace(&alias, b"three\n"), Ok(()));
        assert!(alias.is_symlink() && !file.is_symlink());
        assert_eq!(fs::read(&file).unwrap_or_default(), b"three\n");
        assert_eq!(mode(&file), 0o640);
        fs::remove_file(&file).unwrap();
        assert_eq!(replace(&alias, b"four\n"), Ok(()));
        assert_eq!(fs::read(&file).unwrap_or_default(), b"four\n");
        assert_eq!(names(&scratch.0), ["alias", "marker"]);

        let refused = |file: &Path| replace(file, b"five\n").err().unwrap_or_default();
        assert_eq!(refused(&scratch.0), "Filename refers to a directory");
        assert_eq!(
            refused(&scratch.file("no/marker")),
            "No such file or directory"
        );
        fs::remove_file(&alias).unwrap();
        symlink("/dev/null", &alias).unwrap();
        assert_eq!(
            refused(&alias),
            format!(
                "QSaveFile cannot open '{}' without direct write fallback enabled: target exists and is not a regular file.",
                alias.display()
            )
        );
        fs::set_permissions(&file, Permissions::from_mode(0o440)).unwrap();
        // Whoever may write it all the same is not refused.
        if !may(&file, libc::W_OK) {
            assert_eq!(
                refused(&file),
                format!("Existing file {} is not writable", file.display())
            );
        }
        assert_eq!(fs::read(&file).unwrap_or_default(), b"four\n");
        assert_eq!(names(&scratch.0), ["alias", "marker"]);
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
