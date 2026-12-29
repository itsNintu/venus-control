//! Puts the dropdown on the Omarchy bar and takes it off again. The shell
//! owns the user's layout, so every change goes through Omarchy's own
//! commands. A package build never writes to anyone's home: each user is
//! registered the first time the app opens in Omarchy.

use crate::json::{self, Q};
use serde_json::{Value, json};
use std::{
    env,
    ffi::{CStr, CString},
    fs::{self, File, OpenOptions, TryLockError},
    hash::{BuildHasher, RandomState},
    io::{self, ErrorKind, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ID: &str = "venus.control";
const PATIENCE: Duration = Duration::from_secs(12);
const REAPING: Duration = Duration::from_secs(30);
const STALE: i64 = 30_000;

/// "." and ".." resolved as text and repeated slashes merged, the way Qt
/// cleans a path: a ".." which cannot go up stays, also at the root.
pub fn clean(path: &str) -> String {
    let bytes = path.as_bytes();
    let end = bytes.len();
    let root = usize::from(bytes.first() == Some(&b'/'));
    let at = |index: usize| bytes.get(index).copied();
    let dots = |index: usize| match (at(index), at(index + 1), at(index + 2)) {
        (Some(b'.'), None | Some(b'/'), _) => 1,
        (Some(b'.'), Some(b'.'), None | Some(b'/')) => 2,
        _ => 0,
    };
    let mut start = root;
    let mut slash = true;
    while start < end && dots(start) * usize::from(slash) == 0 {
        if slash && bytes[start] == b'/' && start > 0 {
            start -= 1;
            break;
        }
        slash = bytes[start] == b'/';
        start += 1;
    }
    let mut out = bytes[..start].to_vec();
    let (mut from, mut floor) = (start, root);
    while from < end {
        if bytes[from] == b'/' {
            out.push(b'/');
            while at(from) == Some(b'/') {
                from += 1;
            }
        }
        let kind = dots(from);
        if kind == 0 {
            while from < end && bytes[from] != b'/' {
                out.push(bytes[from]);
                from += 1;
            }
            continue;
        }
        if kind == 2 && out.len() == floor {
            out.extend_from_slice(b"..");
            from += 2;
            if from < end {
                out.push(b'/');
                from += 1;
            }
            floor = out.len();
            continue;
        }
        if kind == 2 {
            out.pop();
            while out.len() > floor && out.last() != Some(&b'/') {
                out.pop();
            }
        }
        from += kind;
        if from < end && out.len() > floor && out.last() == Some(&b'/') {
            out.pop();
        }
        if out.len() == floor {
            if at(from) == Some(b'/') {
                from += 1;
            }
            while root == 0 && at(from) == Some(b'/') {
                from += 1;
            }
        }
    }
    if out.len() > 1 && out.last() == Some(&b'/') {
        out.pop();
    }
    if out.is_empty() && !path.is_empty() {
        out.push(b'.');
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn absolute(path: &str) -> String {
    let here = env::current_dir().unwrap_or_default();
    let here = here.to_string_lossy();
    if path.starts_with('/') || here.is_empty() {
        clean(path)
    } else {
        clean(&format!("{here}/{path}"))
    }
}

fn folder(path: &str) -> &str {
    match path.rfind('/') {
        None => ".",
        Some(0) => "/",
        Some(slash) => &path[..slash],
    }
}

fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn variable(name: &str) -> Option<String> {
    env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

fn allowed(path: &str, how: libc::c_int) -> bool {
    // SAFETY: the path is a valid C string for the length of the call.
    CString::new(path).is_ok_and(|path| unsafe { libc::access(path.as_ptr(), how) } == 0)
}

// The system's own words for a failure, without the number Rust appends.
fn reason(error: &io::Error) -> String {
    let text = error.to_string();
    let words = text
        .rsplit_once(" (os error ")
        .map_or(text.as_str(), |(words, _)| words);
    words.to_owned()
}

// Where a symbolic link leads as an absolute path, whether or not anything
// is there. Qt resolves a relative link to a folder against the link's
// path as it was given, which only matters under a relative home.
fn target(link: &str) -> Option<String> {
    let aim = fs::read_link(link).ok()?;
    let aim = aim.to_string_lossy();
    if aim.is_empty() {
        return None;
    }
    let mut path = String::new();
    if !aim.starts_with('/') && Path::new(link).is_dir() {
        let mut above = clean(&format!("{link}/.."));
        let lost = above == "/.." || above.starts_with("/../");
        if above.starts_with("..") {
            above = absolute(&above);
        }
        path = if !lost && Path::new(&above).is_dir() {
            above
        } else {
            link.to_owned()
        };
        if !path.ends_with('/') {
            path.push('/');
        }
    }
    path.push_str(&aim);
    if !path.starts_with('/') {
        path = format!("{}/{path}", folder(&absolute(link)));
    }
    Some(clean(&path))
}

fn linked(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.file_type().is_symlink())
}

fn start(file: File, limit: u64) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    file.take(limit).read_to_end(&mut data).ok()?;
    Some(data)
}

fn head(path: &str, limit: u64) -> Option<Vec<u8>> {
    start(File::open(path).ok()?, limit)
}

// Qt refuses bytes which are not UTF-8, where `json::parse` replaces them.
fn document(text: &[u8]) -> Option<Value> {
    std::str::from_utf8(text).ok()?;
    json::parse(text)
}

// What the marker holds once this widget is on the bar: the entry point,
// which changes with every build of the interface.
fn stamp(manifest: &[u8]) -> Vec<u8> {
    let entry = document(manifest)
        .map(|data| data["entryPoints"]["barWidget"].text().to_owned())
        .unwrap_or_default();
    if entry.is_empty() {
        Vec::new()
    } else {
        format!("installed\n{entry}\n").into_bytes()
    }
}

// Older releases recorded just "installed". A removed or user-managed
// widget stays untouched, including on a later application upgrade.
fn outdated(recorded: &[u8], current: &[u8]) -> bool {
    recorded.starts_with(b"installed\n") && recorded != current
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Unavailable,
    Missing,
    Disabled,
    Enabled,
}

fn listed(plugins: &[u8]) -> State {
    let Some(Value::Array(plugins)) = document(plugins) else {
        return State::Unavailable;
    };
    match plugins.iter().find(|plugin| plugin["id"].text() == ID) {
        Some(plugin) if plugin["enabled"].flag(false) => State::Enabled,
        Some(_) => State::Disabled,
        None => State::Missing,
    }
}

fn drain(pipe: &mut Option<File>, mut keep: Option<&mut Vec<u8>>) {
    let mut chunk = [0; 16384];
    while let Some(file) = pipe {
        match file.read(&mut chunk) {
            Ok(0) => *pipe = None,
            Ok(count) => {
                if let Some(data) = keep.as_deref_mut() {
                    data.extend_from_slice(&chunk[..count]);
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => return,
            Err(_) => *pipe = None,
        }
    }
}

struct Running {
    child: Child,
    exit: Option<OwnedFd>,
    pipes: [Option<File>; 2],
    output: Vec<u8>,
}

impl Running {
    // Waits for the command itself. Whatever it left running may keep the
    // pipes open for as long as it likes.
    fn wait(&mut self, patience: Duration) -> Option<bool> {
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            // Without a descriptor for the exit, look for it now and then.
            let pause = match self.exit {
                Some(_) => left,
                None => left.min(Duration::from_millis(5)),
            };
            let entry = |fd: Option<libc::c_int>| libc::pollfd {
                fd: fd.unwrap_or(-1),
                events: libc::POLLIN,
                revents: 0,
            };
            let [out, err] = &self.pipes;
            let mut fds = [
                entry(out.as_ref().map(AsRawFd::as_raw_fd)),
                entry(err.as_ref().map(AsRawFd::as_raw_fd)),
                entry(self.exit.as_ref().map(AsRawFd::as_raw_fd)),
            ];
            let wait = pause.as_micros().div_ceil(1000) as libc::c_int;
            // SAFETY: the array outlives the call and its length is passed.
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) };
            if ready < 0 && io::Error::last_os_error().kind() != ErrorKind::Interrupted {
                return None;
            }
            self.read();
            match self.child.try_wait() {
                Ok(None) if left.is_zero() => return None,
                Ok(None) => {}
                // An exit which somebody else collected counts as a crash.
                status => {
                    self.read();
                    return Some(matches!(status, Ok(Some(status)) if status.success()));
                }
            }
        }
    }

    fn read(&mut self) {
        let [out, err] = &mut self.pipes;
        drain(out, Some(&mut self.output));
        drain(err, None);
    }
}

// A command as Qt ran it: every stream is a pipe, with standard input left
// open and standard error dropped. One which outlives its time is killed,
// and only a clean exit gives its output.
fn execute(program: &str, args: &[&str], patience: Duration) -> Option<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let pipes = [
        child
            .stdout
            .take()
            .map(|pipe| File::from(OwnedFd::from(pipe))),
        child
            .stderr
            .take()
            .map(|pipe| File::from(OwnedFd::from(pipe))),
    ];
    for pipe in pipes.iter().flatten() {
        // SAFETY: the descriptor is open and owned by this function.
        unsafe {
            let flags = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    // SAFETY: the child has not been waited for, so the number is still its
    // own, and a descriptor the kernel returns belongs to nobody else.
    let exit = unsafe {
        let fd = libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0);
        (fd >= 0).then(|| OwnedFd::from_raw_fd(fd as libc::c_int))
    };
    let mut running = Running {
        child,
        exit,
        pipes,
        output: Vec::new(),
    };
    let done = running.wait(patience);
    if done.is_none() {
        let _ = running.child.kill();
        running.wait(REAPING);
    }
    done?.then_some(running.output)
}

// The program a process runs, by the name of its file.
fn program(pid: i64) -> Option<String> {
    let file = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let file = file.to_string_lossy();
    Some(name(file.strip_suffix(" (deleted)").unwrap_or(&file)).to_owned())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Owner {
    pid: i64,
    app: Vec<u8>,
    host: Vec<u8>,
    machine: Vec<u8>,
    boot: Vec<u8>,
}

impl Owner {
    fn current() -> Self {
        let pid = i64::from(std::process::id());
        // SAFETY: uname writes C strings into the structure it is given.
        let host = unsafe {
            let mut system: libc::utsname = std::mem::zeroed();
            libc::uname(&mut system);
            CStr::from_ptr(system.nodename.as_ptr()).to_bytes().to_vec()
        };
        // Only a missing file sends Qt on to the second one.
        let machine = File::open("/var/lib/dbus/machine-id").or_else(|error| match error.kind() {
            ErrorKind::NotFound => File::open("/usr/local/var/lib/dbus/machine-id"),
            _ => Err(error),
        });
        let boot = head("/proc/sys/kernel/random/boot_id", 36).filter(|id| id.len() == 36);
        Self {
            pid,
            app: program(pid).unwrap_or_default().into_bytes(),
            host,
            machine: machine
                .ok()
                .and_then(|file| start(file, 32))
                .unwrap_or_default(),
            boot: boot.unwrap_or_default(),
        }
    }

    fn read(text: &[u8]) -> Option<Self> {
        // Each line loses its last byte, which is the newline of any line
        // a holder has finished writing.
        let mut lines = text
            .split_inclusive(|byte| *byte == b'\n')
            .map(|line| &line[..line.len() - 1]);
        let pid = std::str::from_utf8(lines.next()?)
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let mut next = || lines.next().unwrap_or_default().to_vec();
        (pid > 0).then(|| Self {
            pid,
            app: next(),
            host: next(),
            machine: next(),
            boot: next(),
        })
    }

    fn write(&self) -> Vec<u8> {
        let mut text = format!("{}\n", self.pid).into_bytes();
        for field in [&self.app, &self.host, &self.machine, &self.boot] {
            text.extend_from_slice(field);
            text.push(b'\n');
        }
        text
    }

    // The process is gone, or its number now belongs to another program.
    fn gone(&self) -> bool {
        // SAFETY: signal 0 only asks whether the process exists.
        let missing = unsafe { libc::kill(self.pid as libc::pid_t, 0) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if missing {
            return true;
        }
        let app = String::from_utf8_lossy(&self.app);
        let file = target(&app).unwrap_or_else(|| app.into_owned());
        match program(self.pid) {
            Some(running) => running != name(&file),
            None => allowed("/proc/version", libc::F_OK),
        }
    }
}

// The lock file Qt uses, so releases in either language keep each other
// out: created exclusively, holding who owns it, and removed on release.
// One left behind by a holder which died is taken over.
struct Lock {
    file: Option<File>,
    path: String,
}

enum Refused {
    Held,
    Failed,
}

// Whether somebody holds the file, as far as the system can tell.
fn held(file: &File) -> bool {
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(error)) => error.raw_os_error() == Some(libc::EACCES),
        Ok(()) => false,
    }
}

impl Lock {
    fn acquire(path: &str, patience: Duration) -> Option<Self> {
        let owner = Owner::current();
        let deadline = Instant::now() + patience;
        let mut pause = Duration::from_millis(100);
        loop {
            match Self::create(path, &owner) {
                Ok(file) => {
                    let (file, path) = (Some(file), path.to_owned());
                    return Some(Self { file, path });
                }
                Err(Refused::Failed) => return None,
                Err(Refused::Held) => {
                    // Two processes must not clear the same leftover at once.
                    if Self::stale(path, &owner)
                        && Self::acquire(&format!("{path}.rmlock"), Duration::ZERO)
                            .is_some_and(|_guard| Self::stale(path, &owner) && Self::clear(path))
                    {
                        continue;
                    }
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            pause = pause.min(left);
            thread::sleep(pause);
            if pause < Duration::from_secs(5) {
                pause *= 2;
            }
        }
    }

    fn create(path: &str, owner: &Owner) -> Result<File, Refused> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o666)
            .open(path)
            .map_err(|error| match error.kind() {
                ErrorKind::AlreadyExists => Refused::Held,
                _ => Refused::Failed,
            })?;
        // Whoever is clearing a leftover holds this for a moment.
        if held(&file) {
            return Err(Refused::Held);
        }
        if file.write_all(&owner.write()).is_err() {
            release(file, path);
            return Err(Refused::Failed);
        }
        // It may have been cleared as a leftover before the lock was taken.
        let place = |entry: fs::Metadata| (entry.dev(), entry.ino());
        let ours = file.metadata().ok().map(place);
        if ours.is_none() || fs::metadata(path).ok().map(place) != ours {
            return Err(Refused::Held);
        }
        let _ = file.sync_data();
        Ok(file)
    }

    fn stale(path: &str, owner: &Owner) -> bool {
        let Ok(mut file) = File::open(path) else {
            return false;
        };
        let stamp = |entry: fs::Metadata| entry.mtime() * 1000 + entry.mtime_nsec() / 1_000_000;
        let written = file.metadata().map_or(0, stamp);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |now| now.as_millis() as i64);
        // No known time of writing is no age at all to Qt.
        if written != 0 && (now - written).abs() > STALE {
            return true;
        }
        let mut text = Vec::new();
        let _ = file.read_to_end(&mut text);
        let Some(holder) = Owner::read(&text) else {
            return false;
        };
        let here = if holder.machine.is_empty() || owner.machine.is_empty() {
            holder.host.is_empty() || holder.host == owner.host
        } else {
            holder.machine == owner.machine
        };
        here && (!holder.boot.is_empty() && holder.boot != owner.boot || holder.gone())
    }

    fn clear(path: &str) -> bool {
        match OpenOptions::new().write(true).open(path) {
            Ok(file) if held(&file) => false,
            Ok(file) => release(file, path),
            Err(error) => error.kind() == ErrorKind::NotFound,
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            release(file, &self.path);
        }
    }
}

// Removed while still locked, so nobody takes it for a leftover. Some
// network filesystems only let go of a file once it is closed.
fn release(file: File, path: &str) -> bool {
    let code = |result: &io::Result<()>| result.as_ref().err().and_then(io::Error::raw_os_error);
    let mut removed = fs::remove_file(path);
    drop(file);
    if matches!(
        code(&removed),
        Some(libc::EBUSY | libc::ETXTBSY | libc::EPERM)
    ) {
        removed = fs::remove_file(path);
    }
    removed.is_ok() || matches!(code(&removed), Some(libc::ENOENT | libc::ENOTDIR))
}

// Replaces a file in one step, as Qt's QSaveFile does: through a link the
// file it leads to, keeping the permissions of what was there.
fn save(path: &str, value: &[u8]) -> Result<(), String> {
    let prior = fs::metadata(path).ok();
    if prior.is_some() && !allowed(path, libc::W_OK) {
        return Err(format!("Existing file {path} is not writable"));
    }
    if prior.as_ref().is_some_and(fs::Metadata::is_dir) {
        return Err("Filename refers to a directory".into());
    }
    let (mut place, mut hops) = (path.to_owned(), 128);
    while hops > 0
        && let Some(next) = target(&place)
    {
        (place, hops) = (next, hops - 1);
    }
    if fs::metadata(&place).is_ok_and(|entry| !entry.is_file()) {
        return Err(format!(
            "QSaveFile cannot open '{path}' without direct write fallback enabled: target exists and is not a regular file."
        ));
    }
    // Links which never end are replaced themselves.
    if hops == 0 {
        place = path.to_owned();
    }
    // Whoever may use the file now may use its replacement.
    let mode = prior.map(|entry| {
        [
            (libc::R_OK, 0o400),
            (libc::W_OK, 0o200),
            (libc::X_OK, 0o100),
        ]
        .iter()
        .filter(|(how, _)| allowed(path, *how))
        .fold(entry.mode() & 0o777, |mode, (_, bit)| mode | bit)
    });
    let mut attempts = 0;
    let (mut file, draft) = loop {
        let letters: String = (0..6)
            .scan(RandomState::new().hash_one(attempts), |seed, _| {
                let letter =
                    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"[(*seed % 52) as usize];
                *seed /= 52;
                Some(char::from(letter))
            })
            .collect();
        let draft = format!("{place}.{letters}");
        let opened = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(if mode.is_some() { 0o600 } else { 0o666 })
            .open(&draft);
        attempts += 1;
        match opened {
            Ok(file) => break (file, draft),
            Err(error) if error.kind() == ErrorKind::AlreadyExists && attempts < 16 => {}
            Err(error) => return Err(reason(&error)),
        }
    };
    if let Some(mode) = mode {
        // Qt forgets a refusal here once the file is written.
        let _ = file.set_permissions(fs::Permissions::from_mode(mode));
    }
    let written = file.write_all(value).and_then(|()| {
        let _ = file.sync_data();
        fs::rename(&draft, &place)
    });
    written.map_err(|error| {
        let _ = fs::remove_file(&draft);
        reason(&error)
    })
}

struct Bar {
    source: String,
    marker: String,
    link: String,
    search: Option<String>,
    staging: bool,
}

impl Bar {
    // The widget is found beside the program, the marker in the state folder
    // of the desktop app, where only an absolute XDG_STATE_HOME counts, and
    // plugins always under ~/.config, whatever XDG_CONFIG_HOME says.
    fn new(program: &str, home: Option<&str>, state: Option<&str>) -> Self {
        let home = clean(home.filter(|home| !home.is_empty()).unwrap_or("/"));
        let state = match state.filter(|state| state.starts_with('/')) {
            Some(state) => state.to_owned(),
            None => format!("{home}/.local/state"),
        };
        let beside = if program.is_empty() {
            ""
        } else {
            folder(program)
        };
        Self {
            source: clean(&format!("{beside}/../share/venus/{ID}")),
            marker: format!("{state}/venus/omarchy-bar"),
            link: format!("{home}/.config/omarchy/plugins/{ID}"),
            search: None,
            staging: false,
        }
    }

    fn current() -> Self {
        let program = fs::read_link("/proc/self/exe").unwrap_or_default();
        let home = variable("HOME");
        let state = variable("XDG_STATE_HOME");
        Self {
            search: variable("PATH"),
            staging: env::var_os("DESTDIR").is_some_and(|folder| !folder.is_empty()),
            ..Self::new(
                &program.to_string_lossy(),
                home.as_deref(),
                state.as_deref(),
            )
        }
    }

    // A bare name is looked up the way Qt does it, which is not the way a
    // shell does: empty entries are skipped rather than meaning this folder.
    fn find(&self, program: &str) -> Option<String> {
        let search = self.search.as_deref().unwrap_or("/usr/bin:/bin");
        let here = env::current_dir().unwrap_or_default();
        search
            .split(':')
            .filter(|folder| !folder.is_empty())
            .find_map(|folder| {
                let mut file = format!("{}/{program}", clean(folder));
                if !file.starts_with('/') {
                    file = format!("{}/{file}", here.to_string_lossy());
                }
                (Path::new(&file).is_file() && allowed(&file, libc::X_OK)).then(|| clean(&file))
            })
    }

    fn call(&self, program: &str, args: &[&str]) -> Option<Vec<u8>> {
        execute(&self.find(program)?, args, PATIENCE)
    }

    fn managed(&self) -> bool {
        linked(&self.link) && target(&self.link).is_some_and(|aim| aim == self.source)
    }

    fn stamp(&self) -> Vec<u8> {
        let manifest = head(&format!("{}/manifest.json", self.source), 65536);
        stamp(&manifest.unwrap_or_default())
    }

    fn outdated(&self) -> bool {
        self.managed()
            && head(&self.marker, 4096).is_some_and(|recorded| outdated(&recorded, &self.stamp()))
    }

    fn supported(&self) -> bool {
        // SAFETY: neither call can fail or touches memory.
        let (user, acting) = unsafe { (libc::getuid(), libc::geteuid()) };
        user != 0
            && acting == user
            && !self.staging
            && Path::new(&format!("{}/manifest.json", self.source)).exists()
            && self.find("omarchy").is_some()
            && self.find("omarchy-shell").is_some()
    }

    // The shell owns the user's layout. In particular, "bar put" can return
    // success during session startup without actually placing a widget.
    fn state(&self) -> State {
        self.call("omarchy", &["plugin", "list", "--json"])
            .map_or(State::Unavailable, |plugins| listed(&plugins))
    }

    fn configure(&self, action: &str) -> String {
        let automatic = action == "setup";
        let remove = action == "remove";
        if !self.supported() {
            return if automatic {
                String::new()
            } else {
                "Run the installed Venus Control as your regular user in Omarchy.".into()
            };
        }
        if fs::create_dir_all(folder(&absolute(&self.marker))).is_err() {
            return "Cannot create the Venus state directory.".into();
        }
        let lock = format!("{}.lock", self.marker);
        let Some(_lock) = Lock::acquire(&lock, Duration::from_secs(2)) else {
            return "Another Venus bar setup is in progress.".into();
        };
        // Refresh a new widget URL once. Only a first or explicit install may
        // change placement or enable the widget.
        let updating = automatic && Path::new(&self.marker).exists();
        if updating && !self.outdated() {
            return String::new();
        }

        let link = &self.link;
        let occupied = Path::new(link).exists() || linked(link);
        let managed = self.managed();
        if updating && !managed {
            return String::new();
        }
        if !managed && occupied {
            return format!("An unrelated plugin already occupies {link}");
        }

        let before = self.state();
        if before == State::Unavailable {
            return "Omarchy shell is unavailable. Run venus bar install in your desktop session."
                .into();
        }
        if !managed && before != State::Missing {
            return "A plugin with the same id is already registered in another folder.".into();
        }

        if remove {
            if managed
                && before == State::Enabled
                && self.call("omarchy", &["plugin", "disable", ID]).is_none()
            {
                return "Could not remove Venus Control from the bar.".into();
            }
            if managed && fs::remove_file(link).is_err() {
                return format!("Could not unlink {link}");
            }
            self.call("omarchy-shell", &["shell", "rescanPlugins"]);
        } else {
            let plugins = absolute(link);
            let plugins = folder(&plugins);
            if self
                .call("omarchy", &["plugin", "validate", &self.source])
                .is_none()
            {
                return "Omarchy could not validate the Venus Control widget.".into();
            }
            if !managed
                && (fs::create_dir_all(plugins).is_err()
                    || symlink(&self.source, absolute(link)).is_err())
            {
                return format!("Could not link the Venus Control widget into {plugins}");
            }
            if self
                .call("omarchy-shell", &["shell", "rescanPlugins"])
                .is_none()
            {
                return "Omarchy could not rescan the Venus Control widget. Run venus bar setup to retry."
                    .into();
            }
            let put = [
                "bar",
                "put",
                ID,
                "--section",
                "right",
                "--before",
                "omarchy.audio",
            ];
            if !updating && (self.call("omarchy", &put).is_none() || self.state() != State::Enabled)
            {
                return "The widget was installed but could not be placed. Run venus bar install to retry."
                    .into();
            }
        }
        let value = if remove {
            b"removed\n".to_vec()
        } else {
            self.stamp()
        };
        if value.is_empty() {
            return "Could not read the widget entry point.".into();
        }
        save(&self.marker, &value).err().unwrap_or_default()
    }
}

/// Add the widget to the bar ("install"), take it off ("remove") or bring a
/// widget this app put there up to date ("setup"). Returns what went wrong,
/// or nothing.
pub fn configure(action: &str) -> String {
    Bar::current().configure(action)
}

// What the command line says about it: a line for standard output, if any,
// or else the line for standard error which goes with a failure.
fn outcome(action: &str, json: bool, error: String) -> Result<Option<String>, String> {
    if !error.is_empty() {
        return Err(if json {
            json::compact(&json!({"error": error}))
        } else {
            error
        });
    }
    let add = action == "install";
    Ok((action != "setup").then(|| match (json, add) {
        (true, _) => json::compact(&json!({"installed": add})),
        (false, true) => "Venus Control added to the bar.".into(),
        (false, false) => "Venus Control removed from the bar.".into(),
    }))
}

/// The `bar` verb of the command line. Returns the exit status.
pub fn run(action: &str, json: bool) -> i32 {
    let outcome = outcome(action, json, configure(action));
    // With nobody left to read the result, the program ends on the spot as
    // the C++ one did, where Rust would carry on without a word.
    // SAFETY: the default handling of a signal asks nothing of this program.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    match outcome {
        Ok(None) => 0,
        Ok(Some(line)) => {
            let _ = writeln!(io::stdout(), "{line}");
            0
        }
        Err(line) => {
            let _ = writeln!(io::stderr(), "{line}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const ENTRY: &str = "widget-0123456789abcdef/Panel.qml";
    const LIST: &str = "omarchy plugin list --json";
    const RESCAN: &str = "omarchy-shell shell rescanPlugins";
    const PUT: &str = "omarchy bar put venus.control --section right --before omarchy.audio";
    const DISABLE: &str = "omarchy plugin disable venus.control";
    const NOWHERE: &str = "Run the installed Venus Control as your regular user in Omarchy.";
    const ABSENT: &str =
        "Omarchy shell is unavailable. Run venus bar install in your desktop session.";
    const UNPLACED: &str =
        "The widget was installed but could not be placed. Run venus bar install to retry.";

    // Both commands of a desktop which only exists as files beside them.
    const STUB: &str = r#"#!/bin/sh
root=${0%/*/*}
on() { [ -f "$root/$1" ] && read -r value < "$root/$1" && [ "$value" = yes ]; }
[ "$1" = ready ] && exit 0
echo "${0##*/} $*" >> "$root/log"
link="$root/home/.config/omarchy/plugins/venus.control"
case "${0##*/} $1 $2" in
'omarchy plugin list')
    on unavailable && exit 1
    if on elsewhere || [ -f "$link/manifest.json" ]; then
        on enabled && state=true || state=false
        echo "[{\"id\":\"other\",\"enabled\":true},{\"id\":\"venus.control\",\"enabled\":$state}]"
    else
        echo '[]'
    fi ;;
'omarchy plugin validate') [ -f "$3/manifest.json" ] && ! on invalid ;;
'omarchy bar put')
    [ "$*" = 'bar put venus.control --section right --before omarchy.audio' ] || exit 2
    [ -L "$link" ] || exit 3
    on refuse || echo yes > "$root/enabled" ;;
'omarchy plugin disable') ! on kept && echo no > "$root/enabled" ;;
'omarchy-shell shell rescanPlugins') ! on stuck ;;
*) exit 2 ;;
esac
"#;

    // A folder of its own for one test, with a space in its name.
    struct Scratch(String);

    impl Scratch {
        fn new() -> Self {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let folder =
                env::temp_dir().join(format!("venusctl bar {} {count}", std::process::id()));
            fs::create_dir_all(&folder).unwrap();
            Self(
                fs::canonicalize(folder)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            )
        }

        fn path(&self, name: &str) -> String {
            format!("{}/{name}", self.0)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn superuser() -> bool {
        // SAFETY: the call cannot fail and touches no memory.
        unsafe { libc::geteuid() == 0 }
    }

    fn mode(path: &str) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o777
    }

    fn permit(path: &str, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    // A throwaway home, an installed widget and a pretend Omarchy.
    struct Desk {
        folder: Scratch,
        bar: Bar,
    }

    impl Desk {
        fn new() -> Self {
            let folder = Scratch::new();
            let bar = Bar {
                search: Some(folder.path("stub")),
                ..Bar::new(
                    &folder.path("usr/bin/venusctl"),
                    Some(&folder.path("home")),
                    None,
                )
            };
            fs::create_dir_all(&bar.source).unwrap();
            fs::create_dir(folder.path("stub")).unwrap();
            let desk = Self { folder, bar };
            desk.write(&format!(r#"{{"entryPoints":{{"barWidget":"{ENTRY}"}}}}"#));
            for name in ["omarchy", "omarchy-shell"] {
                let file = desk.folder.path(&format!("stub/{name}"));
                fs::write(&file, STUB).unwrap();
                permit(&file, 0o755);
                // Another test may be starting a command just now, and until
                // that is under way it keeps this file open for writing.
                while Command::new(&file)
                    .arg("ready")
                    .status()
                    .is_err_and(|error| error.raw_os_error() == Some(libc::ETXTBSY))
                {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            desk
        }

        fn write(&self, manifest: &str) {
            fs::write(format!("{}/manifest.json", self.bar.source), manifest).unwrap();
        }

        fn set(&self, flag: &str, on: bool) {
            fs::write(self.folder.path(flag), if on { "yes\n" } else { "no\n" }).unwrap();
        }

        fn enabled(&self) -> bool {
            fs::read(self.folder.path("enabled")).is_ok_and(|value| value == b"yes\n")
        }

        // What was run since the last look.
        fn log(&self) -> Vec<String> {
            let log = self.folder.path("log");
            let lines = fs::read_to_string(&log).unwrap_or_default();
            let _ = fs::remove_file(log);
            lines.lines().map(str::to_owned).collect()
        }

        fn marker(&self) -> String {
            fs::read_to_string(&self.bar.marker).unwrap_or_default()
        }
    }

    #[test]
    fn paths_are_cleaned_the_way_qt_cleans_them() {
        for (path, cleaned) in [
            ("", ""),
            (".", "."),
            ("./", "."),
            ("/", "/"),
            ("//", "/"),
            ("a//b/", "a/b"),
            ("/a/./", "/a"),
            ("/a/b/../c", "/a/c"),
            ("a/..", "."),
            ("..", ".."),
            ("../a/..", ".."),
            ("a/../..", ".."),
            ("/..", "/.."),
            ("/a/../../b", "/../b"),
            ("/.//a", "//a"),
            ("/..a/.b/...", "/..a/.b/..."),
            (
                "//../share/venus/venus.control",
                "/../share/venus/venus.control",
            ),
            (
                "/home with spaces/.local/bin/../share/venus/venus.control",
                "/home with spaces/.local/share/venus/venus.control",
            ),
        ] {
            assert_eq!(clean(path), cleaned, "{path}");
        }
        assert_eq!(folder("/usr/bin/venusctl"), "/usr/bin");
        assert_eq!(folder("/venusctl"), "/");
        assert_eq!(folder("venusctl"), ".");
        assert_eq!(name("/usr/bin/venusctl"), "venusctl");
        assert_eq!(name("venusctl"), "venusctl");
        assert_eq!(absolute("/a/../b"), "/b");
        let here = env::current_dir().unwrap();
        assert_eq!(absolute("a/./b"), format!("{}/a/b", here.display()));
    }

    #[test]
    fn places_follow_the_program_and_the_home() {
        let bar = Bar::new(
            "/opt/venus/bin/venusctl",
            Some("/home/a b/"),
            Some("/state"),
        );
        assert_eq!(bar.source, "/opt/venus/share/venus/venus.control");
        assert_eq!(bar.marker, "/state/venus/omarchy-bar");
        assert_eq!(bar.link, "/home/a b/.config/omarchy/plugins/venus.control");
        assert!(bar.search.is_none() && !bar.staging);
        // Only an absolute state folder counts, and it is used as written.
        for state in [
            None,
            Some(""),
            Some("state"),
            Some("./state"),
            Some("~/state"),
        ] {
            let bar = Bar::new("/usr/bin/venusctl", Some("/home/a"), state);
            assert_eq!(bar.marker, "/home/a/.local/state/venus/omarchy-bar");
        }
        let bar = Bar::new("/usr/bin/venusctl", Some("/home/a"), Some("/state//b/../"));
        assert_eq!(bar.marker, "/state//b/..//venus/omarchy-bar");
        // No home is the root, which leaves two slashes.
        for home in [None, Some("")] {
            let bar = Bar::new("/venusctl", home, None);
            assert_eq!(bar.source, "/../share/venus/venus.control");
            assert_eq!(bar.marker, "//.local/state/venus/omarchy-bar");
            assert_eq!(bar.link, "//.config/omarchy/plugins/venus.control");
        }
        let bar = Bar::new("/usr/bin/venusctl (deleted)", Some("./home/../me"), None);
        assert_eq!(bar.source, "/usr/share/venus/venus.control");
        assert_eq!(bar.marker, "me/.local/state/venus/omarchy-bar");
        assert_eq!(bar.link, "me/.config/omarchy/plugins/venus.control");
        assert_eq!(
            Bar::new("", None, None).source,
            "/../share/venus/venus.control"
        );
    }

    #[test]
    fn marker_records_the_entry_point() {
        let manifest =
            format!(r#"{{"id":"venus.control","entryPoints":{{"barWidget":"{ENTRY}"}}}}"#);
        let current = stamp(manifest.as_bytes());
        assert_eq!(current, format!("installed\n{ENTRY}\n").into_bytes());
        for manifest in [
            &b""[..],
            b"{",
            b"[]",
            b"{}",
            b"\"widget\"",
            br#"{"entryPoints":["widget"]}"#,
            br#"{"entryPoints":{"barWidget":7}}"#,
            br#"{"entryPoints":{"barWidget":""}}"#,
            b"{\"entryPoints\":{\"barWidget\":\"\xff\"}}",
        ] {
            assert!(stamp(manifest).is_empty(), "{manifest:?}");
        }
        assert!(!outdated(&current, &current));
        assert!(outdated(b"installed\n", &current));
        assert!(outdated(
            b"installed\nwidget-deadbeefdeadbeef/Panel.qml\n",
            &current
        ));
        assert!(outdated(&current, b""));
        for recorded in [&b""[..], b"removed\n", b"installed", b" installed\n"] {
            assert!(!outdated(recorded, &current), "{recorded:?}");
        }
    }

    #[test]
    fn plugin_list_tells_where_the_widget_stands() {
        for (plugins, state) in [
            ("[]", State::Missing),
            (" [ ] \n", State::Missing),
            (r#"[{"id":"other","enabled":true}]"#, State::Missing),
            (r#"[{"id":"venus.control","enabled":true}]"#, State::Enabled),
            (
                r#"[{"id":"venus.control","enabled":false}]"#,
                State::Disabled,
            ),
            (r#"[{"id":"venus.control"}]"#, State::Disabled),
            (
                r#"[{"id":"venus.control","enabled":"true"}]"#,
                State::Disabled,
            ),
            (r#"[{"id":"venus.control","enabled":1}]"#, State::Disabled),
            (
                r#"[7,null,"venus.control",["venus.control"],{"id":["venus.control"]},{"id":"venus.control","enabled":true}]"#,
                State::Enabled,
            ),
            (
                r#"[{"id":"venus.control"},{"id":"venus.control","enabled":true}]"#,
                State::Disabled,
            ),
            ("", State::Unavailable),
            ("null", State::Unavailable),
            ("7", State::Unavailable),
            ("{}", State::Unavailable),
            (
                r#"{"id":"venus.control","enabled":true}"#,
                State::Unavailable,
            ),
            ("[", State::Unavailable),
            ("[]]", State::Unavailable),
            (
                r#"[{"id":"venus.control","enabled":true}] and more"#,
                State::Unavailable,
            ),
            ("omarchy: the shell is not running", State::Unavailable),
        ] {
            assert_eq!(listed(plugins.as_bytes()), state, "{plugins}");
        }
        assert_eq!(listed(b"\xef\xbb\xbf[]"), State::Missing);
        // Qt takes no bytes which are not UTF-8, wherever they are.
        let broken = b"[{\"id\":\"venus.control\",\"enabled\":true,\"name\":\"\xff\"}]";
        assert_eq!(listed(broken), State::Unavailable);
    }

    #[test]
    fn the_command_line_says_how_it_went() {
        let says = |action, json, error: &str| outcome(action, json, error.to_owned());
        let line = |text: &str| Ok(Some(text.to_owned()));
        assert_eq!(
            says("install", false, ""),
            line("Venus Control added to the bar.")
        );
        assert_eq!(
            says("remove", false, ""),
            line("Venus Control removed from the bar.")
        );
        assert_eq!(says("install", true, ""), line(r#"{"installed":true}"#));
        assert_eq!(says("remove", true, ""), line(r#"{"installed":false}"#));
        assert_eq!(says("setup", false, ""), Ok(None));
        assert_eq!(says("setup", true, ""), Ok(None));
        for action in ["install", "remove", "setup"] {
            assert_eq!(says(action, false, NOWHERE), Err(NOWHERE.to_owned()));
            assert_eq!(
                says(action, true, "Could not unlink /home/a \"b\"/é"),
                Err(r#"{"error":"Could not unlink /home/a \"b\"/é"}"#.to_owned())
            );
        }
    }

    #[test]
    fn lock_files_name_their_holder() {
        let owner = Owner {
            pid: 4321,
            app: b"venus".to_vec(),
            host: b"desk".to_vec(),
            machine: b"0123".to_vec(),
            boot: b"abcd".to_vec(),
        };
        assert_eq!(owner.write(), b"4321\nvenus\ndesk\n0123\nabcd\n");
        assert_eq!(Owner::read(&owner.write()).as_ref(), Some(&owner));
        // Qt before 5.10 wrote three lines.
        let old = Owner::read(b" 4321\nvenus\ndesk\n").unwrap();
        assert_eq!((old.pid, old.app, old.host), (4321, owner.app, owner.host));
        assert!(old.machine.is_empty() && old.boot.is_empty());
        // A holder which is still writing loses the last byte of each line.
        assert_eq!(Owner::read(b"4321").unwrap().pid, 432);
        for text in [
            &b""[..],
            b"\n",
            b"venus\n",
            b"0\nvenus\n",
            b"-4\n",
            b"12x\n",
            b"\xff\n",
        ] {
            assert_eq!(Owner::read(text), None, "{text:?}");
        }
        let here = Owner::current();
        assert_eq!(here.pid, i64::from(std::process::id()));
        assert!(!here.app.is_empty() && !here.gone());
        assert!(
            Owner {
                pid: i64::from(i32::MAX),
                ..here
            }
            .gone()
        );
    }

    #[test]
    fn one_holder_at_a_time() {
        let folder = Scratch::new();
        let path = folder.path("bar.lock");
        let lock = Lock::acquire(&path, Duration::ZERO).unwrap();
        assert_eq!(fs::read(&path).unwrap(), Owner::current().write());
        let start = Instant::now();
        assert!(Lock::acquire(&path, Duration::from_millis(250)).is_none());
        assert!(start.elapsed() >= Duration::from_millis(250));
        // However long it is held: age alone lets nobody take it away.
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(31))
            .unwrap();
        drop(file);
        assert!(Lock::acquire(&path, Duration::ZERO).is_none());
        assert_eq!(fs::read(&path).unwrap(), Owner::current().write());
        drop(lock);
        assert!(!Path::new(&path).exists());
        assert!(Lock::acquire(&path, Duration::ZERO).is_some());
        // Where no lock can ever be had, there is nothing to wait for.
        let start = Instant::now();
        assert!(Lock::acquire(&folder.path("missing/bar.lock"), Duration::from_secs(9)).is_none());
        assert!(start.elapsed() < Duration::from_secs(9));
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 0);
    }

    #[test]
    fn takes_over_a_lock_nobody_holds_any_more() {
        let folder = Scratch::new();
        let path = folder.path("bar.lock");
        let take = || Lock::acquire(&path, Duration::ZERO).is_some();
        // A machine whose name for itself does not come back as it was
        // written knows none of these holders as its own.
        let me = Owner::current();
        if Owner::read(&me.write()) != Some(me) {
            return;
        }
        let dead = Owner {
            pid: i64::from(i32::MAX),
            ..Owner::current()
        };
        fs::write(&path, dead.write()).unwrap();
        assert!(take());
        // So is one whose number went to another program, or which a
        // restart ended. A holder which is still running keeps it.
        let another = Owner {
            app: b"another".to_vec(),
            ..Owner::current()
        };
        let earlier = Owner {
            boot: vec![b'0'; 36],
            ..Owner::current()
        };
        for (holder, left) in [(another, true), (earlier, true), (Owner::current(), false)] {
            fs::write(&path, holder.write()).unwrap();
            assert_eq!(take(), left, "{holder:?}");
        }
        // What became of a holder on another machine cannot be known,
        let far = Owner {
            host: b"elsewhere".to_vec(),
            machine: vec![b'f'; 32],
            ..dead
        };
        fs::write(&path, far.write()).unwrap();
        assert!(!take());
        fs::write(&path, "nonsense").unwrap();
        assert!(!take());
        // until the file is half a minute old and nobody has it locked.
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(31))
            .unwrap();
        file.lock().unwrap();
        assert!(!take());
        drop(file);
        // A command which another test starts at this moment holds on to
        // every open file of this process, and so to the lock, until it is
        // under way.
        assert!(Lock::acquire(&path, Duration::from_secs(60)).is_some());
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 0);
    }

    #[test]
    fn links_lead_where_qt_says() {
        let scratch = Scratch::new();
        let link = scratch.path("link");
        let aim = |aim: &str| {
            let _ = fs::remove_file(&link);
            symlink(aim, &link).unwrap();
            target(&link)
        };
        assert_eq!(target(&link), None);
        assert_eq!(target(&scratch.0), None);
        assert_eq!(aim("/a/b/../missing/").as_deref(), Some("/a/missing"));
        assert_eq!(aim("beside/./it"), Some(scratch.path("beside/it")));
        assert_eq!(aim(".."), Some(folder(&scratch.0).to_owned()));
        fs::create_dir(scratch.path("inner")).unwrap();
        assert_eq!(aim("inner"), Some(scratch.path("inner")));
        assert!(linked(&link) && !linked(&scratch.path("inner")) && !linked(&scratch.path("no")));
    }

    #[test]
    fn programs_are_found_the_way_qt_finds_them() {
        let folder = Scratch::new();
        for name in ["first/tool", "plain", "second"] {
            fs::create_dir_all(folder.path(name)).unwrap();
        }
        for (file, mode) in [("plain/tool", 0o644), ("second/tool", 0o755)] {
            fs::write(folder.path(file), "").unwrap();
            permit(&folder.path(file), mode);
        }
        let find = |search: Option<String>| {
            let bar = Bar {
                search,
                ..Bar::new("", None, None)
            };
            bar.find("tool")
        };
        let tool = Some(folder.path("second/tool"));
        let root = &folder.0;
        let search = format!(":{root}/missing::{root}/first:{root}/plain:{root}/./second/:");
        assert_eq!(find(Some(search)), tool);
        assert_eq!(find(Some(format!("{root}/plain:{root}/first"))), None);
        assert_eq!(find(Some(String::new())), None);
        // An entry which is not absolute counts from the current folder.
        let depth = env::current_dir().unwrap().components().count() - 1;
        let beside = format!("{}{}/second", "../".repeat(depth), &root[1..]);
        assert_eq!(find(Some(beside)), tool);
        // No search path at all is the one of the system.
        let system = Bar::new("", None, None).find("sh");
        assert!(matches!(system.as_deref(), Some("/usr/bin/sh" | "/bin/sh")));
    }

    #[test]
    fn commands_run_the_way_qt_runs_them() {
        let run = |script: &str, patience| {
            execute("/bin/sh", &["-c", script], Duration::from_millis(patience))
        };
        let out = |text: &str| Some(text.as_bytes().to_vec());
        assert_eq!(run("printf out; printf err >&2", 60_000), out("out"));
        assert_eq!(run("printf out; exit 3", 60_000), None);
        assert_eq!(run("printf out; kill -TERM $$", 60_000), None);
        assert_eq!(
            execute("/nowhere/at/all", &[], Duration::from_secs(60)),
            None
        );
        // More than a pipe holds at once.
        let much = "i=0; while [ $i -lt 3000 ]; do printf %0100d 0; i=$((i+1)); done";
        assert_eq!(run(much, 60_000).map(|text| text.len()), Some(300_000));
        // What a command leaves running is not waited for.
        assert_eq!(
            run("(sleep 3; echo late) & echo done", 60_000),
            out("done\n")
        );
        // Standard input stays open, so a reader is killed when time is up.
        let folder = Scratch::new();
        let note = folder.path("pid");
        let reader = "echo $$ > \"$0\"; read line; echo late";
        let start = Instant::now();
        let read = execute("/bin/sh", &["-c", reader, &note], Duration::from_secs(1));
        assert_eq!(read, None);
        assert!(start.elapsed() >= Duration::from_secs(1));
        let pid: libc::pid_t = fs::read_to_string(&note).unwrap().trim().parse().unwrap();
        // SAFETY: signal 0 only asks whether the process exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }

    #[test]
    fn files_are_replaced_the_way_qt_replaces_them() {
        let folder = Scratch::new();
        let file = folder.path("marker");
        let alias = folder.path("alias");
        save(&file, b"one\n").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"one\n");
        permit(&file, 0o640);
        save(&file, b"two\n").unwrap();
        assert_eq!(
            (fs::read(&file).unwrap(), mode(&file)),
            (b"two\n".to_vec(), 0o640)
        );
        // Through a link, also one which leads nowhere yet.
        symlink("marker", &alias).unwrap();
        save(&alias, b"three\n").unwrap();
        assert!(linked(&alias) && !linked(&file));
        assert_eq!(
            (fs::read(&file).unwrap(), mode(&file)),
            (b"three\n".to_vec(), 0o640)
        );
        fs::remove_file(&file).unwrap();
        save(&alias, b"four\n").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"four\n");
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 2);

        let refused = |path: &str| save(path, b"five\n").unwrap_err();
        assert_eq!(refused(&folder.0), "Filename refers to a directory");
        assert_eq!(
            refused(&folder.path("no/marker")),
            "No such file or directory"
        );
        fs::remove_file(&alias).unwrap();
        symlink("/dev/null", &alias).unwrap();
        assert_eq!(
            refused(&alias),
            format!(
                "QSaveFile cannot open '{alias}' without direct write fallback enabled: target exists and is not a regular file."
            )
        );
        permit(&file, 0o440);
        if !superuser() {
            assert_eq!(
                refused(&file),
                format!("Existing file {file} is not writable")
            );
        }
        assert_eq!(fs::read(&file).unwrap(), b"four\n");
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 2);
    }

    #[test]
    fn sets_up_once_and_then_leaves_the_bar_to_the_user() {
        if superuser() {
            return;
        }
        let desk = Desk::new();
        let bar = &desk.bar;
        let validate = format!("omarchy plugin validate {}", bar.source);
        let current = format!("installed\n{ENTRY}\n");
        // A desktop which is not there yet must be safe to try again.
        desk.set("unavailable", true);
        assert_eq!(bar.configure("setup"), ABSENT);
        assert_eq!(desk.log(), [LIST]);
        assert!(!linked(&bar.link) && !Path::new(&bar.marker).exists());
        desk.set("unavailable", false);
        // The shell can accept a widget without placing it.
        desk.set("refuse", true);
        assert_eq!(bar.configure("setup"), UNPLACED);
        assert!(bar.managed() && !desk.enabled() && !Path::new(&bar.marker).exists());
        desk.set("refuse", false);
        desk.log();
        assert_eq!(bar.configure("setup"), "");
        assert_eq!(desk.log(), [LIST, &validate, RESCAN, PUT, LIST]);
        assert_eq!(fs::read_link(&bar.link).unwrap(), Path::new(&bar.source));
        assert!(desk.enabled());
        assert_eq!(desk.marker(), current);
        assert!(!Path::new(&format!("{}.lock", bar.marker)).exists());
        assert_eq!(bar.configure("setup"), "");
        assert!(desk.log().is_empty());

        // An older release recorded no entry point: the shell may still show
        // the previous build, so it looks again, and nothing is moved.
        fs::write(&bar.marker, "installed\n").unwrap();
        assert_eq!(bar.configure("setup"), "");
        assert_eq!(desk.log(), [LIST, &validate, RESCAN]);
        assert_eq!(desk.marker(), current);
        assert_eq!(bar.configure("setup"), "");
        assert!(desk.log().is_empty());

        // A widget the user disabled stays disabled until asked for.
        desk.set("enabled", false);
        let stale = "installed\nwidget-deadbeefdeadbeef/Panel.qml\n";
        fs::write(&bar.marker, stale).unwrap();
        desk.set("unavailable", true);
        assert_eq!(bar.configure("setup"), ABSENT);
        assert_eq!(desk.marker(), stale);
        desk.set("unavailable", false);
        desk.log();
        assert_eq!(bar.configure("setup"), "");
        assert_eq!(desk.log(), [LIST, &validate, RESCAN]);
        assert!(!desk.enabled());
        assert_eq!(bar.configure("install"), "");
        assert_eq!(desk.log(), [LIST, &validate, RESCAN, PUT, LIST]);
        assert!(desk.enabled());

        assert_eq!(bar.configure("remove"), "");
        assert_eq!(desk.log(), [LIST, DISABLE, RESCAN]);
        assert!(!desk.enabled() && !linked(&bar.link));
        assert!(Path::new(&format!("{}/manifest.json", bar.source)).exists());
        assert_eq!(desk.marker(), "removed\n");
        assert_eq!(bar.configure("setup"), "");
        assert_eq!(bar.configure("remove"), "");
        assert_eq!(desk.log(), [LIST, RESCAN]);
        assert!(!linked(&bar.link));
    }

    #[test]
    fn leaves_a_plugin_of_somebody_else_alone() {
        if superuser() {
            return;
        }
        let desk = Desk::new();
        let bar = &desk.bar;
        let occupied = format!("An unrelated plugin already occupies {}", bar.link);
        fs::create_dir_all(&bar.link).unwrap();
        fs::write(format!("{}/notes", bar.link), "untouched").unwrap();
        for action in ["install", "remove", "setup"] {
            assert_eq!(bar.configure(action), occupied);
        }
        assert_eq!(
            fs::read(format!("{}/notes", bar.link)).unwrap(),
            b"untouched"
        );
        // Also a link, whether or not it leads anywhere.
        fs::remove_dir_all(&bar.link).unwrap();
        symlink(desk.folder.path("missing"), &bar.link).unwrap();
        for action in ["install", "remove", "setup"] {
            assert_eq!(bar.configure(action), occupied);
        }
        // Once this app has been here, opening it says nothing about that.
        fs::write(&bar.marker, format!("installed\n{ENTRY}\n")).unwrap();
        assert_eq!(bar.configure("setup"), "");
        assert_eq!(bar.configure("install"), occupied);
        assert!(linked(&bar.link) && desk.log().is_empty());

        fs::remove_file(&bar.link).unwrap();
        fs::remove_file(&bar.marker).unwrap();
        desk.set("elsewhere", true);
        let taken = "A plugin with the same id is already registered in another folder.";
        for action in ["install", "remove", "setup"] {
            assert_eq!(bar.configure(action), taken);
        }
        assert_eq!(desk.log(), [LIST, LIST, LIST]);
        assert!(!linked(&bar.link) && !Path::new(&bar.marker).exists());
    }

    #[test]
    fn stops_at_the_step_which_failed() {
        if superuser() {
            return;
        }
        let desk = Desk::new();
        let bar = &desk.bar;
        let validate = format!("omarchy plugin validate {}", bar.source);
        desk.set("invalid", true);
        let invalid = "Omarchy could not validate the Venus Control widget.";
        assert_eq!(bar.configure("install"), invalid);
        assert_eq!(desk.log(), [LIST, &validate]);
        assert!(!linked(&bar.link));
        desk.set("invalid", false);
        // A plugins folder which cannot be made.
        let plugins = folder(&bar.link);
        fs::create_dir_all(folder(folder(plugins))).unwrap();
        fs::write(folder(plugins), "").unwrap();
        assert_eq!(
            bar.configure("install"),
            format!("Could not link the Venus Control widget into {plugins}")
        );
        assert_eq!(desk.log(), [LIST, &validate]);
        fs::remove_file(folder(plugins)).unwrap();
        // What was done before a failure stays done.
        desk.set("stuck", true);
        let stuck =
            "Omarchy could not rescan the Venus Control widget. Run venus bar setup to retry.";
        assert_eq!(bar.configure("install"), stuck);
        assert_eq!(desk.log(), [LIST, &validate, RESCAN]);
        assert!(bar.managed() && !Path::new(&bar.marker).exists());
        desk.set("stuck", false);

        desk.write("{}");
        assert_eq!(
            bar.configure("install"),
            "Could not read the widget entry point."
        );
        assert_eq!(desk.log(), [LIST, &validate, RESCAN, PUT, LIST]);
        assert!(desk.enabled() && !Path::new(&bar.marker).exists());
        desk.write(&format!(r#"{{"entryPoints":{{"barWidget":"{ENTRY}"}}}}"#));
        fs::create_dir(&bar.marker).unwrap();
        assert_eq!(bar.configure("install"), "Filename refers to a directory");
        fs::remove_dir(&bar.marker).unwrap();

        desk.set("kept", true);
        desk.log();
        assert_eq!(
            bar.configure("remove"),
            "Could not remove Venus Control from the bar."
        );
        assert_eq!(desk.log(), [LIST, DISABLE]);
        assert!(bar.managed() && desk.enabled());
        desk.set("kept", false);
        // A widget which cannot be unlinked is off the bar all the same.
        permit(plugins, 0o555);
        let kept = bar.configure("remove");
        permit(plugins, 0o755);
        assert_eq!(kept, format!("Could not unlink {}", bar.link));
        assert_eq!(desk.log(), [LIST, DISABLE]);
        assert!(bar.managed() && !desk.enabled() && !Path::new(&bar.marker).exists());
        // Only the last look of a removal may fail.
        desk.set("stuck", true);
        assert_eq!(bar.configure("remove"), "");
        assert_eq!(desk.log(), [LIST, RESCAN]);
        assert!(!linked(&bar.link) && !desk.enabled());
        assert_eq!(desk.marker(), "removed\n");
    }

    #[test]
    fn needs_the_installed_app_and_a_free_lock() {
        if superuser() {
            return;
        }
        let desk = Desk::new();
        let elsewhere = |bar: Bar| {
            assert_eq!(bar.configure("install"), NOWHERE);
            assert_eq!(bar.configure("remove"), NOWHERE);
            assert_eq!(bar.configure("setup"), "");
        };
        let place = |program: &str, search: &str, staging| Bar {
            search: Some(search.to_owned()),
            staging,
            ..Bar::new(program, Some(&desk.folder.path("home")), None)
        };
        let program = desk.folder.path("usr/bin/venusctl");
        let stub = desk.folder.path("stub");
        elsewhere(place(&program, &stub, true));
        elsewhere(place(&program, "", false));
        elsewhere(place(&desk.folder.path("opt/bin/venusctl"), &stub, false));
        for command in ["omarchy", "omarchy-shell"] {
            let file = desk.folder.path(&format!("stub/{command}"));
            fs::rename(&file, desk.folder.path("aside")).unwrap();
            elsewhere(place(&program, &stub, false));
            fs::rename(desk.folder.path("aside"), &file).unwrap();
        }
        assert!(desk.log().is_empty() && !Path::new(&desk.folder.path("home")).exists());

        let bar = &desk.bar;
        fs::create_dir_all(folder(&bar.marker)).unwrap();
        let lock = Lock::acquire(&format!("{}.lock", bar.marker), Duration::ZERO).unwrap();
        let start = Instant::now();
        assert_eq!(
            bar.configure("setup"),
            "Another Venus bar setup is in progress."
        );
        assert!(start.elapsed() >= Duration::from_secs(2));
        drop(lock);
        assert!(desk.log().is_empty());
        // A state folder which cannot be made.
        fs::remove_dir(folder(&bar.marker)).unwrap();
        fs::write(folder(&bar.marker), "").unwrap();
        assert_eq!(
            bar.configure("install"),
            "Cannot create the Venus state directory."
        );
    }
}
