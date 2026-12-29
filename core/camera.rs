//! Reads and changes camera settings, confirming every change by readback.

use crate::{
    controls::{self, equal, object, put, touch},
    device::{self, Device},
    firmware,
    hid::Hid,
    i18n::tr,
    json::{self, Q},
    protocol::{self, Decoder},
};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Read,
    sync::LazyLock,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub state: Value,
    pub error: String,
    pub uncertain: bool,
}

fn outcome(state: Value, error: String) -> Outcome {
    Outcome {
        state,
        error,
        uncertain: false,
    }
}

// The write may or may not have reached the camera.
fn unverified(error: String) -> Outcome {
    Outcome {
        state: json::object(),
        error,
        uncertain: true,
    }
}

/// The reports to and from the camera, or a stand-in for them in tests.
trait Channel {
    fn send(&mut self, report: &[u8]) -> bool;
    fn receive(&mut self, timeout_ms: i32) -> Vec<u8>;
    fn error(&self) -> String;
}

impl Channel for Hid {
    fn send(&mut self, report: &[u8]) -> bool {
        Hid::send(self, report)
    }
    fn receive(&mut self, timeout_ms: i32) -> Vec<u8> {
        Hid::receive(self, timeout_ms)
    }
    fn error(&self) -> String {
        self.error.clone()
    }
}

// From 1 to 999 999 999, scaled as QRandomGenerator::bounded does.
fn random_id() -> i32 {
    let mut bytes = [0u8; 4];
    // SAFETY: the buffer is valid for the four bytes requested. A failed
    // call leaves it zeroed, which still gives a usable number.
    unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    ((u64::from(u32::from_ne_bytes(bytes)) * 999_999_999) >> 32) as i32 + 1
}

fn send(channel: &mut impl Channel, kind: i32, id: i32, objects: &[Value]) -> Result<(), String> {
    let reports = protocol::encode(kind, id, objects, random_id() as u32);
    if reports.is_empty() {
        return Err(tr("Invalid camera request"));
    }
    for report in &reports {
        if !channel.send(report) {
            return Err(channel.error());
        }
    }
    Ok(())
}

fn query(channel: &mut impl Channel, request: &[Value]) -> Result<Vec<Value>, String> {
    let id = random_id();
    send(channel, protocol::GET, id, request)?;
    let mut decoder = Decoder::new(id);
    let deadline = Instant::now() + Duration::from_millis(1800);
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        let report = channel.receive(left.as_nanos().div_ceil(1_000_000).max(1) as i32);
        if !channel.error().is_empty() {
            return Err(channel.error());
        }
        let data = decoder.feed(&report);
        if !data.is_empty() {
            return Ok(data);
        }
    }
    Err(tr(
        "Camera timed out. Check the USB connection and refresh.",
    ))
}

fn read(channel: &mut impl Channel, keys: &[&str]) -> Result<Value, String> {
    let request: Vec<Value> = keys
        .iter()
        .map(|key| json!({"cmd": controls::id(key).unwrap_or(0)}))
        .collect();
    let settings = controls::subset(&controls::unpack(&query(channel, &request)?), keys);
    if settings.entries().next().is_none() {
        return Err(tr("No compatible controls in camera response."));
    }
    Ok(settings)
}

// The features the device page can report as missing.
fn feature(cmd: i32) -> Option<String> {
    Some(match cmd {
        20 => tr("Mount orientation"),
        561 => tr("Face auto exposure"),
        562 => tr("Focus mode"),
        568 | 581 => tr("HDR"),
        575 => tr("In-camera gain"),
        576 => tr("Reverb"),
        583 => tr("Audio source"),
        586 => tr("Auto framing"),
        587 => tr("Gestures"),
        588 => tr("Pan and tilt"),
        589 => tr("Skin saturation"),
        _ => return None,
    })
}

pub fn describe(data: &[Value]) -> Value {
    // Device info can also contain Wi-Fi credentials and a serial number.
    // Only release the validated firmware string, fixed labels and profile
    // names. No raw device-info object reaches any UI, file, CLI or preset.
    static LABEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\p{L}\p{N} ._-]{1,40}$").unwrap());
    let mut result = json::object();
    let mut unavailable: Vec<String> = Vec::new();
    let mut profiles: Vec<Value> = Vec::new();
    let mut supported: Vec<String> = Vec::new();
    for row in data {
        let cmd = row["cmd"].int(-1);
        if cmd == 17 && row["enable"].int(0) == 1 {
            let version = row["swVer"].text();
            if firmware::valid_version(version) {
                json::set(&mut result, "firmware", Value::from(version));
            }
        } else if (cmd == 584 || cmd == 590) && row["enable"].int(0) == 1 {
            for profile in row["templateList"].items() {
                let label = profile["name"].text().trim();
                if profiles.len() < 12
                    && LABEL.is_match(label)
                    && !profiles.iter().any(|known| known.text() == label)
                {
                    profiles.push(Value::from(label));
                }
            }
        } else if let Some(name) = feature(cmd) {
            let enable = row["enable"].int(-1);
            let cur = row["cur"].int(-1);
            let toggle = cmd == 561 || cmd == 568 || cmd == 576;
            if enable == 0 || enable == 98 || (toggle && cur == 2) {
                if !unavailable.contains(&name) {
                    unavailable.push(name);
                }
            } else if enable == 1 || (toggle && (cur == 0 || cur == 1)) {
                supported.push(name);
            }
        }
    }
    // Some firmware has both an HDR switch and an HDR mode list.
    unavailable.retain(|name| !supported.contains(name));
    json::set(&mut result, "unavailable", json!(unavailable));
    json::set(&mut result, "profiles", Value::Array(profiles));
    result
}

