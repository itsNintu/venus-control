//! The command line: one operation on the camera for each run.
//!
//! `venus` hands every command which opens no window to this program, so the
//! help and the messages keep that name. What a command reports goes to
//! standard output with status 0. A command which fails exits with status 1
//! and prints one message on standard error instead, as an object with
//! `--json`. The text is English whatever language Omarchy is set to: nothing
//! here calls `i18n::follow`.

use crate::{
    bar, camera, controls,
    device::{self, Device},
    files::{self, clean},
    firmware,
    json::{self, Q},
    microphone, presets,
    videomodes::{self, VideoMode, VideoModes},
};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    os::unix::ffi::OsStrExt,
    path::Path,
};

const USAGE: &str = "\
Venus Control for Hollyland VenusLiv Air
  venus [panel] [--demo]       Floating camera controls
  venus open [--demo]          Resizable window
  venus status [--json] [--quick]
  venus device [--json]         Camera firmware, features and USB microphone
  venus firmware [--json]       Check Hollyland's public firmware listing
  venus modes [--json]          USB resolutions, frame rates and pixel formats
  venus set resolution <width>x<height>@<fps> [--json]
  venus set format MJPG|NV12|YUYV [--json]
  venus set mic <0-100> [--json]
  venus set mute on|off [--json]
  venus set <key> <value> [--json]
  venus save <1-3> \"name\" [--replace] [--json]
  venus load <1-3> [--json]
  venus bar install|remove [--json]
  venus skill install [--json]

Keys: zoom, aperture, shutter, iso, flicker, lock, face, wb, ev, contrast,
      saturation, sharpness
Use list labels (e.g. shutter 1/60, iso 200), on/off for face and lock,
and auto for controls reporting isAuto 0 or 1. Values apply on the camera.
";

/// Why a command stopped. A capture mode which could not be set also says
/// whether the camera was busy or refused the mode.
#[derive(Debug, PartialEq)]
struct Failure {
    message: String,
    code: &'static str,
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { message, code: "" }
    }
}

/// The camera a command works on: the one attached, or with `--demo` a
/// simulated one which starts from the same settings on every run.
struct Target {
    device: Device,
    demo: bool,
}

impl Target {
    fn details(&self) -> Value {
        if self.demo {
            camera::demo_details()
        } else {
            camera::details(&self.device)
        }
    }

    fn microphone(&self, key: &str, value: i32) -> Value {
        if self.demo {
            microphone::demo(&json::object(), key, value)
        } else {
            microphone::run(&self.device, key, value)
        }
    }

    fn modes(&self, requested: &str) -> VideoModes {
        if self.demo {
            VideoModes::demo(requested, VideoMode::default())
        } else {
            VideoModes::run(&self.device, requested)
        }
    }

    // The settings once a patch is applied, or as they are for an empty one.
    fn settings(&self, state: &Value, patch: &Value) -> camera::Outcome {
        if self.demo {
            camera::demo(state, patch)
        } else {
            camera::run(&self.device, state, patch)
        }
    }
}

/// The arguments as the Qt program read them: each byte which is not UTF-8
/// replaced and a byte order mark at the start dropped. Qt also kept the
/// switch of its own QML debugger to itself, with one dash or two, so that
/// one never reached the command line either.
pub fn arguments(raw: &[OsString]) -> Vec<String> {
    let mut args = Vec::new();
    let mut at = 0;
    while at < raw.len() {
        let arg = raw[at].as_bytes();
        let name = if arg.starts_with(b"--") {
            &arg[1..]
        } else {
            arg
        };
        at += 1;
        if name.starts_with(b"-qmljsdebugger=") {
            continue;
        }
        // Written apart from its value, it takes the next argument with it.
        if name == b"-qmljsdebugger" && at < raw.len() {
            at += 1;
            continue;
        }
        args.push(device::text(arg));
    }
    args
}

/// Run one command line, given without the program's name, and return the
/// exit status.
pub fn run(args: &[&str]) -> i32 {
    let (code, out, error) = answer(args);
    // With nobody left to read the result, the program ends on the spot as
    // any command does, where Rust would carry on without a word.
    // SAFETY: the default handling of a signal asks nothing of this program.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let _ = io::stdout().write_all(out.as_bytes());
    let _ = io::stderr().write_all(error.as_bytes());
    code
}

// The exit status of a command line and what it prints on each stream.
fn answer(args: &[&str]) -> (i32, String, String) {
    let mut args = args.to_vec();
    let json = take(&mut args, "--json");
    let mut out = String::new();
    match command(args, json, &mut out) {
        Ok(code) => (code, out, String::new()),
        Err(failure) if json => {
            let mut error = json!({"error": failure.message});
            if !failure.code.is_empty() {
                json::set(&mut error, "code", failure.code.into());
            }
            (1, out, json::compact(&error) + "\n")
        }
        Err(failure) => (1, out, failure.message + "\n"),
    }
}

// Take a flag out wherever it stands, and say whether it was there.
fn take(args: &mut Vec<&str>, flag: &str) -> bool {
    let before = args.len();
    args.retain(|arg| *arg != flag);
    args.len() != before
}

fn command(mut args: Vec<&str>, json: bool, out: &mut String) -> Result<i32, Failure> {
    match args.as_slice() {
        ["--help"] | ["-h"] => {
            out.push_str(USAGE);
            return Ok(0);
        }
        ["--version"] => {
            out.push_str(concat!(env!("CARGO_PKG_VERSION"), "\n"));
            return Ok(0);
        }
        ["bar", action @ ("install" | "remove" | "setup")] => return Ok(bar::run(action, json)),
        ["skill", "install"] => return skill(&home(env::var_os("HOME")), json, out),
        _ => {}
    }
    // The other flags only count from here on, so `--help --demo` is no call
    // for help and `bar install --demo` never reaches the bar.
    let demo = take(&mut args, "--demo");
    let replace = take(&mut args, "--replace");
    let quick = take(&mut args, "--quick");
    let word = |at: usize| args.get(at).copied().unwrap_or_default();
    let (verb, key) = (word(0), word(1));
    if quick && verb != "status" && !(verb == "set" && key == "zoom") {
        return Err("Use --quick with status or set zoom.".into());
    }
    let complete = match verb {
        "status" | "modes" | "device" | "firmware" => args.len() == 1,
        "set" | "save" => args.len() == 3,
        "load" => args.len() == 2,
        _ => false,
    };
    if !complete {
        return Err(USAGE.into());
    }
    let device = if demo {
        Device {
            serial: "example".into(),
            model: "Demo".into(),
            ..Device::default()
        }
    } else {
        let mut found = Device::discover(Path::new("/sys/class"));
        match found.len() {
            1 => found.remove(0),
            0 => return Err("No VenusLiv Air connected.".into()),
            _ => return Err("Connect one VenusLiv Air at a time.".into()),
        }
    };
    let target = Target { device, demo };
    match (verb, key) {
        ("firmware", _) => Ok(listing(&target, json, out)),
        ("device", _) | ("set", "mic" | "mute") => about(&target, &args, json, out),
        ("modes", _) | ("set", "resolution" | "format") => capture(&target, &args, json, out),
        _ => settings(&target, &args, quick, replace, json, out),
    }
}

// The home folder as Qt names it, given what HOME holds: read the way an
// argument is, the root when it says nothing, and the path cleaned.
fn home(variable: Option<OsString>) -> String {
    let home = device::text(variable.unwrap_or_default().as_bytes());
    clean(if home.is_empty() { "/" } else { &home })
}

// `venus skill install`: a guide to this command line for coding agents,
// written once and never over one which is already there.
fn skill(home: &str, json: bool, out: &mut String) -> Result<i32, Failure> {
    let folder = format!("{home}/.agents/skills/venus");
    if fs::create_dir_all(&folder).is_err() {
        return Err("Cannot create skill directory".into());
    }
    let file = format!("{folder}/SKILL.md");
    if Path::new(&file).exists() {
        return Err("A Venus skill already exists.".into());
    }
    let guide = format!(
        "---\nname: venus\ndescription: Control a Hollyland VenusLiv Air camera on Linux.\n---\n\
         Read `venus status --json` first. Use only requested controls. Preserve user presets.\n\n\
         ```\n{USAGE}```\n"
    );
    files::replace(Path::new(&file), guide.as_bytes())?;
    let done = if json { "{\"installed\":true}" } else { &file };
    let _ = writeln!(out, "{done}");
    Ok(0)
}

// `venus firmware`: what Hollyland lists beside what the camera runs. The
// report is printed either way, and status 1 says the listing was not read.
fn listing(target: &Target, json: bool, out: &mut String) -> i32 {
    let details = target.details();
    let installed = details["firmware"].text();
    let listing = if target.demo {
        firmware::demo()
    } else {
        firmware::fetch()
    };
    let mut info = listing.compare(installed);
    if !installed.is_empty() {
        json::set(&mut info, "installed", installed.into());
    }
    json::set(&mut info, "guide", firmware::GUIDE.into());
    if json {
        out.push_str(&json::indented(&info));
    } else {
        let known = if installed.is_empty() {
            "Unknown"
        } else {
            installed
        };
        let _ = writeln!(out, "Installed     {known}");
        if info.has("latest") {
            let _ = writeln!(out, "Latest listed {}", info["latest"].text());
        }
        let _ = writeln!(out, "Status        {}", info["status"].text());
        let _ = writeln!(
            out,
            "On the camera, open Settings > Version > Check for Updates."
        );
        let _ = writeln!(out, "{}", firmware::GUIDE);
    }
    let unread = matches!(
        listing.state,
        firmware::State::Offline | firmware::State::Invalid
    );
    i32::from(unread)
}

// `venus device`, and `venus set mic|mute`, which answers with the
// microphone alone.
fn about(target: &Target, args: &[&str], json: bool, out: &mut String) -> Result<i32, Failure> {
    let set = args[0] == "set";
    let (mut key, mut number) = ("", -1);
    if set && args[1] == "mic" {
        key = "level";
        number = whole(args[2])
            .filter(|level| microphone::accepts(key, *level))
            .ok_or("Choose a microphone level from 0 to 100.")?;
    } else if set {
        key = "mute";
        number = match lower(args[2]).as_str() {
            "on" => 1,
            "off" => 0,
            _ => return Err("Use on or off.".into()),
        };
    }
    let mic = target.microphone(key, number);
    if set && mic.has("error") {
        return Err(mic["error"].text().into());
    }
    let mut info = if set {
        json::object()
    } else {
        target.details()
    };
    json::set(&mut info, "microphone", mic.clone());
    if json {
        out.push_str(&json::indented(&info));
        return Ok(0);
    }
    if info.has("firmware") {
        let _ = writeln!(out, "Firmware      {}", info["firmware"].text());
    }
    if info.has("mbps") {
        let _ = writeln!(out, "USB link      {} Mb/s", info["mbps"].int(0));
    }
    if info.has("error") {
        let _ = writeln!(out, "{}", info["error"].text());
    }
    if mic.has("error") {
        let _ = writeln!(out, "{}", mic["error"].text());
    } else {
        let muted = if mic["mute"].flag(false) {
            "muted"
        } else {
            "unmuted"
        };
        let _ = writeln!(out, "Microphone    {}%  {muted}", mic["level"].int(0));
    }
    for field in ["profiles", "unavailable"] {
        let list: Vec<&str> = info[field].items().iter().map(Q::text).collect();
        if !list.is_empty() {
            let _ = writeln!(out, "{field:<14}{}", list.join(", "));
        }
    }
    Ok(0)
}

// `venus modes`, and `venus set resolution|format`, which changes the
// capture mode first.
fn capture(target: &Target, args: &[&str], json: bool, out: &mut String) -> Result<i32, Failure> {
    let word = |at: usize| args.get(at).copied().unwrap_or_default();
    let format = word(1) == "format";
    let requested = if format {
        word(2).to_uppercase()
    } else {
        word(2).to_owned()
    };
    if format && !["MJPG", "NV12", "YUYV"].contains(&requested.as_str()) {
        return Err("Choose a pixel format from venus modes.".into());
    }
    if args[0] == "set" && !format && !requested.contains('@') {
        return Err("Choose a mode from venus modes.".into());
    }
    let modes = target.modes(&requested);
    if !modes.error.is_empty() {
        let code = if modes.busy { "busy" } else { "mode" };
        return Err(Failure {
            message: modes.error,
            code,
        });
    }
    if json {
        out.push_str(&json::indented(&modes.json()));
        return Ok(0);
    }
    let (current, fourcc) = (modes.current.id(), modes.current.fourcc());
    for mode in &modes.choices {
        let id = mode.id();
        let chosen = id == current;
        let formats: Vec<String> = modes
            .formats(&id)
            .into_iter()
            .map(|name| {
                if chosen && name == fourcc {
                    format!("[{name}]")
                } else {
                    name
                }
            })
            .collect();
        let mark = if chosen { "*" } else { " " };
        let _ = writeln!(out, "{mark} {id}  {}", formats.join("  "));
    }
    Ok(0)
}