// The whole number in a line of text, or 0, as `QByteArray::toInt` reads
// one: the blanks around it and whatever follows a NUL do not count.
fn number(bytes: &[u8]) -> i32 {
    let line = device::trimmed(bytes);
    let digits = device::trimmed(line.split(|&byte| byte == 0).next().unwrap_or_default());
    std::str::from_utf8(digits)
        .ok()
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(0)
}

pub fn details(device: &Device) -> Value {
    let mut channel = Hid::new();
    let mut info = json::object();
    let mut error = String::new();
    if channel.open(device) {
        let request: Vec<Value> = [
            17, 20, 561, 562, 568, 575, 576, 581, 583, 586, 587, 588, 589, 584, 590,
        ]
        .iter()
        .map(|cmd| json!({"cmd": cmd}))
        .collect();
        info = describe(&query(&mut channel, &request).unwrap_or_else(|failure| {
            error = failure;
            Vec::new()
        }));
    } else {
        error = channel.error.clone();
    }
    if !error.is_empty() {
        json::set(&mut info, "error", Value::from(error));
    }
    let node = device.video.rsplit('/').next().unwrap_or_default();
    if let Ok(speed) = File::open(format!("/sys/class/video4linux/{node}/device/../speed")) {
        let mut bytes = Vec::new();
        let _ = speed.take(12).read_to_end(&mut bytes);
        let mbps = number(&bytes);
        if mbps > 0 && mbps <= 100000 {
            json::set(&mut info, "mbps", Value::from(mbps));
        }
    }
    info
}

pub fn demo_details() -> Value {
    json!({
        "firmware": "3.2.8.05",
        "mbps": 5000,
        "profiles": ["Cool"],
        "unavailable": [tr("HDR"), tr("Auto framing"), tr("Gestures"), tr("Pan and tilt")],
    })
}

pub fn zoom_info(device: &Device) -> Outcome {
    let mut channel = Hid::new();
    if !channel.open(device) {
        return outcome(json::object(), channel.error.clone());
    }
    match read(&mut channel, &["zoom"]) {
        Ok(zoom) => outcome(zoom, String::new()),
        Err(error) => outcome(json::object(), error),
    }
}

pub fn run(device: &Device, state: &Value, patch: &Value) -> Outcome {
    let mut channel = Hid::new();
    if !channel.open(device) {
        return outcome(json::object(), channel.error.clone());
    }
    if patch.entries().next().is_none() {
        let keys: Vec<&str> = controls::IDS.iter().map(|(key, _)| *key).collect();
        return match read(&mut channel, &keys) {
            Ok(fresh) => outcome(fresh, String::new()),
            Err(error) => outcome(json::object(), error),
        };
    }
    apply(&mut channel, state, object(patch))
}

fn apply(channel: &mut impl Channel, state: &Value, mut patch: Value) -> Outcome {
    // The same shutter index means different speeds at 50 Hz, 60 Hz and Off.
    // The camera rebuilds this list and may reset shutter mode on a frequency change.
    let current = controls::snapshot(state);
    let several = patch.entries().count() > 1;
    if several && patch.has("flicker") && !equal(patch.get("flicker"), current.get("flicker")) {
        let mut preflight = patch.clone();
        if preflight.has("shutter") {
            let speed = json::take(&mut preflight, "shutter");
            if speed.keys() != current["shutter"].keys()
                || speed["cur"].int(-1) < 0
                || speed["cur"].int(0) >= 512
                || speed["isAuto"].int(-1) < 0
                || speed["isAuto"].int(0) > 1
            {
                return outcome(object(state), tr("Invalid preset file."));
            }
        }
        if let Err(error) = controls::commands(state, &preflight) {
            return outcome(object(state), error);
        }
        let flicker = json::take(&mut patch, "flicker");
        let first = apply(channel, state, json!({"flicker": flicker}));
        if !first.error.is_empty() {
            return first;
        }
        return apply(channel, &first.state, patch);
    }
    // Exposure compensation becomes writable only after automatic ISO or
    // shutter is enabled. Tracking likewise has to stop before manual focus.
    for dependent in ["ev", "spot"] {
        if several && patch.has(dependent) && !equal(patch.get(dependent), current.get(dependent)) {
            if let Err(error) = controls::commands(state, &patch) {
                return outcome(object(state), error);
            }
            let target = json::take(&mut patch, dependent);
            let first = apply(channel, state, patch);
            if !first.error.is_empty() {
                return first;
            }
            return apply(channel, &first.state, json!({(dependent): target}));
        }
    }
    let commands = match controls::commands(state, &patch) {
        Ok(commands) => commands,
        Err(error) => return outcome(object(state), error),
    };
    if !commands.is_empty()
        && let Err(error) = send(channel, protocol::SET, random_id(), &commands)
    {
        return unverified(error);
    }

    // SET has no acknowledgement. Read the changed settings and linked controls
    // back from the camera. Retry the read once if the image processor is busy.
    let keys = controls::affected(&patch);
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut updated = object(state);
    let mut rejected = Vec::new();
    for delay in [45, 160] {
        thread::sleep(Duration::from_millis(delay));
        let fresh = match read(channel, &keys) {
            Ok(fresh) => fresh,
            Err(error) => return unverified(error),
        };
        for key in &keys {
            put(&mut updated, key, fresh.get(*key));
        }
        rejected = controls::mismatches(&updated, &patch);
        if rejected.is_empty() {
            return outcome(updated, String::new());
        }
    }
    outcome(
        updated,
        tr("Camera did not confirm %1. Showing camera values.").replace("%1", &rejected.join(", ")),
    )
}

pub fn demo(state: &Value, patch: &Value) -> Outcome {
    if patch.entries().next().is_none() {
        if state.entries().next().is_some() {
            return outcome(state.clone(), String::new());
        }
        let sample = json::parse(include_bytes!("example.json")).unwrap_or_default();
        return outcome(controls::unpack(sample.items()), String::new());
    }
    let commands = match controls::commands(state, patch) {
        Ok(commands) => commands,
        Err(error) => return outcome(object(state), error),
    };
    let mut updated = object(state);
    for mut cmd in commands {
        let key = controls::name(touch(&mut cmd, "cmd").int(0)).unwrap_or_default();
        let mut raw = object(&state[key]);
        for (field, value) in cmd.entries() {
            json::set(&mut raw, field, value.clone());
        }
        json::set(&mut updated, key, raw.clone());
        if key == "zoom" {
            let mut crop = object(&state["crop"]);
            let cur = raw["cur"].double(0.0);
            json::set(&mut crop, "digitalZoom", raw["cur"].clone());
            for (size, base) in [("cw", "baseWidth"), ("ch", "baseHeight")] {
                let base = f64::from(touch(&mut crop, base).int(0));
                json::set(&mut crop, size, Value::from((base / cur) as i32));
            }
            json::set(&mut updated, "crop", crop);
        } else if key == "crop" {
            let mut zoom = object(&state["zoom"]);
            json::set(&mut zoom, "cur", raw["digitalZoom"].clone());
            json::set(&mut updated, "zoom", zoom);
        }
    }
    outcome(updated, String::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn parsed(text: &str) -> Value {
        json::parse(text.as_bytes()).unwrap_or_default()
    }

    fn sample() -> Value {
        demo(&json::object(), &json::object()).state
    }

    fn update(state: &Value, key: &str, number: f64, mode: i32) -> Outcome {
        demo(state, &controls::change(state, key, number, mode))
    }

    fn refused(key: &str) -> String {
        format!("Invalid or unavailable camera control ({key})")
    }

    #[test]
    fn checks_camera_limits() {
        let mut state = sample();
        assert_eq!(state.keys().len(), 15);
        assert_eq!(update(&state, "zoom", 4.1, -1).error, refused("zoom"));
        assert_eq!(update(&state, "iso", -1.0, -1).error, refused("iso"));
        assert_eq!(update(&state, "shutter", 2.5, -1).error, refused("shutter"));
        assert_eq!(update(&state, "wb", 9000.0, -1).error, refused("wb"));
        assert_eq!(update(&state, "zoom", 2.0, 0).error, refused("zoom"));
        assert_eq!(update(&state, "unknown", 0.0, -1).error, refused("unknown"));
        assert_eq!(
            update(&state, "zoom", 2.0, -1).state["crop"]["cw"],
            json!(1920)
        );
        assert_eq!(
            update(&state, "wb", 5200.0, 0).state["wb"]["isAuto"],
            json!(0)
        );
        let patch = controls::tone(&state, 2, "phase", 45);
        let color = demo(&state, &patch);
        assert_eq!(color.state["tone"]["list"][2]["phase"], json!(45));
        let dull = controls::tone(&state, 2, "phase", -122);
        assert_eq!(demo(&state, &dull).error, refused("tone"));
        let pos = controls::position(&state, "spot", 0.0, 0.5);
        assert_eq!(
            demo(&state, &pos).error,
            "Turn off face tracking to place the focus point."
        );
        state = update(&state, "face", 0.0, -1).state;
        assert_eq!(demo(&state, &pos).state["spot"]["centerX"], json!(269));
        state = update(&state, "zoom", 2.0, -1).state;
        let pan = controls::position(&state, "crop", 0.99, 0.0);
        assert_eq!(demo(&state, &pan).state["crop"]["cx"], json!(2880));
        let forged = json!({"cmd": 1, "cur": 1});
        assert_eq!(
            demo(&state, &json!({"zoom": forged})).error,
            refused("zoom")
        );
        assert!(controls::unpack(&[forged]).keys().is_empty());
    }

    #[test]
    fn demo_camera_takes_edits() {
        let mut state = sample();
        assert_eq!(demo(&state, &json::object()).state, state);
        for zoom in 1..=4 {
            let step = update(&state, "zoom", f64::from(zoom), -1);
            assert_eq!((step.error.as_str(), step.uncertain), ("", false));
            state = step.state;
        }
        assert_eq!(state["zoom"]["cur"], json!(4));
        assert_eq!(
            json::compact(&state["crop"]),
            r#"{"baseHeight":2160,"baseWidth":3840,"ch":540,"cmd":585,"cw":960,"cx":1920,"cy":1080,"digitalZoom":4,"enable":1}"#
        );
        let beyond = update(&state, "zoom", 8.0, -1);
        assert_eq!((beyond.error, beyond.uncertain), (refused("zoom"), false));
        assert_eq!(beyond.state, state);

        // Zoom and framing move together, whichever one is set.
        let state = sample();
        let odd = update(&state, "zoom", 3.7, -1).state;
        assert_eq!(
            (&odd["crop"]["cw"], &odd["crop"]["ch"]),
            (&json!(1037), &json!(583))
        );
        assert_eq!(odd["crop"]["digitalZoom"], json!(3.7));
        let frame =
            parsed(r#"{"crop":{"ch":1270,"cw":2258,"cx":1920,"cy":1080,"digitalZoom":1.7}}"#);
        let framed = demo(&state, &frame).state;
        assert_eq!(framed["zoom"]["cur"], json!(1.7));
        assert_eq!(framed["crop"]["cw"], json!(2258));
        let both = parsed(
            r#"{"lock":{"cur":1,"isAuto":2},"zoom":{"cur":2,"isAuto":2},"aperture":{"cur":3,"isAuto":2}}"#,
        );
        let several = demo(&state, &both).state;
        assert_eq!(
            (
                &several["lock"]["cur"],
                &several["zoom"]["cur"],
                &several["aperture"]["cur"]
            ),
            (&json!(1), &json!(2), &json!(3))
        );
        assert_eq!(several["crop"]["cw"], json!(1920));

        // A camera without framing gets an empty frame, as it always did.
        let mut bare = update(&state, "zoom", 2.0, -1).state;
        json::take(&mut bare, "crop");
        let invented = update(&bare, "zoom", 3.0, -1).state;
        assert_eq!(
            json::compact(&invented["crop"]),
            r#"{"baseHeight":null,"baseWidth":null,"ch":0,"cw":0,"digitalZoom":3}"#
        );
        assert_eq!(
            demo(&json!({}), &controls::change(&state, "zoom", 2.0, -1)).error,
            refused("zoom")
        );
    }

    // The link speed is a number in a line of text, read as Qt read it.
    #[test]
    fn speeds_read_as_the_original_did() {
        for (line, speed) in [
            (&b"5000\n"[..], 5000),
            (b"480", 480),
            (b" 5000 ", 5000),
            (b"5000\r\n", 5000),
            (b"\x0b12\x0c", 12),
            (b"+480", 480),
            (b"0480", 480),
            (b"000000000012", 12),
            (b"-1", -1),
            (b"100001", 100_001),
            (b"2147483647", i32::MAX),
            (b"-2147483648", i32::MIN),
            (b"2147483648", 0),
            (b"-2147483649", 0),
            (b"99999999999", 0),
            (b"", 0),
            (b"   ", 0),
            (b"+", 0),
            (b"- 1", 0),
            (b"++1", 0),
            (b"1.5", 0),
            (b"1e3", 0),
            (b"0x10", 0),
            (b"1 000", 0),
            (b"5,000", 0),
            (b"12\n34", 0),
            (b"5000Mbps", 0),
            (b"12\xc2\xa0", 0),
            (b"\xef\xbc\x91", 0),
            // A NUL ends the number and hides the rest.
            (b"480\0", 480),
            (b"480\0junk", 480),
            (b"480 \0x", 480),
            (b"480\t\n\0", 480),
            (b"-12\0", -12),
            (b"48\x000", 48),
            (b"480\0\xff", 480),
            (b"\x00480", 0),
            (b" \x00480", 0),
            (b"-\0", 0),
            (b"4 8\0", 0),
            (b"480 x\0", 0),
        ] {
            assert_eq!(number(line), speed, "{line:?}");
        }
    }

    #[test]
    fn device_info_is_filtered() {
        let summary = describe(
            parsed(
                r#"[{"cmd":17,"enable":1,"swVer":"3.2.8.05","apPwd":"private","sn":"private","apSsid":"private"},
                    {"cmd":561,"cur":2},{"cmd":568,"cur":2},{"cmd":581,"enable":1},
                    {"cmd":590,"enable":1,"templateList":[{"name":"Cool","extra":"private"},{"name":"<img src=private>"}]}]"#,
            )
            .items(),
        );
        assert_eq!(summary["firmware"].text(), "3.2.8.05");
        assert_eq!(summary["unavailable"], json!(["Face auto exposure"]));
        assert_eq!(summary["profiles"], json!(["Cool"]));
        assert!(!json::indented(&summary).contains("private"));
        assert!(!describe(&[json!({"cmd": 17, "enable": 1, "swVer": "private"})]).has("firmware"));
    }

    #[test]
    fn describe_names_what_is_missing() {
        let described = |text: &str| json::compact(&describe(parsed(text).items()));
        let rows = |cmds: &[i32], fields: &str| {
            let rows: Vec<String> = cmds
                .iter()
                .map(|cmd| format!(r#"{{"cmd":{cmd}{fields}}}"#))
                .collect();
            format!("[{}]", rows.join(","))
        };
        let named = [20, 561, 562, 568, 575, 576, 581, 583, 586, 587, 588, 589];
        let all = r#"{"profiles":[],"unavailable":["Mount orientation","Face auto exposure","Focus mode","HDR","In-camera gain","Reverb","Audio source","Auto framing","Gestures","Pan and tilt","Skin saturation"]}"#;
        let none = r#"{"profiles":[],"unavailable":[]}"#;
        assert_eq!(described("[]"), none);
        assert_eq!(described(&rows(&named, r#","enable":0"#)), all);
        assert_eq!(described(&rows(&named, r#","enable":98"#)), all);
        for fields in [r#","enable":1"#, r#","enable":2"#, ""] {
            assert_eq!(described(&rows(&named, fields)), none, "{fields}");
        }
        // Three switches also say so through their value.
        let switches = r#"{"profiles":[],"unavailable":["Face auto exposure","HDR","Reverb"]}"#;
        assert_eq!(described(&rows(&named, r#","cur":2"#)), switches);
        assert_eq!(
            described(&rows(&[561, 568, 576], r#","cur":2,"enable":1"#)),
            switches
        );
        for fields in [r#","cur":0"#, r#","cur":1"#, r#","cur":3"#] {
            assert_eq!(described(&rows(&[561, 568, 576], fields)), none, "{fields}");
        }
        assert_eq!(
            described(r#"[{"cmd":568,"cur":2},{"cmd":581,"enable":1}]"#),
            none
        );
        assert_eq!(
            described(r#"[{"cmd":568,"enable":0},{"cmd":581,"enable":98}]"#),
            r#"{"profiles":[],"unavailable":["HDR"]}"#
        );
        assert_eq!(
            described(
                r#"[{"cmd":586,"enable":0},{"cmd":586,"enable":0},{"cmd":587,"enable":0},{"cmd":586,"enable":1}]"#
            ),
            r#"{"profiles":[],"unavailable":["Gestures"]}"#
        );
        assert_eq!(
            described(
                r#"[1,"x",null,[17],{"cmd":"17","enable":1,"swVer":"1.2.3"},{"enable":0},{"cmd":586.0,"enable":0.0}]"#
            ),
            r#"{"profiles":[],"unavailable":["Auto framing"]}"#
        );

        let firmware = |version: &str| {
            describe(&[json!({"cmd": 17, "enable": 1, "swVer": version})])["firmware"].clone()
        };
        assert_eq!(firmware("1.2.3.4.5.6"), json!("1.2.3.4.5.6"));
        for version in [
            "3",
            "1.2.3.4.5.6.7",
            "V3.2.8.05",
            "3.2.8.05\n",
            "1234567.1",
            "",
        ] {
            assert_eq!(firmware(version), Value::Null, "{version:?}");
        }
        assert_eq!(
            described(
                r#"[{"cmd":17,"enable":1,"swVer":"1.0.0"},{"cmd":17,"enable":1,"swVer":3.2},{"cmd":17,"enable":2,"swVer":"9.9"},{"cmd":17,"enable":1,"swVer":"2.0.0"}]"#
            ),
            r#"{"firmware":"2.0.0","profiles":[],"unavailable":[]}"#
        );

        let profiles = |list: Value| {
            describe(&[json!({"cmd": 590, "enable": 1, "templateList": list})])["profiles"].clone()
        };
        assert_eq!(
            profiles(
                json!([{"name": "  Warm  "}, {"name": "Warm"}, {"name": "\tCool\n"}, {"name": " Two  words "}, {"name": "cool"}])
            ),
            json!(["Warm", "Cool", "Two  words", "cool"])
        );
        assert_eq!(
            profiles(json!([
                {"name": "<img src=x>"}, {"name": ""}, {"name": "   "}, {"name": "a/b"}, {"name": "semi;colon"},
                {"name": "new\nline"}, {"name": "ok_1.2-3 x"}, {"name": "ünïcödé Ж 日本 ٣"}, {"name": "emoji 😀"},
                {"name": "a".repeat(40)}, {"name": "b".repeat(41)}, {"name": 5}, {"title": "x"}, "Cool"
            ])),
            json!(["ok_1.2-3 x", "ünïcödé Ж 日本 ٣", "a".repeat(40)])
        );
        let many: Vec<Value> = (1..=15)
            .map(|at| json!({"name": format!("Profile {at}")}))
            .collect();
        assert_eq!(profiles(json!(many)).items().len(), 12);
        assert_eq!(profiles(json!({"name": "Cool"})), json!([]));
        assert_eq!(
            described(
                r#"[{"cmd":584,"enable":1,"templateList":[{"name":"Warm"},{"name":"Cool"}]},{"cmd":590,"enable":1,"templateList":[{"name":"Cool"},{"name":"Film"}]},{"cmd":590,"templateList":[{"name":"Off"}]}]"#
            ),
            r#"{"profiles":["Warm","Cool","Film"],"unavailable":[]}"#
        );
        assert_eq!(
            json::compact(&demo_details()),
            r#"{"firmware":"3.2.8.05","mbps":5000,"profiles":["Cool"],"unavailable":["HDR","Auto framing","Gestures","Pan and tilt"]}"#
        );
    }

    /// The camera's end of the channel. It answers reads from its settings
    /// and takes each written command the way `obey` says.
    struct Fake {
        settings: Value,
        obey: fn(&mut Value, &Value),
        // Reads which still see the settings from before the last write.
        lag: usize,
        stale: usize,
        before: Value,
        silent: bool,
        cut: bool,
        unplugged: bool,
        padding: usize,
        incoming: Vec<u8>,
        outgoing: VecDeque<Vec<u8>>,
        seen: Vec<String>,
        waits: Vec<i32>,
        error: String,
    }

    fn accept(settings: &mut Value, command: &Value) {
        let key = controls::name(command["cmd"].int(0)).unwrap_or_default();
        let mut raw = settings[key].clone();
        for (field, value) in command.entries() {
            json::set(&mut raw, field, value.clone());
        }
        json::set(settings, key, raw);
    }

    fn ignore(_: &mut Value, _: &Value) {}

    // Exposure compensation works once ISO or shutter is automatic.
    fn linked(settings: &mut Value, command: &Value) {
        accept(settings, command);
        if command["isAuto"].int(-1) == 0 {
            let mut ev = settings["ev"].clone();
            json::set(&mut ev, "enable", json!(1));
            json::set(settings, "ev", ev);
        }
    }

    impl Fake {
        fn new(settings: &Value) -> Self {
            Self {
                settings: settings.clone(),
                obey: accept,
                lag: 0,
                stale: 0,
                before: Value::Null,
                silent: false,
                cut: false,
                unplugged: false,
                padding: 0,
                incoming: Vec::new(),
                outgoing: VecDeque::new(),
                seen: Vec::new(),
                waits: Vec::new(),
                error: String::new(),
            }
        }

        fn handle(&mut self, request: &Value) {
            let id = request["id"].int(0);
            assert!((1..=999_999_999).contains(&id), "request id {id}");
            let data = request["data"].items();
            let listed = json::compact(&Value::Array(data.to_vec()));
            if request["type"].int(-1) == protocol::SET {
                self.seen.push(format!("set {listed}"));
                self.before = self.settings.clone();
                self.stale = self.lag;
                for command in data {
                    (self.obey)(&mut self.settings, command);
                }
                return;
            }
            assert_eq!(request["type"].int(-1), protocol::GET);
            self.seen.push(format!("get {listed}"));
            if self.silent {
                return;
            }
            let settings = if self.stale > 0 {
                self.stale -= 1;
                &self.before
            } else {
                &self.settings
            };
            let mut rows = Vec::new();
            for row in data {
                assert_eq!(row.keys(), ["cmd"]);
                let key = controls::name(row["cmd"].int(0)).unwrap_or_default();
                if let Some(raw) = settings.get(key) {
                    let mut raw = raw.clone();
                    if self.padding > 0 {
                        json::set(&mut raw, "note", json!("x".repeat(self.padding)));
                    }
                    rows.push(raw);
                }
            }
            // The camera may report something of its own first, and frames its
            // answer with a token of its own.
            self.outgoing
                .extend(protocol::encode(3, 0, &[json!({"cmd": 900})], 7));
            self.outgoing
                .extend(protocol::encode(protocol::REPLY, id, &rows, 0xcafe));
        }
    }

    impl Channel for Fake {
        fn send(&mut self, report: &[u8]) -> bool {
            if self.cut {
                self.error = "USB write failed. Check the camera connection.".into();
                return false;
            }
            assert_eq!((report.len(), report[0]), (protocol::REPORT_SIZE, 5));
            let token = u32::from_le_bytes([report[1], report[2], report[3], report[4]]);
            assert!((1..=999_999_999).contains(&token), "token {token}");
            self.incoming
                .extend_from_slice(&report[protocol::HEADER_SIZE..]);
            if report[5] == 1 {
                let end = self.incoming.iter().position(|byte| *byte == 0);
                let request = json::parse(&self.incoming[..end.unwrap_or(self.incoming.len())]);
                self.incoming.clear();
                self.handle(&request.unwrap_or_default());
            }
            true
        }

        fn receive(&mut self, timeout_ms: i32) -> Vec<u8> {
            self.waits.push(timeout_ms);
            if let Some(report) = self.outgoing.pop_front() {
                return report;
            }
            if self.unplugged {
                self.error = "Camera disconnected".into();
            } else {
                thread::sleep(Duration::from_millis(timeout_ms as u64));
            }
            Vec::new()
        }

        fn error(&self) -> String {
            self.error.clone()
        }
    }

    const ZOOM: &str = r#"set [{"cmd":566,"cur":2,"isAuto":2}]"#;
    const READ: &str = r#"get [{"cmd":566},{"cmd":585}]"#;
    const UNCONFIRMED: &str = "Camera did not confirm zoom. Showing camera values.";

    fn zoom(camera: &mut Fake, state: &Value) -> (Outcome, Duration) {
        let started = Instant::now();
        let result = apply(camera, state, controls::change(state, "zoom", 2.0, -1));
        (result, started.elapsed())
    }

    #[test]
    fn a_write_is_confirmed_by_reading_back() {
        let state = sample();
        let mut camera = Fake::new(&state);
        let (result, took) = zoom(&mut camera, &state);
        assert_eq!((result.error.as_str(), result.uncertain), ("", false));
        let mut expected = state.clone();
        expected["zoom"]["cur"] = json!(2);
        assert_eq!(result.state, expected);
        assert_eq!(camera.seen, [ZOOM, READ]);
        assert!(took >= Duration::from_millis(45));
        assert!(
            (1700..=1800).contains(&camera.waits[0]),
            "{:?}",
            camera.waits
        );

        // What already has its value is not written, but is still read.
        let mut camera = Fake::new(&result.state);
        let again = zoom(&mut camera, &result.state).0;
        assert_eq!((again.error.as_str(), &again.state), ("", &result.state));
        assert_eq!(camera.seen, [READ]);
        // So a camera which has moved on since shows its own value.
        let mut camera = Fake::new(&state);
        let behind = zoom(&mut camera, &result.state).0;
        assert_eq!(
            (behind.error.as_str(), &behind.state),
            (UNCONFIRMED, &state)
        );
        assert_eq!(camera.seen, [READ, READ]);
    }

    #[test]
    fn a_busy_camera_gets_a_second_read() {
        let state = sample();
        let mut camera = Fake::new(&state);
        camera.lag = 1;
        let (result, took) = zoom(&mut camera, &state);
        assert_eq!((result.error.as_str(), result.uncertain), ("", false));
        assert_eq!(result.state["zoom"]["cur"], json!(2));
        assert_eq!(camera.seen, [ZOOM, READ, READ]);
        assert!(took >= Duration::from_millis(45 + 160));
    }

    #[test]
    fn a_rejected_value_shows_what_the_camera_has() {
        let state = sample();
        let mut camera = Fake::new(&state);
        camera.obey = ignore;
        let (result, took) = zoom(&mut camera, &state);
        assert_eq!(
            (result.error.as_str(), result.uncertain),
            (UNCONFIRMED, false)
        );
        assert_eq!(result.state, state);
        assert_eq!(camera.seen, [ZOOM, READ, READ]);
        assert!(took >= Duration::from_millis(45 + 160));

        let patch = parsed(
            r#"{"zoom":{"cur":2,"isAuto":2},"wb":{"cur":4000,"isAuto":1},"aperture":{"cur":3,"isAuto":2}}"#,
        );
        let result = apply(&mut camera, &state, patch);
        assert_eq!(
            result.error,
            "Camera did not confirm aperture, wb, zoom. Showing camera values."
        );
        // A control the camera no longer reports leaves the state.
        json::take(&mut camera.settings, "crop");
        let result = zoom(&mut camera, &state).0;
        assert_eq!(result.error, UNCONFIRMED);
        assert!(!result.state.has("crop") && result.state.has("zoom"));
    }

    #[test]
    fn a_silent_camera_times_out() {
        let state = sample();
        let mut camera = Fake::new(&state);
        camera.silent = true;
        let (result, took) = zoom(&mut camera, &state);
        assert_eq!(
            result.error,
            "Camera timed out. Check the USB connection and refresh."
        );
        assert!(result.uncertain);
        assert_eq!(result.state, json!({}));
        assert_eq!(camera.seen, [ZOOM, READ]);
        assert!(took >= Duration::from_millis(45 + 1800));
    }

    #[test]
    fn a_long_reply_arrives_in_parts() {
        let state = sample();
        let mut camera = Fake::new(&state);
        camera.padding = 3000;
        let (result, _) = zoom(&mut camera, &state);
        assert_eq!((result.error.as_str(), result.uncertain), ("", false));
        assert_eq!(result.state["zoom"]["cur"], json!(2));
        assert_eq!(result.state["zoom"]["note"].text().len(), 3000);
        assert_eq!(result.state["crop"]["note"].text().len(), 3000);
        // One report of the camera's own, then the answer in seven.
        assert_eq!(camera.waits.len(), 8);

        // A long command leaves in parts as well.
        let state = result.state;
        let patch = controls::tone(&state, 2, "phase", 45);
        let command = controls::commands(&state, &patch).unwrap_or_default();
        assert_eq!(protocol::encode(protocol::SET, 1, &command, 1).len(), 2);
        let result = apply(&mut camera, &state, patch);
        assert_eq!(result.error, "");
        assert_eq!(result.state["tone"]["list"][2]["phase"], json!(45));
        assert_eq!(camera.settings["tone"]["list"][2]["phase"], json!(45));
        assert_eq!(camera.seen[3], r#"get [{"cmd":582}]"#);
    }

    #[test]
    fn a_lost_connection_leaves_the_result_open() {
        let state = sample();
        let mut camera = Fake::new(&state);
        camera.cut = true;
        let (result, _) = zoom(&mut camera, &state);
        assert_eq!(
            result.error,
            "USB write failed. Check the camera connection."
        );
        assert!(result.uncertain && result.state == json!({}) && camera.seen.is_empty());

        let mut camera = Fake::new(&state);
        camera.silent = true;
        camera.unplugged = true;
        let (result, took) = zoom(&mut camera, &state);
        assert_eq!(result.error, "Camera disconnected");
        assert!(result.uncertain && result.state == json!({}));
        assert_eq!(camera.seen, [ZOOM, READ]);
        assert!(took < Duration::from_millis(1800));

        // Nothing the rules can use counts as no answer either.
        let mut camera = Fake::new(&json!({"zoom": {"cmd": 566, "cur": 2}}));
        let (result, _) = zoom(&mut camera, &state);
        assert_eq!(result.error, "No compatible controls in camera response.");
        assert!(result.uncertain && result.state == json!({}));
    }

    #[test]
    fn dependent_settings_go_in_order() {
        let state = sample();
        let exposure = r#"{"cmd":565},{"cmd":567},{"cmd":578},{"cmd":571},{"cmd":560}]"#;

        // The frequency first, since it rebuilds the list of shutter speeds.
        let mut camera = Fake::new(&state);
        let patch = parsed(r#"{"flicker":{"cur":2,"isAuto":2},"shutter":{"cur":5,"isAuto":1}}"#);
        let result = apply(&mut camera, &state, patch);
        assert_eq!(result.error, "");
        assert_eq!(
            (
                &result.state["flicker"]["cur"],
                &result.state["shutter"]["cur"]
            ),
            (&json!(2), &json!(5))
        );
        assert_eq!(
            camera.seen,
            [
                r#"set [{"cmd":564,"cur":2,"isAuto":2}]"#.to_owned(),
                format!(r#"get [{{"cmd":564}},{exposure}"#),
                r#"set [{"cmd":565,"cur":5,"isAuto":1}]"#.to_owned(),
                format!("get [{exposure}"),
            ]
        );
        // A speed the new list lacks is refused after the frequency changed.
        let mut camera = Fake::new(&state);
        let patch = parsed(r#"{"flicker":{"cur":2,"isAuto":2},"shutter":{"cur":20,"isAuto":1}}"#);
        let result = apply(&mut camera, &state, patch);
        assert_eq!(
            (result.error, result.uncertain),
            (refused("shutter"), false)
        );
        assert_eq!(
            (
                &result.state["flicker"]["cur"],
                &result.state["shutter"]["cur"]
            ),
            (&json!(2), &json!(3))
        );
        assert_eq!(camera.seen.len(), 2);
        // One which no list can hold, or anything else amiss, stops it all.
        for (patch, error) in [
            (
                r#"{"flicker":{"cur":2,"isAuto":2},"shutter":{"cur":512,"isAuto":1}}"#,
                "Invalid preset file.".to_owned(),
            ),
            (
                r#"{"flicker":{"cur":2,"isAuto":2},"shutter":{"cur":-1,"isAuto":1}}"#,
                "Invalid preset file.".to_owned(),
            ),
            (
                r#"{"flicker":{"cur":2,"isAuto":2},"shutter":{"cur":5,"isAuto":2}}"#,
                "Invalid preset file.".to_owned(),
            ),
            (
                r#"{"flicker":{"cur":2,"isAuto":2},"shutter":{"cur":5}}"#,
                "Invalid preset file.".to_owned(),
            ),
            (
                r#"{"flicker":{"cur":2,"isAuto":2},"zoom":{"cur":9,"isAuto":2}}"#,
                refused("zoom"),
            ),
            (
                r#"{"flicker":{"cur":3,"isAuto":2},"zoom":{"cur":2,"isAuto":2}}"#,
                refused("flicker"),
            ),
            (r#"{"zoom":{"cur":9,"isAuto":2}}"#, refused("zoom")),
        ] {
            let mut camera = Fake::new(&state);
            let result = apply(&mut camera, &state, parsed(patch));
            assert_eq!((result.error, result.uncertain), (error, false), "{patch}");
            assert!(result.state == state && camera.seen.is_empty(), "{patch}");
        }
        // The same frequency needs no step of its own.
        let mut camera = Fake::new(&state);
        let patch = parsed(r#"{"flicker":{"cur":1,"isAuto":2},"shutter":{"cur":5,"isAuto":1}}"#);
        assert_eq!(apply(&mut camera, &state, patch).error, "");
        assert_eq!(camera.seen.len(), 2);

        // Exposure compensation after what makes it writable.
        let mut manual = state.clone();
        manual["ev"]["enable"] = json!(2);
        manual["iso"]["isAuto"] = json!(1);
        let mut camera = Fake::new(&manual);
        camera.obey = linked;
        let patch = parsed(r#"{"ev":{"cur":1,"isAuto":2},"iso":{"cur":5,"isAuto":0}}"#);
        let result = apply(&mut camera, &manual, patch.clone());
        assert_eq!(result.error, "");
        assert_eq!(
            (&result.state["ev"]["cur"], &result.state["ev"]["enable"]),
            (&json!(1), &json!(1))
        );
        assert_eq!(
            camera.seen,
            [
                r#"set [{"cmd":567,"cur":5,"isAuto":0}]"#,
                r#"get [{"cmd":567},{"cmd":565},{"cmd":578},{"cmd":571},{"cmd":560}]"#,
                r#"set [{"cmd":571,"cur":1,"isAuto":2}]"#,
                r#"get [{"cmd":571}]"#,
            ]
        );
        // A camera which keeps it switched off ends the patch there.
        let mut camera = Fake::new(&manual);
        let result = apply(&mut camera, &manual, patch);
        assert_eq!((result.error, result.uncertain), (refused("ev"), false));
        assert_eq!(
            (&result.state["iso"]["isAuto"], &result.state["ev"]["cur"]),
            (&json!(0), &json!(0.5))
        );
        assert_eq!(camera.seen.len(), 2);

        // The focus point after face tracking stops.
        let mut camera = Fake::new(&state);
        let patch = parsed(r#"{"face":{"cur":0},"spot":{"centerX":270,"centerY":1440}}"#);
        let result = apply(&mut camera, &state, patch);
        assert_eq!(result.error, "");
        assert_eq!(
            (
                &result.state["face"]["cur"],
                &result.state["spot"]["centerX"]
            ),
            (&json!(0), &json!(270))
        );
        assert_eq!(
            camera.seen,
            [
                r#"set [{"cmd":579,"cur":0}]"#,
                r#"get [{"cmd":579},{"cmd":563}]"#,
                r#"set [{"baseHeight":1920,"baseWidth":1080,"centerX":270,"centerY":1440,"cmd":563,"enableLock":0,"errCode":0,"lock":false}]"#,
                r#"get [{"cmd":563}]"#,
            ]
        );
    }

    #[test]
    fn a_missing_camera_is_reported() {
        let missing = "Camera control interface missing. Check the USB cable.";
        let device = Device::default();
        let state = sample();
        for result in [
            run(&device, &json::object(), &json::object()),
            run(&device, &state, &controls::change(&state, "zoom", 2.0, -1)),
            zoom_info(&device),
        ] {
            assert_eq!((result.error.as_str(), result.uncertain), (missing, false));
            assert_eq!(result.state, json!({}));
        }
        assert_eq!(details(&device), json!({"error": missing}));
    }

    #[test]
    fn request_numbers_stay_in_range() {
        let drawn: Vec<i32> = (0..2000).map(|_| random_id()).collect();
        assert!(drawn.iter().all(|id| (1..=999_999_999).contains(id)));
        assert!(drawn.iter().any(|id| *id != drawn[0]));
    }
}