// `venus status`, `set <key> <value>`, `save` and `load`: read the settings,
// change them if asked to, and show what the camera has now.
fn settings(
    target: &Target,
    args: &[&str],
    quick: bool,
    replace: bool,
    json: bool,
    out: &mut String,
) -> Result<i32, Failure> {
    let verb = args[0];
    let nothing = json::object();
    let mut result = if quick && !target.demo {
        camera::zoom_info(&target.device)
    } else {
        target.settings(&nothing, &nothing)
    };
    // V4L2 modes can still be changed without HID access. In the bar's
    // snapshot, leave zoom out if the camera hasn't been authorized.
    if !result.error.is_empty() && !(quick && json && verb == "status") {
        return Err(result.error.into());
    }
    let mut patch = json::object();
    if verb == "load" || verb == "save" {
        let slot = whole(args[1]).unwrap_or(0);
        if !(1..=3).contains(&slot) {
            return Err("Select slot 1, 2 or 3.".into());
        }
        let file = presets::path(&target.device.serial, slot, None);
        if verb == "save" {
            presets::save(&file, args[2], &result.state, replace)?;
        } else {
            patch = controls::object(&presets::read(&file)?["settings"]);
        }
    } else if verb == "set" {
        patch = change(&result.state, args[1], args[2])?;
    }
    if patch.entries().next().is_some() {
        result = target.settings(&result.state, &patch);
        if !result.error.is_empty() {
            return Err(result.error.into());
        }
    }
    if quick {
        result.state = controls::subset(&result.state, &["zoom"]);
    }
    let device = &target.device;
    if json {
        let mut data = json!({
            "model": device.model,
            "video": device.video,
            "hid": device.hid,
            "controls": result.state,
        });
        if !result.error.is_empty() {
            json::set(&mut data, "warning", result.error.into());
        }
        if verb == "status" {
            json::set(&mut data, "videoModes", target.modes("").json());
        }
        out.push_str(&json::indented(&data));
        return Ok(0);
    }
    let _ = writeln!(out, "{}  {}  {}", device.model, device.video, device.hid);
    for (key, raw) in result.state.entries() {
        if !raw.has("cur") || key == "spot" {
            continue;
        }
        let value = if key == "face" || key == "lock" {
            let on = raw["cur"].int(0) != 0;
            String::from(if on { "on" } else { "off" })
        } else {
            shown(raw)
        };
        let disabled = if raw["enable"].int(0) == 1 {
            ""
        } else {
            " (disabled)"
        };
        let _ = writeln!(out, "{key:<14}{value}{disabled}");
    }
    if verb == "save" {
        let _ = writeln!(out, "Saved preset {}", args[1]);
    }
    Ok(0)
}

// The patch for `set <key> <value>`. A list takes one of its labels, a
// switch on or off, and any other control a number. Naming a value also
// turns a control which was automatic to manual.
fn change(state: &Value, key: &str, value: &str) -> Result<Value, Failure> {
    let text = lower(value);
    let raw = &state[key];
    if !raw.has("cur") || key == "spot" {
        return Err("Unknown control. Use venus status.".into());
    }
    let mode = raw["isAuto"].int(2);
    let mut automatic = -1;
    let mut number = raw["cur"].double(0.0);
    if text == "auto" {
        if mode == 2 {
            return Err("No auto mode on this control.".into());
        }
        automatic = 0;
    } else {
        if mode < 2 {
            automatic = 1;
        }
        if key == "lock" || key == "face" {
            number = match text.as_str() {
                "on" => 1.0,
                "off" => 0.0,
                _ => return Err("Use on or off.".into()),
            };
        } else if raw["list"].is_array() {
            let labels = raw["list"].items();
            let at = labels.iter().position(|label| lower(label.text()) == text);
            number = at.ok_or("Unknown option. Use a value listed in venus status --json.")? as f64;
        } else {
            number = real(&text).ok_or("Use a numeric value.")?;
        }
    }
    Ok(controls::change(state, key, number, automatic))
}

// A value as the status table shows it: the label a list is set to, any
// other value as a number, and what an automatic control settled on.
fn shown(raw: &Value) -> String {
    let list = raw["list"].items();
    let value = if list.is_empty() {
        videomodes::general(raw["cur"].double(0.0))
    } else {
        let label = usize::try_from(raw["cur"].int(0))
            .ok()
            .and_then(|at| list.get(at));
        label.map_or("", Q::text).to_owned()
    };
    if raw["isAuto"].int(-1) == 0 {
        format!("auto ({value})")
    } else {
        value
    }
}

// Lower case as `QString::toLower` gives it: each character by itself, so a
// sigma which ends a word stays the letter it was.
fn lower(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

// A whole number as `QString::toInt` reads it: decimal digits after an
// optional sign, with nothing around them but ASCII white space, and no
// larger than 32 bits hold.
fn whole(text: &str) -> Option<i32> {
    text.trim_matches(|c| matches!(c, '\t'..='\r' | ' '))
        .parse()
        .ok()
}

// A finite number as `QString::toDouble` reads it: decimal or scientific
// notation and nothing else, with white space of any kind around it. One
// too large for a double is refused, and so is one which is not zero but
// would be read as zero.
fn real(text: &str) -> Option<f64> {
    let text = text.trim();
    let plain = |byte: u8| byte.is_ascii_digit() || b"+-.eE".contains(&byte);
    if !text.bytes().all(plain) {
        return None;
    }
    let value: f64 = text.parse().ok()?;
    let digits = text.split(['e', 'E']).next().unwrap_or_default();
    let lost = value == 0.0 && digits.bytes().any(|digit| (b'1'..=b'9').contains(&digit));
    (value.is_finite() && !lost).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    // What a command line with the simulated camera prints, or its message.
    fn demo(args: &[&str]) -> Result<String, String> {
        assert!(args.contains(&"--demo"));
        let (code, out, error) = answer(args);
        match code {
            0 => {
                assert_eq!(error, "", "{args:?}");
                Ok(out)
            }
            _ => {
                assert_eq!((code, out.as_str()), (1, ""), "{args:?}");
                Err(error.strip_suffix('\n').unwrap().to_owned())
            }
        }
    }

    #[test]
    fn the_help_is_the_original_text() {
        assert_eq!(USAGE.len(), 1001);
        assert_eq!(USAGE.lines().count(), 21);
        assert!(USAGE.starts_with("Venus Control for Hollyland VenusLiv Air\n  venus [panel]"));
        assert!(USAGE.contains("\n  venus save <1-3> \"name\" [--replace] [--json]\n"));
        assert!(USAGE.contains("\n  venus bar install|remove [--json]\n"));
        assert!(USAGE.ends_with("isAuto 0 or 1. Values apply on the camera.\n"));
        for args in [
            &["--help"][..],
            &["-h"],
            &["--help", "--json"],
            &["--json", "-h"],
        ] {
            assert_eq!(
                answer(args),
                (0, USAGE.to_owned(), String::new()),
                "{args:?}"
            );
        }
        let version = concat!(env!("CARGO_PKG_VERSION"), "\n");
        for args in [&["--version"][..], &["--json", "--version"]] {
            assert_eq!(answer(args), (0, version.to_owned(), String::new()));
        }
    }

    #[test]
    fn anything_else_is_answered_with_the_usage() {
        let plain = (1, String::new(), format!("{USAGE}\n"));
        for args in [
            &[][..],
            &["help"],
            &["-v"],
            &["--help", "extra"],
            &["--version", "extra"],
            &["--help", "--demo"],
            &["--version", "--demo"],
            &["--replace"],
            &["bogus"],
            &["STATUS", "--demo"],
            &["status", "extra"],
            &["status", "--demo", "extra"],
            &["modes", "extra", "--demo"],
            &["device", "extra", "--demo"],
            &["firmware", "extra", "--demo"],
            &["set"],
            &["set", "zoom"],
            &["set", "zoom", "1", "2", "--demo"],
            &["save", "1"],
            &["save", "1", "a", "b", "--demo"],
            &["save", "2", "--replace", "--demo"],
            &["load"],
            &["load", "1", "2", "--demo"],
            &["bar"],
            &["bar", "bogus"],
            &["bar", "install", "extra"],
            &["bar", "install", "--demo"],
            &["bar", "setup", "--replace"],
            &["skill"],
            &["skill", "install", "extra"],
            &["skill", "install", "--demo"],
            &["watch", "extra"],
            &["panel"],
        ] {
            assert_eq!(answer(args), plain, "{args:?}");
        }
        // A flag is taken out wherever it stands, also where a value belongs.
        let (code, out, error) = answer(&["set", "zoom", "--json", "--demo"]);
        assert_eq!((code, out.as_str()), (1, ""));
        assert!(
            error.starts_with("{\"error\":\"Venus Control for Hollyland VenusLiv Air\\n  venus")
        );
        assert!(error.ends_with("Values apply on the camera.\\n\"}\n"));
        assert_eq!(error.len(), 1037);
    }

    #[test]
    fn quick_goes_with_status_and_zoom_only() {
        let refused = "Use --quick with status or set zoom.";
        for args in [
            &["--quick"][..],
            &["bogus", "--quick", "--demo"],
            &["bar", "install", "--quick"],
            &["modes", "--quick", "--demo"],
            &["device", "--quick", "--demo"],
            &["firmware", "--quick", "--demo"],
            &["set", "iso", "200", "--quick", "--demo"],
            &["set", "ZOOM", "2", "--quick", "--demo"],
            &["set", "mic", "50", "--quick", "--demo"],
            &["save", "1", "x", "--quick", "--demo"],
            &["load", "1", "--quick", "--demo"],
        ] {
            assert_eq!(answer(args), (1, String::new(), format!("{refused}\n")));
        }
        assert_eq!(
            answer(&["modes", "--quick", "--json", "--demo"]).2,
            format!("{{\"error\":\"{refused}\"}}\n")
        );
        // The usage is checked second.
        assert_eq!(
            demo(&["status", "extra", "--quick", "--demo"]),
            Err(USAGE.to_owned())
        );
        assert_eq!(
            demo(&["set", "zoom", "--quick", "--demo"]),
            Err(USAGE.to_owned())
        );
        assert_eq!(
            demo(&["--quick", "status", "--demo"]),
            Ok("Demo    \nzoom          1\n".into())
        );
        assert_eq!(
            demo(&["set", "zoom", "1.5", "--quick", "--demo"]),
            Ok("Demo    \nzoom          1.5\n".into())
        );
        assert_eq!(
            demo(&["set", "zoom", "1.5", "--quick", "--json", "--demo"]),
            Ok(concat!(
                "{\n    \"controls\": {\n        \"zoom\": {\n            \"cmd\": 566,\n",
                "            \"cur\": 1.5,\n            \"def\": 1,\n            \"enable\": 1,\n",
                "            \"isAuto\": 2,\n            \"max\": 4,\n            \"min\": 1,\n",
                "            \"step\": 0.1\n        }\n    },\n    \"hid\": \"\",\n",
                "    \"model\": \"Demo\",\n    \"video\": \"\"\n}\n"
            )
            .into())
        );
        let status = demo(&["status", "--quick", "--json", "--demo"]).unwrap();
        let status = json::parse(status.as_bytes()).unwrap();
        assert_eq!(status["controls"].keys(), ["zoom"]);
        assert_eq!(status["videoModes"]["current"]["id"].text(), "1920x1080@30");
    }

    #[test]
    fn status_is_a_table_or_the_whole_state() {
        let table = "Demo    \n\
                     aperture      1.5\n\
                     contrast      8\n\
                     ev            0.5\n\
                     face          on\n\
                     flicker       50HZ\n\
                     iso           auto (320)\n\
                     lock          off\n\
                     saturation    4\n\
                     sharpness     42\n\
                     shutter       auto (1/60)\n\
                     wb            5200\n\
                     zoom          1\n";
        for args in [
            &["status", "--demo"][..],
            &["--demo", "status"],
            &["status", "--demo", "--demo"],
            &["status", "--replace", "--demo"],
        ] {
            assert_eq!(demo(args).as_deref(), Ok(table), "{args:?}");
        }
        let whole = demo(&["--json", "status", "--demo", "--json"]).unwrap();
        assert!(whole.starts_with("{\n    \"controls\": {\n        \"aperture\": {\n"));
        assert!(whole.ends_with("    }\n}\n"));
        let whole = json::parse(whole.as_bytes()).unwrap();
        assert_eq!(
            whole.keys(),
            ["controls", "hid", "model", "video", "videoModes"]
        );
        assert_eq!(whole["controls"].keys().len(), 15);
        assert_eq!(whole["model"].text(), "Demo");
        assert_eq!(whole["videoModes"]["modes"].items().len(), 3);
        // A change answers with the settings and leaves the capture modes out.
        let changed = demo(&["set", "zoom", "2", "--json", "--demo"]).unwrap();
        let changed = json::parse(changed.as_bytes()).unwrap();
        assert_eq!(changed.keys(), ["controls", "hid", "model", "video"]);
        assert_eq!(changed["controls"]["zoom"]["cur"].int(0), 2);
        assert_eq!(changed["controls"]["crop"]["cw"].int(0), 1920);
    }

    // The line of the status table for a control after `set <key> <value>`.
    fn set(key: &str, value: &str) -> Result<String, String> {
        let table = demo(&["set", key, value, "--demo"])?;
        let line = table.lines().find(|line| line.starts_with(key)).unwrap();
        Ok(line[14..].to_owned())
    }

    #[test]
    fn set_takes_numbers_labels_and_switches() {
        let fine = |text: &str| Ok(text.to_owned());
        let refused = |text: &str| Err(text.to_owned());
        let number = "Use a numeric value.";
        let option = "Unknown option. Use a value listed in venus status --json.";
        let switch = "Use on or off.";
        let fixed = "No auto mode on this control.";
        let unknown = "Unknown control. Use venus status.";
        let range = |key: &str| format!("Invalid or unavailable camera control ({key})");
        for (key, value, expected) in [
            ("zoom", "2", fine("2")),
            ("zoom", "2.0", fine("2")),
            ("zoom", "2.", fine("2")),
            ("zoom", " 2", fine("2")),
            ("zoom", "\t2\u{a0}", fine("2")),
            ("zoom", "+2", fine("2")),
            ("zoom", "2E0", fine("2")),
            ("zoom", "0.1e1", fine("1")),
            ("zoom", "1.2345678", fine("1.23457")),
            ("zoom", "3.9999999", fine("4")),
            ("zoom", "4.1", refused(&range("zoom"))),
            ("zoom", "0.99", refused(&range("zoom"))),
            ("zoom", "", refused(number)),
            ("zoom", "abc", refused(number)),
            ("zoom", "2x", refused(number)),
            ("zoom", "2,5", refused(number)),
            ("zoom", "0x10", refused(number)),
            ("zoom", "nan", refused(number)),
            ("zoom", "inf", refused(number)),
            ("zoom", "1e400", refused(number)),
            ("zoom", "on", refused(number)),
            ("zoom", "auto", refused(fixed)),
            ("zoom", "AUTO", refused(fixed)),
            ("ev", "-1", fine("-1")),
            ("ev", "-0", fine("0")),
            ("ev", "0.3333", fine("0.3333")),
            ("ev", "0.16666666666666663", fine("0.166667")),
            ("ev", "1e-7", fine("1e-07")),
            ("ev", "0.0001234", fine("0.0001234")),
            ("ev", "0.00001234", fine("1.234e-05")),
            ("ev", "2.9999999999999996", fine("3")),
            ("ev", "-3.01", refused(&range("ev"))),
            ("ev", "1e-400", refused(number)),
            ("wb", "5250.5", fine("5250.5")),
            ("wb", "6.5e3", fine("6500")),
            ("wb", "auto", fine("auto (5200)")),
            ("wb", "7001", refused(&range("wb"))),
            ("iso", "200", fine("200")),
            ("iso", "auto", fine("auto (320)")),
            ("iso", "1e2", refused(option)),
            ("iso", "5", refused(option)),
            ("iso", "", refused(option)),
            ("shutter", "1/100", fine("1/100")),
            ("aperture", "2.0", fine("2.0")),
            ("aperture", "2", refused(option)),
            ("aperture", "auto", refused(fixed)),
            ("flicker", "60hz", fine("60HZ")),
            ("flicker", "OFF", fine("OFF")),
            ("flicker", "1", refused(option)),
            ("lock", "ON", fine("on")),
            ("lock", "open", refused(switch)),
            ("lock", "1", refused(switch)),
            ("lock", "auto", refused(fixed)),
            ("face", "Off", fine("off")),
            ("face", "true", refused(switch)),
            ("face", "", refused(switch)),
            ("spot", "1", refused(unknown)),
            ("tone", "auto", refused(unknown)),
            ("crop", "1", refused(unknown)),
            ("ZOOM", "2", refused(unknown)),
            (" zoom", "2", refused(unknown)),
            ("MIC", "5", refused(unknown)),
            ("Mute", "on", refused(unknown)),
            ("", "1", refused(unknown)),
        ] {
            assert_eq!(set(key, value), expected, "set {key:?} {value:?}");
        }
        // A named value turns an automatic control to manual.
        let state = camera::demo(&json::object(), &json::object()).state;
        let patch = |key, value| json::compact(&change(&state, key, value).unwrap());
        assert_eq!(patch("iso", "200"), r#"{"iso":{"cur":3,"isAuto":1}}"#);
        assert_eq!(patch("iso", "auto"), r#"{"iso":{"cur":5,"isAuto":0}}"#);
        assert_eq!(patch("wb", "auto"), r#"{"wb":{"cur":5200,"isAuto":0}}"#);
        assert_eq!(patch("zoom", "1.5"), r#"{"zoom":{"cur":1.5,"isAuto":2}}"#);
        assert_eq!(patch("face", "off"), r#"{"face":{"cur":0}}"#);
        assert_eq!(
            demo(&["set", "zoom", "9", "--json", "--demo"]),
            Err(r#"{"error":"Invalid or unavailable camera control (zoom)"}"#.into())
        );
    }

    #[test]
    fn the_microphone_takes_a_level_or_a_switch() {
        let refused = "Choose a microphone level from 0 to 100.";
        let shown = |level: i32, muted: &str| Ok(format!("Microphone    {level}%  {muted}\n"));
        for (key, value, expected) in [
            ("mic", "0", shown(0, "unmuted")),
            ("mic", "100", shown(100, "unmuted")),
            ("mic", " 50", shown(50, "unmuted")),
            ("mic", "50 ", shown(50, "unmuted")),
            ("mic", "+50", shown(50, "unmuted")),
            ("mic", "050", shown(50, "unmuted")),
            ("mic", "-0", shown(0, "unmuted")),
            ("mic", "101", Err(refused.into())),
            ("mic", "-5", Err(refused.into())),
            ("mic", "5.5", Err(refused.into())),
            ("mic", "1e1", Err(refused.into())),
            ("mic", "0x10", Err(refused.into())),
            ("mic", "50\u{a0}", Err(refused.into())),
            ("mic", "4294967346", Err(refused.into())),
            ("mic", "", Err(refused.into())),
            ("mic", "auto", Err(refused.into())),
            ("mute", "on", shown(75, "muted")),
            ("mute", "Off", shown(75, "unmuted")),
            ("mute", "1", Err("Use on or off.".into())),
            ("mute", "", Err("Use on or off.".into())),
        ] {
            assert_eq!(
                demo(&["set", key, value, "--demo"]),
                expected,
                "{key} {value:?}"
            );
        }
        assert_eq!(
            demo(&["set", "mic", "34", "--json", "--demo"]),
            Ok(concat!(
                "{\n    \"microphone\": {\n        \"level\": 34,\n",
                "        \"levelWritable\": true,\n        \"mute\": false,\n",
                "        \"muteWritable\": true\n    }\n}\n"
            )
            .into())
        );
        assert_eq!(
            demo(&["device", "--demo"]),
            Ok("Firmware      3.2.8.05\n\
                USB link      5000 Mb/s\n\
                Microphone    75%  unmuted\n\
                profiles      Cool\n\
                unavailable   HDR, Auto framing, Gestures, Pan and tilt\n"
                .into())
        );
        let device = demo(&["device", "--json", "--demo"]).unwrap();
        assert_eq!(
            json::parse(device.as_bytes()).unwrap().keys(),
            ["firmware", "mbps", "microphone", "profiles", "unavailable"]
        );
    }

    #[test]
    fn the_firmware_report_names_the_listing() {
        assert_eq!(
            demo(&["firmware", "--demo"]),
            Ok("Installed     3.2.8.05\n\
                Status        unlisted\n\
                On the camera, open Settings > Version > Check for Updates.\n\
                https://faq.hollyland.com/firmware-updates/cameras/venusliv-air\n"
                .into())
        );
        assert_eq!(
            demo(&["firmware", "--demo", "--json"]),
            Ok(concat!(
                "{\n    \"guide\": \"https://faq.hollyland.com/firmware-updates/cameras/venusliv-air\",\n",
                "    \"installed\": \"3.2.8.05\",\n    \"status\": \"unlisted\"\n}\n"
            )
            .into())
        );
    }

    #[test]
    fn capture_modes_are_listed_and_changed() {
        let fine = |text: &str| Ok(text.to_owned());
        let refused = |text: &str| Err(text.to_owned());
        let format = "Choose a pixel format from venus modes.";
        let mode = "Choose a mode from venus modes.";
        let size = "Unsupported resolution or frame rate.";
        let listed = "* 1920x1080@30  [MJPG]  NV12  YUYV\n  1920x1080@60  NV12  YUYV\n  3840x2160@30  MJPG  NV12\n";
        assert_eq!(demo(&["modes", "--demo"]), fine(listed));
        for (key, value, expected) in [
            ("resolution", "1920x1080@30", fine(listed)),
            (
                "resolution",
                "1920x1080@60",
                fine(
                    "  1920x1080@30  MJPG  NV12  YUYV\n* 1920x1080@60  [NV12]  YUYV\n  3840x2160@30  MJPG  NV12\n",
                ),
            ),
            ("resolution", "3840x2160@60", refused(size)),
            ("resolution", "1920X1080@60", refused(size)),
            ("resolution", "1920x1080@60.0", refused(size)),
            ("resolution", "@", refused(size)),
            ("resolution", "1920x1080", refused(mode)),
            ("resolution", "MJPG", refused(mode)),
            ("resolution", "", refused(mode)),
            (
                "format",
                "nv12",
                fine(
                    "* 1920x1080@30  MJPG  [NV12]  YUYV\n  1920x1080@60  NV12  YUYV\n  3840x2160@30  MJPG  NV12\n",
                ),
            ),
            ("format", "MJPG", fine(listed)),
            (
                "format",
                "Yuyv",
                fine(
                    "* 1920x1080@30  MJPG  NV12  [YUYV]\n  1920x1080@60  NV12  YUYV\n  3840x2160@30  MJPG  NV12\n",
                ),
            ),
            ("format", "h264", refused(format)),
            ("format", " nv12", refused(format)),
            ("format", "1920x1080@60", refused(format)),
            ("format", "", refused(format)),
            (
                "Resolution",
                "3840x2160@30",
                refused("Unknown control. Use venus status."),
            ),
            (
                "FORMAT",
                "nv12",
                refused("Unknown control. Use venus status."),
            ),
        ] {
            assert_eq!(
                demo(&["set", key, value, "--demo"]),
                expected,
                "{key} {value:?}"
            );
        }
        // Only a mode the camera turned down says why.
        assert_eq!(
            demo(&["set", "resolution", "3840x2160@60", "--json", "--demo"]),
            Err(format!("{{\"code\":\"mode\",\"error\":\"{size}\"}}"))
        );
        assert_eq!(
            demo(&["set", "format", "bogus", "--json", "--demo"]),
            Err(format!("{{\"error\":\"{format}\"}}"))
        );
        let modes = demo(&["set", "resolution", "3840x2160@30", "--json", "--demo"]).unwrap();
        let modes = json::parse(modes.as_bytes()).unwrap();
        assert_eq!(modes.keys(), ["current", "error", "modes"]);
        assert_eq!(modes["current"]["id"].text(), "3840x2160@30");
    }

    #[test]
    fn presets_take_slots_one_to_three() {
        // Every one of these is turned down before a file is looked for.
        for slot in ["0", "4", "-1", "abc", "2.0", "", "4294967297", "1\u{a0}"] {
            for args in [
                &["load", slot, "--demo"][..],
                &["save", slot, "x", "--demo"],
            ] {
                assert_eq!(demo(args), Err("Select slot 1, 2 or 3.".into()), "{args:?}");
            }
        }
        assert_eq!(
            demo(&["load", "0", "--json", "--demo"]),
            Err(r#"{"error":"Select slot 1, 2 or 3."}"#.into())
        );
    }

    #[test]
    fn the_skill_is_written_once() {
        let home = env::temp_dir().join(format!("venusctl-cli-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let home = home.to_string_lossy().into_owned();
        let file = format!("{home}/.agents/skills/venus/SKILL.md");
        let mut out = String::new();
        assert_eq!(skill(&home, false, &mut out), Ok(0));
        assert_eq!(out, format!("{file}\n"));
        let guide = fs::read_to_string(&file).unwrap();
        assert!(guide.starts_with(
            "---\nname: venus\ndescription: Control a Hollyland VenusLiv Air camera on Linux.\n---\n\
             Read `venus status --json` first. Use only requested controls. Preserve user presets.\n\n\
             ```\nVenus Control for Hollyland VenusLiv Air\n"
        ));
        assert!(guide.ends_with("Values apply on the camera.\n```\n"));
        assert_eq!(guide.len(), 1179);
        for json in [false, true] {
            let mut out = String::new();
            assert_eq!(
                skill(&home, json, &mut out),
                Err("A Venus skill already exists.".into())
            );
            assert_eq!(out, "");
        }
        fs::remove_file(&file).unwrap();
        let mut out = String::new();
        assert_eq!(skill(&home, true, &mut out), Ok(0));
        assert_eq!(out, "{\"installed\":true}\n");
        // A file where the folder belongs leaves nowhere to write to.
        fs::remove_dir_all(format!("{home}/.agents")).unwrap();
        fs::write(format!("{home}/.agents"), "").unwrap();
        let mut out = String::new();
        assert_eq!(
            skill(&home, false, &mut out),
            Err("Cannot create skill directory".into())
        );
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn home_is_named_as_the_original_named_it() {
        let named = |held: &[u8]| home(Some(OsString::from_vec(held.to_vec())));
        assert_eq!(home(None), "/");
        assert_eq!(named(b""), "/");
        assert_eq!(named(b"\xef\xbb\xbf"), "/");
        assert_eq!(named(b"/home/me/"), "/home/me");
        assert_eq!(named(b"\xef\xbb\xbf/home//me"), "/home/me");
        assert_eq!(named(b"/home/\xe2\x82/x/.."), "/home/\u{fffd}\u{fffd}");
        // What the original made of each of these when HOME held it.
        for (path, expected) in [
            ("/", "/"),
            ("//", "/"),
            ("/.", "/"),
            ("/a", "/a"),
            ("/a/", "/a"),
            ("/a//b", "/a/b"),
            ("//a//b//", "/a/b"),
            ("/./a", "/a"),
            ("/a/.", "/a"),
            ("/a/./b", "/a/b"),
            ("/a/b/..", "/a"),
            ("/a/b/../", "/a"),
            ("/a/..", "/"),
            ("/.a/..", "/"),
            ("/a/b/../../c/./d//", "/c/d"),
            ("/a/...", "/a/..."),
            ("/a/..b/.c", "/a/..b/.c"),
            ("a", "a"),
            ("a/", "a"),
            ("./a", "a"),
            ("a/.", "a"),
            ("a//b", "a/b"),
            ("a/./b", "a/b"),
            ("a/b/../c", "a/c"),
            ("a/b/../../c", "c"),
            ("x/../a", "a"),
            ("x/..//a", "a"),
            ("a b/../c", "c"),
            ("\u{e9}/../\u{fc}", "\u{fc}"),
            ("a/..b", "a/..b"),
            ("a/b..", "a/b.."),
            (".a", ".a"),
            ("...", "..."),
            (" ", " "),
            // Nothing is left, which names the folder the program runs in.
            (".", "."),
            ("./", "."),
            (".//", "."),
            ("a/..", "."),
            // Two dots with nothing above them stay, at the root as well.
            ("..", ".."),
            ("../", ".."),
            ("./..", ".."),
            ("../a", "../a"),
            ("../..", "../.."),
            ("../../a/..", "../.."),
            ("a/../..", ".."),
            ("a/../../b", "../b"),
            ("a/b/../../../c/..", ".."),
            ("/..", "/.."),
            ("/../..", "/../.."),
            ("/../a", "/../a"),
            ("/a/../..", "/.."),
            ("/a/../../b", "/../b"),
            ("/a/b/c/../../../..", "/.."),
            // Slashes which follow dots that were dropped or kept are not all
            // merged.
            ("/a/..//b", "//b"),
            ("/a//..//b", "//b"),
            ("/..//a", "/..//a"),
            ("..//a", "..//a"),
            ("..///a//b", "..//a/b"),
        ] {
            assert_eq!(clean(path), expected, "{path:?}");
        }
    }

    #[test]
    fn flags_are_taken_out_wherever_they_stand() {
        let mut args = vec!["--json", "status", "--json", "--demo", "--jsonx"];
        assert!(take(&mut args, "--json"));
        assert_eq!(args, ["status", "--demo", "--jsonx"]);
        assert!(!take(&mut args, "--json"));
        assert!(!take(&mut args, "--quick"));
        assert_eq!(args, ["status", "--demo", "--jsonx"]);
    }

    #[test]
    fn arguments_are_read_as_the_original_read_them() {
        let read = |raw: &[&[u8]]| {
            let raw: Vec<OsString> = raw
                .iter()
                .map(|arg| OsString::from_vec(arg.to_vec()))
                .collect();
            arguments(&raw)
        };
        assert_eq!(
            read(&[
                b"save",
                b"1",
                "N\u{e4}me \u{2713}".as_bytes(),
                b"",
                b"--demo"
            ]),
            ["save", "1", "N\u{e4}me \u{2713}", "", "--demo"]
        );
        // One replacement for every byte which is not UTF-8.
        assert_eq!(read(&[b"\xff\xfe"]), ["\u{fffd}\u{fffd}"]);
        assert_eq!(read(&[b"\xe2\x82"]), ["\u{fffd}\u{fffd}"]);
        assert_eq!(read(&[b"\xf0\x9f\x98"]), ["\u{fffd}\u{fffd}\u{fffd}"]);
        assert_eq!(read(&[b"De\xcc"]), ["De\u{fffd}"]);
        assert_eq!(
            read(&[b"\xef\xbb\xbfzoom", b"a\xef\xbb\xbfb", b"\xef\xbb\xbf"]),
            ["zoom", "a\u{feff}b", ""]
        );
        // Qt's debugger switch is gone before the command line is read.
        for raw in [
            &[&b"status"[..], b"-qmljsdebugger=port:1", b"--demo"][..],
            &[b"--qmljsdebugger=", b"status", b"--demo"],
            &[b"status", b"-qmljsdebugger", b"port:1", b"--demo"],
            &[b"status", b"--demo", b"--qmljsdebugger", b"x"],
            &[
                b"-qmljsdebugger",
                b"--qmljsdebugger=x",
                b"status",
                b"--demo",
            ],
        ] {
            assert_eq!(read(raw), ["status", "--demo"], "{raw:?}");
        }
        // Not as the last word, where no value follows it, and not misspelt.
        for raw in [
            &[&b"status"[..], b"-qmljsdebugger"][..],
            &[b"status", b"--qmljsdebugger"],
            &[b"---qmljsdebugger=x", b"status"],
            &[b"-qmljsdebuggers", b"status"],
            &[b"qmljsdebugger=x", b"-qmljsdebug"],
        ] {
            assert_eq!(read(raw).len(), raw.len(), "{raw:?}");
        }
    }

    #[test]
    fn text_is_lowered_one_character_at_a_time() {
        for (text, expected) in [
            ("Desk", "desk"),
            ("50HZ", "50hz"),
            ("  AUTO\t", "  auto\t"),
            ("N\u{c4}ME \u{2713}", "n\u{e4}me \u{2713}"),
            ("STRASSE \u{df} \u{130} I", "strasse \u{df} i\u{307} i"),
            ("\u{1f600}", "\u{1f600}"),
            ("\u{39f}\u{3a3}", "\u{3bf}\u{3c3}"),
            ("", ""),
        ] {
            assert_eq!(lower(text), expected, "{text:?}");
        }
    }

    #[test]
    fn whole_numbers_are_read_as_the_original_read_them() {
        for (text, expected) in [
            ("2", Some(2)),
            (" 2", Some(2)),
            ("2 ", Some(2)),
            ("\t2\n", Some(2)),
            ("\u{b}2\u{c}\r", Some(2)),
            ("+2", Some(2)),
            ("-2", Some(-2)),
            ("02", Some(2)),
            ("0002", Some(2)),
            ("010", Some(10)),
            ("-0", Some(0)),
            ("2147483647", Some(2147483647)),
            ("-2147483648", Some(-2147483648)),
            ("2147483648", None),
            ("-2147483649", None),
            ("4294967297", None),
            ("9999999999999999999", None),
            ("99999999999999999999999999", None),
            ("2.0", None),
            ("2.", None),
            ("1e1", None),
            ("0x10", None),
            ("0b11", None),
            ("", None),
            (" ", None),
            ("+", None),
            ("-", None),
            ("+-2", None),
            ("- 2", None),
            ("abc", None),
            ("2a", None),
            ("1,000", None),
            ("1 0", None),
            ("1_0", None),
            ("\u{662}", None),
            ("\u{ff12}", None),
            ("2\u{a0}", None),
            ("\u{3000}2", None),
            ("\u{2212}2", None),
        ] {
            assert_eq!(whole(text), expected, "{text:?}");
        }
    }

    #[test]
    fn numbers_are_read_as_the_original_read_them() {
        let bits = |text: &str| real(text).map(f64::to_bits);
        for (text, expected) in [
            ("2", Some(2.0)),
            (" 2", Some(2.0)),
            ("2 ", Some(2.0)),
            ("\t2\n", Some(2.0)),
            ("2\u{a0}", Some(2.0)),
            ("\u{3000}2", Some(2.0)),
            ("+2", Some(2.0)),
            ("-2", Some(-2.0)),
            ("2.", Some(2.0)),
            (".5", Some(0.5)),
            ("+.5", Some(0.5)),
            ("-.5e-1", Some(-0.05)),
            ("1.e0", Some(1.0)),
            ("1e3", Some(1000.0)),
            ("1E3", Some(1000.0)),
            ("1e+2", Some(100.0)),
            ("010", Some(10.0)),
            ("00002", Some(2.0)),
            ("0.1", Some(0.1)),
            ("-0", Some(-0.0)),
            ("-0.0", Some(-0.0)),
            ("0e-400", Some(0.0)),
            ("0.000e999", Some(0.0)),
            ("1e308", Some(1e308)),
            ("1.7976931348623157e308", Some(f64::MAX)),
            ("1e-310", Some(1e-310)),
            ("4.9e-324", Some(5e-324)),
            ("2.5e-324", Some(5e-324)),
            ("2.2250738585072014e-308", Some(f64::MIN_POSITIVE)),
            ("0.30000000000000004", Some(0.30000000000000004)),
            ("9007199254740993", Some(9007199254740992.0)),
            // Too small to be anything but zero, or too large to be a number.
            ("2e-324", None),
            ("1e-400", None),
            ("-1e-400", None),
            ("0.0001e-320", None),
            ("1e309", None),
            ("1.8e308", None),
            ("1.7976931348623159e308", None),
            ("1e400", None),
            // Never a number here, though some are one elsewhere.
            ("nan", None),
            ("NaN", None),
            ("-nan", None),
            ("inf", None),
            ("+inf", None),
            ("-inf", None),
            ("Inf", None),
            ("infinity", None),
            ("--2", None),
            ("+-2", None),
            (".", None),
            ("+", None),
            ("e5", None),
            (".e1", None),
            ("1e", None),
            ("1e+", None),
            ("1e 2", None),
            ("1e2.5", None),
            ("1.2.3", None),
            ("0x10", None),
            ("0b1", None),
            ("1,5", None),
            ("1_000", None),
            ("1 000", None),
            ("", None),
            (" ", None),
            ("2d", None),
            ("2f", None),
            ("2L", None),
            ("abc", None),
            ("auto", None),
            ("on", None),
            ("\u{662}", None),
            ("\u{ff12}", None),
            ("\u{2212}2", None),
            ("\u{200b}2", None),
            ("\u{feff}2", None),
        ] {
            assert_eq!(bits(text), expected.map(f64::to_bits), "{text:?}");
        }
    }

    #[test]
    fn values_are_shown_as_the_table_shows_them() {
        for (raw, expected) in [
            (json!({"cur": 1}), "1"),
            (json!({"cur": 1.5, "isAuto": 2}), "1.5"),
            (json!({"cur": 5200, "isAuto": 1}), "5200"),
            (json!({"cur": 5200, "isAuto": 0}), "auto (5200)"),
            (json!({"cur": 0.16666666666666663}), "0.166667"),
            (json!({"cur": 1234567}), "1.23457e+06"),
            (json!({"cur": 1e-7}), "1e-07"),
            (json!({"cur": 0.0001}), "0.0001"),
            (json!({"cur": -0.00001234}), "-1.234e-05"),
            (json!({"cur": 5e-324}), "4.94066e-324"),
            (json!({"cur": "text"}), "0"),
            (json!({"cur": 2, "list": []}), "2"),
            (
                json!({"cur": 1, "list": ["OFF", "50HZ"], "isAuto": 2}),
                "50HZ",
            ),
            (
                json!({"cur": 3, "list": ["a", "b", "c", "1/60"], "isAuto": 0}),
                "auto (1/60)",
            ),
            // A place the list does not have, or one which is no whole number.
            (json!({"cur": 2, "list": ["a", "b"]}), ""),
            (json!({"cur": -1, "list": ["a", "b"]}), ""),
            (json!({"cur": 1.5, "list": ["a", "b"]}), "a"),
            (json!({"cur": 0, "list": [7, "b"], "isAuto": 0}), "auto ()"),
        ] {
            assert_eq!(shown(&raw), expected, "{raw}");
        }
    }
}
