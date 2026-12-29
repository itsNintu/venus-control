//! Only the listed imaging commands are reachable from the UI, CLI or presets.

use crate::{
    i18n::tr,
    json::{self, Q},
};
use serde_json::{Value, json};

/// Sorted by key.
pub const IDS: &[(&str, i32)] = &[
    ("aperture", 560),
    ("contrast", 572),
    ("crop", 585),
    ("ev", 571),
    ("face", 579),
    ("flicker", 564),
    ("iso", 567),
    ("lock", 578),
    ("saturation", 573),
    ("sharpness", 574),
    ("shutter", 565),
    ("spot", 563),
    ("tone", 582),
    ("wb", 570),
    ("zoom", 566),
];

pub fn id(key: &str) -> Option<i32> {
    IDS.iter().find(|(name, _)| *name == key).map(|(_, id)| *id)
}

/// The control a command number belongs to.
pub fn name(id: i32) -> Option<&'static str> {
    IDS.iter()
        .find(|(_, number)| *number == id)
        .map(|(key, _)| *key)
}

/// The value if it is an object, and an empty object otherwise.
pub fn object(value: &Value) -> Value {
    if value.is_object() {
        value.clone()
    } else {
        json::object()
    }
}

/// Read a member as the original read its working copies: one which is
/// missing is first added as null.
pub fn touch(target: &mut Value, key: &str) -> Value {
    if !target.has(key) {
        json::set(target, key, Value::Null);
    }
    target[key].clone()
}

/// Assign a member, where assigning one which is missing removes it.
pub fn put(target: &mut Value, key: &str, value: Option<&Value>) {
    match value {
        Some(value) => json::set(target, key, value.clone()),
        None => {
            json::take(target, key);
        }
    }
}

/// Members compare equal when both are missing or both hold the same value.
pub fn equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => json::same(left, right),
        (None, None) => true,
        _ => false,
    }
}

// qBound, which gives the lower bound for a value which is not a number.
fn bound<T: PartialOrd>(low: T, value: T, high: T) -> T {
    let top = if high < value { high } else { value };
    if low < top { top } else { low }
}

fn in_range(value: &Value, low: f64, high: f64) -> bool {
    value.is_number() && (low..=high).contains(&value.double(0.0))
}

fn integer(value: &Value, low: i32, high: i32) -> bool {
    in_range(value, low.into(), high.into()) && value.double(0.0) == f64::from(value.int(0))
}

fn valid(key: &str, raw: &Value) -> bool {
    if key == "face" {
        return integer(&raw["cur"], 0, 1);
    }
    if !integer(&raw["enable"], 1, 2) {
        return false;
    }
    if key == "crop" || key == "spot" {
        if !integer(&raw["baseWidth"], 1, 16384) || !integer(&raw["baseHeight"], 1, 16384) {
            return false;
        }
        let (width, height) = (raw["baseWidth"].int(0), raw["baseHeight"].int(0));
        if key == "crop" {
            return integer(&raw["cw"], 1, width)
                && integer(&raw["ch"], 1, height)
                && integer(&raw["cx"], 0, width)
                && integer(&raw["cy"], 0, height)
                && in_range(&raw["digitalZoom"], 1.0, 4.001);
        }
        let frame = &raw["list"][0];
        return integer(&raw["centerX"], 0, width)
            && integer(&raw["centerY"], 0, height)
            && integer(&frame["width"], 1, width)
            && integer(&frame["height"], 1, height)
            && raw["lock"].is_boolean()
            && raw["enableLock"].is_number();
    }
    if key == "tone" {
        let list = raw["list"].items();
        return !list.is_empty()
            && list.len() <= 24
            && raw["open"].is_boolean()
            && list.iter().all(|entry| {
                in_range(&entry["color"], 0.0, 4294967295.0)
                    && integer(&entry["phase"], -100, 100)
                    && integer(&entry["saturation"], -100, 100)
                    && integer(&entry["value"], -100, 100)
            });
    }
    if !integer(&raw["isAuto"], 0, 2) {
        return false;
    }
    if raw["list"].is_array() {
        let list = raw["list"].items();
        return !list.is_empty()
            && list.len() <= 512
            && integer(&raw["cur"], 0, list.len() as i32 - 1)
            && list.iter().all(|option| {
                option
                    .as_str()
                    .is_some_and(|text| text.encode_utf16().count() <= 64)
            });
    }
    in_range(&raw["min"], -1e6, 1e6)
        && in_range(&raw["max"], -1e6, 1e6)
        && in_range(&raw["step"], 0.00001, 1e6)
        && raw["min"].double(0.0) < raw["max"].double(0.0)
        && in_range(&raw["cur"], raw["min"].double(0.0), raw["max"].double(0.0))
}

pub fn unpack(data: &[Value]) -> Value {
    let mut result = json::object();
    for value in data {
        let Some(key) = name(value["cmd"].int(-1)) else {
            continue;
        };
        if !valid(key, value) {
            continue;
        }
        let mut raw = object(value);
        if key == "face" {
            json::set(&mut raw, "enable", Value::from(1));
        }
        json::take(&mut raw, "cmdDes");
        json::set(&mut result, key, raw);
    }
    result
}

pub fn subset(state: &Value, keys: &[&str]) -> Value {
    let mut result = json::object();
    for key in keys {
        if let Some(value) = state.get(*key) {
            json::set(&mut result, key, value.clone());
        }
    }
    result
}

// What a preset and an undo step keep of one control.
fn brief(key: &str, raw: &Value) -> Value {
    match key {
        "crop" => subset(raw, &["cx", "cy", "cw", "ch", "digitalZoom"]),
        "spot" => subset(raw, &["centerX", "centerY"]),
        "tone" => {
            let list: Vec<Value> = raw["list"]
                .items()
                .iter()
                .map(|item| subset(item, &["color", "phase", "saturation", "value"]))
                .collect();
            json!({"open": raw["open"], "list": list})
        }
        _ => subset(raw, &["cur", "isAuto"]),
    }
}

pub fn snapshot(state: &Value) -> Value {
    Value::Object(
        state
            .entries()
            .map(|(key, raw)| (key.clone(), brief(key, raw)))
            .collect(),
    )
}

pub fn change(state: &Value, key: &str, value: f64, automatic: i32) -> Value {
    let mut setting = subset(&state[key], &["cur", "isAuto"]);
    json::set(&mut setting, "cur", json::num(value));
    if automatic != -1 {
        json::set(&mut setting, "isAuto", Value::from(automatic));
    }
    json!({(key): setting})
}

pub fn position(state: &Value, key: &str, x: f64, y: f64) -> Value {
    let raw = &state[key];
    let crop = key == "crop";
    let mut setting = brief(key, raw);
    let frame = &raw["list"][0];
    let axis = |fraction: f64, base: i32, size: i32| {
        let half = size / 2;
        let scaled = bound(0.0, fraction, 1.0) * f64::from(base);
        // qRound, as SSE2 builds of Qt compute it.
        let rounded = (scaled + 0.5f64.copysign(scaled)) as i32;
        bound(half, rounded, base.wrapping_sub(half))
    };
    let (width, height) = if crop {
        (raw["cw"].int(0), raw["ch"].int(0))
    } else {
        (frame["width"].int(0), frame["height"].int(0))
    };
    json::set(
        &mut setting,
        if crop { "cx" } else { "centerX" },
        Value::from(axis(x, raw["baseWidth"].int(0), width)),
    );
    json::set(
        &mut setting,
        if crop { "cy" } else { "centerY" },
        Value::from(axis(y, raw["baseHeight"].int(0), height)),
    );
    json!({(key): setting})
}

pub fn tone(state: &Value, index: i32, channel: &str, value: i32) -> Value {
    let mut setting = state
        .get("tone")
        .map_or_else(json::object, |raw| brief("tone", raw));
    let list = touch(&mut setting, "list");
    let mut list = list.items().to_vec();
    if channel == "open" {
        json::set(&mut setting, "open", Value::Bool(value != 0));
    } else if let Some(item) = usize::try_from(index).ok().and_then(|at| list.get_mut(at)) {
        json::set(item, channel, Value::from(value));
        json::set(&mut setting, "list", Value::Array(list));
    }
    json!({"tone": setting})
}

/// The commands which bring the camera from `state` to `patch`, or why the
/// patch cannot be applied.
pub fn commands(state: &Value, patch: &Value) -> Result<Vec<Value>, String> {
    let mut result = Vec::new();
    let current = snapshot(state);
    let mut keys = patch.keys();
    // Apply exposure lock last when locking and first when unlocking.
    if let Some(at) = keys.iter().position(|key| key == "lock") {
        let lock = keys.remove(at);
        if patch["lock"]["cur"].int(0) != 0 {
            keys.push(lock);
        } else {
            keys.insert(0, lock);
        }
    }
    for key in &keys {
        let key = key.as_str();
        let mut raw = state[key].clone();
        let desired = &patch[key];
        let invalid = || tr("Invalid or unavailable camera control (%1)").replace("%1", key);
        let Some(id) = id(key) else {
            return Err(invalid());
        };
        if !state.has(key)
            || desired.entries().next().is_none()
            || desired.keys() != current[key].keys()
        {
            return Err(invalid());
        }
        if json::same(&current[key], desired) || (key == "zoom" && patch.has("crop")) {
            continue;
        }
        if raw["enable"].int(0) != 1
            && !(key == "ev" && (patch.has("iso") || patch.has("shutter") || patch.has("flicker")))
        {
            return Err(invalid());
        }
        let mut cmd = json!({"cmd": id});
        if key == "spot" {
            if state["face"]["cur"].int(0) == 1 && patch["face"]["cur"].int(-1) != 0 {
                return Err(tr("Turn off face tracking to place the focus point."));
            }
            cmd = subset(
                &raw,
                &[
                    "cmd",
                    "baseHeight",
                    "baseWidth",
                    "lock",
                    "enableLock",
                    "errCode",
                ],
            );
            if !integer(&desired["centerX"], 0, raw["baseWidth"].int(0))
                || !integer(&desired["centerY"], 0, raw["baseHeight"].int(0))
            {
                return Err(invalid());
            }
            json::set(&mut cmd, "centerX", desired["centerX"].clone());
            json::set(&mut cmd, "centerY", desired["centerY"].clone());
        } else if key == "crop" {
            cmd = subset(&raw, &["cmd", "enable", "baseHeight", "baseWidth"]);
            for (field, value) in desired.entries() {
                json::set(&mut cmd, field, value.clone());
            }
            if !valid(key, &cmd) {
                return Err(invalid());
            }
            let zoom = cmd["digitalZoom"].double(0.0);
            for (total, size, center) in [("baseWidth", "cw", "cx"), ("baseHeight", "ch", "cy")] {
                let (total, size, center) =
                    (cmd[total].int(0), cmd[size].int(0), cmd[center].int(0));
                if (f64::from(total) / zoom - f64::from(size)).abs() > 3.0
                    || center < size / 2
                    || center > total - size / 2
                {
                    return Err(invalid());
                }
            }
        } else if key == "tone" {
            cmd = subset(&raw, &["cmd", "enable", "color"]);
            let mut items = raw["list"].items().to_vec();
            let changes = desired["list"].items();
            if items.len() != changes.len() {
                return Err(invalid());
            }
            for (item, edit) in items.iter_mut().zip(changes) {
                if !json::same(&item["color"], &edit["color"]) {
                    return Err(invalid());
                }
                for channel in ["phase", "saturation", "value"] {
                    put(item, channel, edit.get(channel));
                }
            }
            json::set(&mut cmd, "list", Value::Array(items));
            json::set(&mut cmd, "open", desired["open"].clone());
            if !valid(key, &cmd) {
                return Err(invalid());
            }
        } else {
            if raw.has("isAuto") {
                let rejected = if raw["isAuto"].int(0) == 2 {
                    desired["isAuto"].int(-1) != 2
                } else {
                    !integer(&desired["isAuto"], 0, 1)
                };
                if rejected {
                    return Err(invalid());
                }
                json::set(&mut cmd, "isAuto", desired["isAuto"].clone());
                json::set(&mut raw, "isAuto", desired["isAuto"].clone());
            }
            json::set(&mut cmd, "cur", desired["cur"].clone());
            json::set(&mut raw, "cur", desired["cur"].clone());
            if !valid(key, &raw) {
                return Err(invalid());
            }
        }
        result.push(cmd);
    }
    Ok(result)
}

/// The controls to read back after a patch: its own and those the camera
/// moves along with them.
pub fn affected(patch: &Value) -> Vec<String> {
    let mut keys = patch.keys();
    let mut add = |names: &[&str]| {
        for name in names {
            if !keys.iter().any(|key| key == name) {
                keys.push((*name).to_owned());
            }
        }
    };
    if patch.has("zoom") || patch.has("crop") {
        add(&["zoom", "crop"]);
    }
    if ["shutter", "iso", "lock", "flicker", "aperture"]
        .iter()
        .any(|key| patch.has(key))
    {
        add(&["shutter", "iso", "lock", "ev", "aperture"]);
    }
    if patch.has("face") {
        add(&["spot"]);
    }
    keys
}

pub fn mismatches(state: &Value, patch: &Value) -> Vec<String> {
    let actual = snapshot(state);
    let mut keys = Vec::new();
    for (key, desired) in patch.entries() {
        let mut one = object(&actual[key]);
        if json::same(&one, &object(desired)) {
            continue;
        }
        // Automatic measurements can move between the write and its verification.
        if desired["isAuto"].int(-1) == 0 && touch(&mut one, "isAuto").int(-1) == 0 {
            continue;
        }
        let near = |field: &str| {
            one[field]
                .int(0)
                .wrapping_sub(desired[field].int(0))
                .wrapping_abs()
                <= 2
        };
        if key == "crop"
            && one.entries().next().is_some()
            && near("cx")
            && near("cy")
            && (one["digitalZoom"].double(0.0) - desired["digitalZoom"].double(0.0)).abs() < 0.001
        {
            continue;
        }
        if one.has("cur")
            && json::same(&one["isAuto"], &desired["isAuto"])
            && (one["cur"].double(0.0) - desired["cur"].double(0.0)).abs() < 0.0001
        {
            continue;
        }
        keys.push(key.clone());
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Value {
        json::parse(text.as_bytes()).unwrap_or_default()
    }

    fn demo() -> Value {
        unpack(parsed(include_str!("example.json")).items())
    }

    // The state with one member of one control replaced.
    fn with(mut state: Value, key: &str, field: &str, value: Value) -> Value {
        let mut raw = state[key].clone();
        json::set(&mut raw, field, value);
        json::set(&mut state, key, raw);
        state
    }

    fn zoomed() -> Value {
        let mut state = with(demo(), "zoom", "cur", json!(2));
        for (field, value) in [("cw", 1920), ("ch", 1080), ("digitalZoom", 2)] {
            state = with(state, "crop", field, json!(value));
        }
        state
    }

    fn sent(state: &Value, patch: &str) -> String {
        match commands(state, &parsed(patch)) {
            Ok(list) => json::compact(&Value::Array(list)),
            Err(error) => error,
        }
    }

    fn refused(key: &str) -> String {
        format!("Invalid or unavailable camera control ({key})")
    }

    #[test]
    fn names_and_numbers_pair_up() {
        assert_eq!(IDS.len(), 15);
        assert!(IDS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (key, number) in IDS {
            assert_eq!((id(key), name(*number)), (Some(*number), Some(*key)));
        }
        assert_eq!(
            (id("unknown"), id("Zoom"), name(1), name(17)),
            (None, None, None, None)
        );
    }

    #[test]
    fn unpack_keeps_only_sound_controls() {
        let keys: Vec<&str> = IDS.iter().map(|(key, _)| *key).collect();
        assert_eq!(demo().keys(), keys);
        let unpacked = |text: &str| json::compact(&unpack(parsed(text).items()));
        assert_eq!(
            unpacked(
                r#"[{"cmd":579,"cur":1,"enable":98,"cmdDes":"face tracking","extra":"kept"}]"#
            ),
            r#"{"face":{"cmd":579,"cur":1,"enable":1,"extra":"kept"}}"#
        );
        assert_eq!(
            unpacked(
                r#"[{"cmd":564.0,"cur":1.0,"isAuto":2.0,"enable":2.0,"list":["OFF","50HZ"]}]"#
            ),
            r#"{"flicker":{"cmd":564,"cur":1,"enable":2,"isAuto":2,"list":["OFF","50HZ"]}}"#
        );
        assert_eq!(
            unpacked(
                r#"[1,"x",null,[],{"cmd":579,"cur":0},{"cmd":579,"cur":7},{},{"cmd":1,"cur":1}]"#
            ),
            r#"{"face":{"cmd":579,"cur":0,"enable":1}}"#
        );
        let kept = |text: &str| unpacked(text) != "{}";
        for cur in ["2", "true", "0.5", "null"] {
            assert!(
                !kept(&format!(r#"[{{"cmd":579,"cur":{cur}}}]"#)),
                "face {cur}"
            );
        }

        let list = |fields: &str| {
            kept(&format!(
                r#"[{{"cmd":564,"list":["OFF","50HZ","60HZ"],{fields}}}]"#
            ))
        };
        assert!(list(r#""cur":2,"isAuto":0,"enable":1"#));
        for fields in [
            r#""cur":1,"isAuto":2,"enable":0"#,
            r#""cur":1,"isAuto":2,"enable":3"#,
            r#""cur":1,"isAuto":2,"enable":98"#,
            r#""cur":1,"isAuto":2,"enable":"1""#,
            r#""cur":1,"isAuto":2,"enable":1.5"#,
            r#""cur":1,"isAuto":2,"enable":true"#,
            r#""cur":1,"isAuto":2"#,
            r#""cur":3,"isAuto":2,"enable":1"#,
            r#""cur":-1,"isAuto":2,"enable":1"#,
            r#""cur":1.5,"isAuto":2,"enable":1"#,
            r#""cur":"1","isAuto":2,"enable":1"#,
            r#""isAuto":2,"enable":1"#,
            r#""cur":1,"isAuto":3,"enable":1"#,
            r#""cur":1,"isAuto":-1,"enable":1"#,
            r#""cur":1,"isAuto":1.5,"enable":1"#,
            r#""cur":1,"enable":1"#,
        ] {
            assert!(!list(fields), "{fields}");
        }
        let labels = |list: Value| {
            kept(&json::compact(
                &json!([{"cmd": 567, "cur": 0, "isAuto": 0, "enable": 1, "list": list}]),
            ))
        };
        // A label holds up to 64 UTF-16 units, so 32 of these and not 33.
        assert!(labels(json!(["a".repeat(64)])) && !labels(json!(["a".repeat(65)])));
        assert!(
            labels(json!(["\u{1f600}".repeat(32)])) && !labels(json!(["\u{1f600}".repeat(33)]))
        );
        assert!(labels(json!([""])) && !labels(json!([])) && !labels(json!(["100", 125])));
        assert!(labels(json!(vec!["x"; 512])) && !labels(json!(vec!["x"; 513])));

        let range = |fields: &str| {
            kept(&format!(
                r#"[{{"cmd":566,"isAuto":2,"enable":1,{fields}}}]"#
            ))
        };
        assert!(range(r#""min":1,"max":4,"cur":2.345,"step":0.00001"#));
        assert!(range(
            r#""min":-1000000,"max":1000000,"cur":0,"step":1000000"#
        ));
        // A list which is not an array leaves the range to decide.
        assert!(range(r#""list":"x","min":0,"max":10,"cur":5,"step":1"#));
        assert!(!range(
            r#""list":["a","b"],"min":0,"max":10,"cur":5,"step":1"#
        ));
        for fields in [
            r#""min":1,"max":1,"cur":1,"step":0.1"#,
            r#""min":4,"max":1,"cur":2,"step":0.1"#,
            r#""min":1,"max":4,"cur":2,"step":0"#,
            r#""min":1,"max":4,"cur":2,"step":0.000001"#,
            r#""min":1,"max":4,"cur":2"#,
            r#""min":1,"max":4,"cur":0.99,"step":0.1"#,
            r#""min":1,"max":4,"cur":4.01,"step":0.1"#,
            r#""max":4,"cur":2,"step":0.1"#,
            r#""min":-1000001,"max":4,"cur":2,"step":0.1"#,
            r#""min":"1","max":4,"cur":2,"step":0.1"#,
        ] {
            assert!(!range(fields), "{fields}");
        }

        let crop = |fields: &str| {
            kept(&format!(
                r#"[{{"cmd":585,"enable":1,"baseHeight":2160,{fields}}}]"#
            ))
        };
        assert!(crop(
            r#""cx":0,"cy":0,"cw":3840,"ch":2160,"baseWidth":16384,"digitalZoom":1"#
        ));
        // Whether the size suits the zoom is checked only when it is written.
        assert!(crop(
            r#""cx":10,"cy":10,"cw":100,"ch":100,"baseWidth":3840,"digitalZoom":4.001"#
        ));
        for fields in [
            r#""cx":0,"cy":1080,"cw":1,"ch":2160,"baseWidth":0,"digitalZoom":1"#,
            r#""cx":1920,"cy":1080,"cw":3840,"ch":2160,"baseWidth":16385,"digitalZoom":1"#,
            r#""cx":1920,"cy":1080,"cw":3841,"ch":2160,"baseWidth":3840,"digitalZoom":1"#,
            r#""cx":1920,"cy":1080,"cw":0,"ch":2160,"baseWidth":3840,"digitalZoom":1"#,
            r#""cx":3841,"cy":1080,"cw":3840,"ch":2160,"baseWidth":3840,"digitalZoom":1"#,
            r#""cx":1920,"cy":1080,"cw":3840,"ch":2160,"baseWidth":3840,"digitalZoom":0.5"#,
            r#""cx":1920,"cy":1080,"cw":960,"ch":540,"baseWidth":3840,"digitalZoom":4.002"#,
            r#""cx":1920,"cy":1080,"cw":3840,"baseWidth":3840,"digitalZoom":1"#,
            r#""cx":1920,"cy":1080,"cw":3840.5,"ch":2160,"baseWidth":3840,"digitalZoom":1"#,
        ] {
            assert!(!crop(fields), "{fields}");
        }

        let spot = |fields: &str| {
            kept(&format!(
                r#"[{{"cmd":563,"baseHeight":1920,"baseWidth":1080,"centerY":960,{fields}}}]"#
            ))
        };
        // Only the first frame counts, and the lock switch only has to be a number.
        assert!(spot(
            r#""list":[{"width":1,"height":1},{"width":"x"}],"centerX":1080,"lock":true,"enable":2,"enableLock":1.5"#
        ));
        for fields in [
            r#""centerX":540,"lock":false,"enable":1,"enableLock":0"#,
            r#""list":[],"centerX":540,"lock":false,"enable":1,"enableLock":0"#,
            r#""list":[539],"centerX":540,"lock":false,"enable":1,"enableLock":0"#,
            r#""list":[{"width":539,"height":539}],"centerX":540,"lock":0,"enable":1,"enableLock":0"#,
            r#""list":[{"width":539,"height":539}],"centerX":540,"lock":false,"enable":1,"enableLock":"0""#,
            r#""list":[{"width":539,"height":539}],"centerX":540,"lock":true,"enable":1"#,
            r#""list":[{"width":539,"height":539}],"centerX":1081,"lock":false,"enable":1,"enableLock":0"#,
            r#""list":[{"width":1081,"height":539}],"centerX":540,"lock":false,"enable":1,"enableLock":0"#,
            r#""list":[{"width":0,"height":539}],"centerX":540,"lock":false,"enable":1,"enableLock":0"#,
        ] {
            assert!(!spot(fields), "{fields}");
        }

        let tone = |open: &str, entries: &str| {
            kept(&format!(
                r#"[{{"cmd":582,"enable":1,{open}"list":[{entries}]}}]"#
            ))
        };
        let entry = |color: &str, phase: &str| {
            format!(r#"{{"color":{color},"phase":{phase},"saturation":0,"value":0}}"#)
        };
        // The colour only has to be in range, the three channels whole as well.
        assert!(tone(r#""open":true,"#, &entry("4294967295", "-100")));
        assert!(tone(r#""open":false,"#, &entry("1.5", "100")));
        assert!(tone(
            r#""open":false,"#,
            &vec![entry("1", "0"); 24].join(",")
        ));
        assert!(!tone(
            r#""open":false,"#,
            &vec![entry("1", "0"); 25].join(",")
        ));
        assert!(!tone(r#""open":false,"#, ""));
        assert!(!tone(r#""open":0,"#, &entry("1", "0")));
        assert!(!tone("", &entry("1", "0")));
        assert!(!tone(r#""open":false,"#, &entry("1", "101")));
        assert!(!tone(r#""open":false,"#, &entry("1", "0.5")));
        assert!(!tone(r#""open":false,"#, &entry("-1", "0")));
        assert!(!tone(r#""open":false,"#, &entry("4294967296", "0")));
        assert!(!tone(
            r#""open":false,"#,
            r#"{"color":1,"phase":0,"saturation":0}"#
        ));
        assert!(!tone(r#""open":false,"#, "5"));
    }

    #[test]
    fn snapshot_keeps_what_a_preset_needs() {
        let brief = snapshot(&demo());
        for (key, text) in [
            (
                "crop",
                r#"{"ch":2160,"cw":3840,"cx":1920,"cy":1080,"digitalZoom":1}"#,
            ),
            ("spot", r#"{"centerX":540,"centerY":960}"#),
            ("face", r#"{"cur":1}"#),
            ("iso", r#"{"cur":5,"isAuto":0}"#),
            ("ev", r#"{"cur":0.5,"isAuto":2}"#),
        ] {
            assert_eq!(json::compact(&brief[key]), text);
        }
        assert_eq!(brief.keys(), demo().keys());
        assert_eq!(brief["tone"].keys(), ["list", "open"]);
        assert_eq!(brief["tone"]["list"].items().len(), 9);
        assert_eq!(
            json::compact(&brief["tone"]["list"][2]),
            r#"{"color":4294944000,"phase":0,"saturation":0,"value":0}"#
        );
        // Members a control lacks stay out, apart from the tone switch.
        assert_eq!(
            json::compact(&snapshot(&parsed(
                r#"{"zoom":{"cur":2},"iso":{"isAuto":1},"face":{},"crop":{"cx":5},"spot":{"centerY":7,"cur":0},"tone":{"list":[{"color":1,"extra":2},{},3]},"foo":{"cur":1,"isAuto":0,"other":3}}"#
            ))),
            r#"{"crop":{"cx":5},"face":{},"foo":{"cur":1,"isAuto":0},"iso":{"isAuto":1},"spot":{"centerY":7},"tone":{"list":[{"color":1},{},{}],"open":null},"zoom":{"cur":2}}"#
        );
        assert_eq!(
            json::compact(&snapshot(&parsed(
                r#"{"zoom":5,"iso":"x","crop":null,"spot":[1],"tone":true}"#
            ))),
            r#"{"crop":{},"iso":{},"spot":{},"tone":{"list":[],"open":null},"zoom":{}}"#
        );
        assert_eq!(
            json::compact(&subset(&demo()["zoom"], &["max", "missing", "cur"])),
            r#"{"cur":1,"max":4}"#
        );
    }

    #[test]
    fn edits_become_patches() {
        let state = demo();
        let changed = |key: &str, value: f64, automatic: i32| {
            json::compact(&change(&state, key, value, automatic))
        };
        assert_eq!(changed("zoom", 2.0, -1), r#"{"zoom":{"cur":2,"isAuto":2}}"#);
        assert_eq!(
            changed("zoom", 0.1 + 0.2, -1),
            r#"{"zoom":{"cur":0.30000000000000004,"isAuto":2}}"#
        );
        assert_eq!(
            changed("wb", 5200.5, 1),
            r#"{"wb":{"cur":5200.5,"isAuto":1}}"#
        );
        assert_eq!(changed("iso", -1.0, -1), r#"{"iso":{"cur":-1,"isAuto":0}}"#);
        assert_eq!(changed("face", 2.0, -1), r#"{"face":{"cur":2}}"#);
        assert_eq!(changed("face", 2.0, 0), r#"{"face":{"cur":2,"isAuto":0}}"#);
        assert_eq!(changed("spot", 2.0, -1), r#"{"spot":{"cur":2}}"#);
        assert_eq!(
            changed("unknown", 2.0, 0),
            r#"{"unknown":{"cur":2,"isAuto":0}}"#
        );

        let placed =
            |state: &Value, key: &str, x: f64, y: f64| json::compact(&position(state, key, x, y));
        assert_eq!(
            placed(&state, "spot", 0.0, 0.5),
            r#"{"spot":{"centerX":269,"centerY":960}}"#
        );
        assert_eq!(
            placed(&state, "spot", -1.0, 2.0),
            r#"{"spot":{"centerX":269,"centerY":1651}}"#
        );
        assert_eq!(
            placed(&state, "spot", f64::NAN, 1.0),
            r#"{"spot":{"centerX":269,"centerY":1651}}"#
        );
        assert_eq!(
            placed(&state, "crop", 0.68, 0.99),
            r#"{"crop":{"ch":2160,"cw":3840,"cx":1920,"cy":1080,"digitalZoom":1}}"#
        );
        assert_eq!(
            placed(&zoomed(), "crop", 0.99, 0.0),
            r#"{"crop":{"ch":1080,"cw":1920,"cx":2880,"cy":540,"digitalZoom":2}}"#
        );
        let mut odd = with(
            with(state.clone(), "crop", "cw", json!(1037)),
            "crop",
            "ch",
            json!(583),
        );
        odd = with(odd, "crop", "digitalZoom", json!(3.7));
        assert_eq!(
            placed(&odd, "crop", 0.0, 1.0),
            r#"{"crop":{"ch":583,"cw":1037,"cx":518,"cy":1869,"digitalZoom":3.7}}"#
        );
        assert_eq!(
            placed(&odd, "crop", 0.50013, 0.49987),
            r#"{"crop":{"ch":583,"cw":1037,"cx":1920,"cy":1080,"digitalZoom":3.7}}"#
        );
        // What has no frame to place still gets a position.
        assert_eq!(
            placed(&state, "zoom", 0.5, 0.5),
            r#"{"zoom":{"centerX":0,"centerY":0,"cur":1,"isAuto":2}}"#
        );
        assert_eq!(
            placed(&state, "unknown", 0.5, 0.5),
            r#"{"unknown":{"centerX":0,"centerY":0}}"#
        );
        assert_eq!(
            placed(&json!({}), "crop", 0.5, 0.5),
            r#"{"crop":{"cx":0,"cy":0}}"#
        );

        let brief = snapshot(&state);
        let toned = |index: i32, channel: &str, value: i32| {
            tone(&state, index, channel, value)["tone"].clone()
        };
        assert_eq!(toned(2, "phase", 45)["list"][2]["phase"], json!(45));
        assert_eq!(toned(2, "phase", -122)["list"][2]["phase"], json!(-122));
        assert_eq!(
            json::compact(&toned(2, "hue", 5)["list"][2]),
            r#"{"color":4294944000,"hue":5,"phase":0,"saturation":0,"value":0}"#
        );
        assert_eq!(toned(8, "value", 100)["list"][8]["value"], json!(100));
        for (index, channel, value) in [(9, "phase", 1), (-1, "phase", 45), (0, "open", 0)] {
            assert_eq!(
                toned(index, channel, value),
                brief["tone"],
                "{index} {channel}"
            );
        }
        for value in [1, 2, -1] {
            let opened = toned(0, "open", value);
            assert_eq!(
                (&opened["open"], &opened["list"]),
                (&json!(true), &brief["tone"]["list"])
            );
        }
        // Without a tone control the patch is one the camera rules refuse.
        let bare = json!({"zoom": state["zoom"]});
        assert_eq!(
            json::compact(&tone(&bare, 2, "phase", 45)),
            r#"{"tone":{"list":null}}"#
        );
        assert_eq!(
            json::compact(&tone(&bare, 0, "open", 1)),
            r#"{"tone":{"list":null,"open":true}}"#
        );
        assert_eq!(sent(&bare, r#"{"tone":{"list":null}}"#), refused("tone"));
    }

    #[test]
    fn commands_follow_the_camera_rules() {
        let state = demo();
        assert_eq!(
            sent(&state, r#"{"zoom":{"cur":2,"isAuto":2}}"#),
            r#"[{"cmd":566,"cur":2,"isAuto":2}]"#
        );
        assert_eq!(
            sent(&state, r#"{"zoom":{"cur":1.0000000000000002,"isAuto":2}}"#),
            r#"[{"cmd":566,"cur":1.0000000000000002,"isAuto":2}]"#
        );
        assert_eq!(
            sent(&state, r#"{"contrast":{"cur":1.5,"isAuto":2}}"#),
            r#"[{"cmd":572,"cur":1.5,"isAuto":2}]"#
        );
        assert_eq!(
            sent(&state, r#"{"iso":{"cur":9,"isAuto":0}}"#),
            r#"[{"cmd":567,"cur":9,"isAuto":0}]"#
        );
        assert_eq!(
            sent(&state, r#"{"face":{"cur":0}}"#),
            r#"[{"cmd":579,"cur":0}]"#
        );
        for unchanged in [
            "{}",
            r#"{"zoom":{"cur":1.0,"isAuto":2}}"#,
            r#"{"spot":{"centerX":540,"centerY":960}}"#,
        ] {
            assert_eq!(sent(&state, unchanged), "[]", "{unchanged}");
        }
        assert_eq!(sent(&state, &json::compact(&snapshot(&state))), "[]");
        for (patch, key) in [
            (r#"{"zoom":{"cur":4.1,"isAuto":2}}"#, "zoom"),
            (r#"{"zoom":{"cur":-0.0,"isAuto":2}}"#, "zoom"),
            (r#"{"zoom":{"cur":2,"isAuto":0}}"#, "zoom"),
            (r#"{"zoom":{"cur":2}}"#, "zoom"),
            (r#"{"zoom":{"cur":2,"isAuto":2,"extra":1}}"#, "zoom"),
            (r#"{"zoom":{}}"#, "zoom"),
            (r#"{"zoom":5}"#, "zoom"),
            (r#"{"zoom":{"cmd":1,"cur":1}}"#, "zoom"),
            (r#"{"zoom":{"cur":"2","isAuto":2}}"#, "zoom"),
            (r#"{"Zoom":{"cur":2,"isAuto":2}}"#, "Zoom"),
            (r#"{"unknown":{"cur":0}}"#, "unknown"),
            (r#"{"iso":{"cur":2.5,"isAuto":1}}"#, "iso"),
            (r#"{"iso":{"cur":16,"isAuto":1}}"#, "iso"),
            (r#"{"iso":{"cur":3,"isAuto":2}}"#, "iso"),
            (r#"{"iso":{"cur":3,"isAuto":true}}"#, "iso"),
            (r#"{"wb":{"cur":2999,"isAuto":1}}"#, "wb"),
            (r#"{"face":{"cur":2}}"#, "face"),
            (r#"{"face":{"cur":0,"isAuto":2}}"#, "face"),
            // The first refusal in key order is the one reported.
            (
                r#"{"zoom":{"cur":9,"isAuto":2},"aperture":{"cur":99,"isAuto":2}}"#,
                "aperture",
            ),
            (
                r#"{"aperture":{"cur":3,"isAuto":2},"zoom":{"cur":9,"isAuto":2}}"#,
                "zoom",
            ),
        ] {
            assert_eq!(sent(&state, patch), refused(key), "{patch}");
        }
        assert_eq!(
            sent(&json!({}), r#"{"zoom":{"cur":2,"isAuto":2}}"#),
            refused("zoom")
        );
        let foreign = with(state.clone(), "foo", "enable", json!(1));
        assert_eq!(sent(&foreign, r#"{"foo":{}}"#), refused("foo"));

        // Exposure lock goes last when locking and first when unlocking.
        let others = r#""zoom":{"cur":2,"isAuto":2},"aperture":{"cur":3,"isAuto":2}"#;
        assert_eq!(
            sent(
                &state,
                &format!(r#"{{"lock":{{"cur":1,"isAuto":2}},{others}}}"#)
            ),
            r#"[{"cmd":560,"cur":3,"isAuto":2},{"cmd":566,"cur":2,"isAuto":2},{"cmd":578,"cur":1,"isAuto":2}]"#
        );
        assert_eq!(
            sent(
                &with(state.clone(), "lock", "cur", json!(1)),
                &format!(r#"{{"lock":{{"cur":0,"isAuto":2}},{others}}}"#)
            ),
            r#"[{"cmd":578,"cur":0,"isAuto":2},{"cmd":560,"cur":3,"isAuto":2},{"cmd":566,"cur":2,"isAuto":2}]"#
        );
        assert_eq!(
            sent(
                &state,
                r#"{"lock":{"cur":7,"isAuto":2},"zoom":{"cur":9,"isAuto":2}}"#
            ),
            refused("zoom")
        );
        assert_eq!(
            sent(
                &state,
                r#"{"lock":{"cur":0.5,"isAuto":2},"zoom":{"cur":9,"isAuto":2}}"#
            ),
            refused("lock")
        );

        // A control which is switched off can only stay as it is, except for
        // exposure compensation when the patch also sets what enables it.
        let manual = with(state.clone(), "ev", "enable", json!(2));
        assert_eq!(
            sent(&manual, r#"{"ev":{"cur":1,"isAuto":2}}"#),
            refused("ev")
        );
        assert_eq!(
            sent(
                &manual,
                r#"{"ev":{"cur":1,"isAuto":2},"zoom":{"cur":2,"isAuto":2}}"#
            ),
            refused("ev")
        );
        assert_eq!(
            sent(
                &manual,
                r#"{"ev":{"cur":0.5,"isAuto":2},"zoom":{"cur":2,"isAuto":2}}"#
            ),
            r#"[{"cmd":566,"cur":2,"isAuto":2}]"#
        );
        assert_eq!(
            sent(
                &manual,
                r#"{"ev":{"cur":1,"isAuto":2},"iso":{"cur":5,"isAuto":0}}"#
            ),
            r#"[{"cmd":571,"cur":1,"isAuto":2}]"#
        );
        assert_eq!(
            sent(
                &manual,
                r#"{"ev":{"cur":-2,"isAuto":2},"shutter":{"cur":5,"isAuto":1}}"#
            ),
            r#"[{"cmd":571,"cur":-2,"isAuto":2},{"cmd":565,"cur":5,"isAuto":1}]"#
        );
        let fixed = with(state.clone(), "iso", "isAuto", json!(2));
        assert_eq!(
            sent(&fixed, r#"{"iso":{"cur":3,"isAuto":1}}"#),
            refused("iso")
        );
        assert_eq!(
            sent(&fixed, r#"{"iso":{"cur":3,"isAuto":2}}"#),
            r#"[{"cmd":567,"cur":3,"isAuto":2}]"#
        );

        // The focus point needs face tracking off now or by the same patch.
        let tracking = "Turn off face tracking to place the focus point.";
        let focus = r#"{"baseHeight":1920,"baseWidth":1080,"centerX":270,"centerY":1440,"cmd":563,"enableLock":0,"errCode":0,"lock":false}"#;
        let point = r#""spot":{"centerX":270,"centerY":1440}"#;
        assert_eq!(sent(&state, &format!("{{{point}}}")), tracking);
        assert_eq!(
            sent(&state, &format!(r#"{{"face":{{"cur":1}},{point}}}"#)),
            tracking
        );
        assert_eq!(
            sent(&state, &format!(r#"{{"face":{{"cur":0}},{point}}}"#)),
            format!(r#"[{{"cmd":579,"cur":0}},{focus}]"#)
        );
        let free = with(state.clone(), "face", "cur", json!(0));
        assert_eq!(sent(&free, &format!("{{{point}}}")), format!("[{focus}]"));
        assert_eq!(
            sent(&free, &format!(r#"{{"face":{{"cur":1}},{point}}}"#)),
            format!(r#"[{{"cmd":579,"cur":1}},{focus}]"#)
        );
        for refusal in [
            r#"{"spot":{"centerX":1081,"centerY":960}}"#,
            r#"{"spot":{"centerX":-1,"centerY":960}}"#,
            r#"{"spot":{"centerX":100.5,"centerY":960}}"#,
            r#"{"spot":{"centerX":100}}"#,
        ] {
            assert_eq!(sent(&free, refusal), refused("spot"), "{refusal}");
        }

        // Framing carries the zoom, so a zoom in the same patch is not sent.
        let frame = |fields: &str| {
            format!(r#"[{{"baseHeight":2160,"baseWidth":3840,{fields},"enable":1}}]"#)
        };
        let half = r#""crop":{"ch":1080,"cw":1920,"cx":1920,"cy":1080,"digitalZoom":2}"#;
        let framed = frame(r#""ch":1080,"cmd":585,"cw":1920,"cx":1920,"cy":1080,"digitalZoom":2"#);
        assert_eq!(sent(&state, &format!("{{{half}}}")), framed);
        assert_eq!(
            sent(
                &state,
                &format!(r#"{{{half},"zoom":{{"cur":3,"isAuto":2}}}}"#)
            ),
            framed
        );
        assert_eq!(
            sent(&state, &format!(r#"{{{half},"zoom":{{"cur":2}}}}"#)),
            refused("zoom")
        );
        assert_eq!(
            sent(
                &state,
                r#"{"crop":{"ch":2160,"cw":3840,"cx":1920,"cy":1080,"digitalZoom":1},"zoom":{"cur":2,"isAuto":2}}"#
            ),
            "[]"
        );
        assert_eq!(
            sent(
                &state,
                r#"{"crop":{"ch":1083,"cw":1923,"cx":1920,"cy":1080,"digitalZoom":2}}"#
            ),
            frame(r#""ch":1083,"cmd":585,"cw":1923,"cx":1920,"cy":1080,"digitalZoom":2"#)
        );
        assert_eq!(
            sent(
                &state,
                r#"{"crop":{"ch":1080,"cw":1920,"cx":960,"cy":1620,"digitalZoom":2}}"#
            ),
            frame(r#""ch":1080,"cmd":585,"cw":1920,"cx":960,"cy":1620,"digitalZoom":2"#)
        );
        assert_eq!(
            sent(
                &state,
                r#"{"crop":{"ch":540,"cw":960,"cx":1920,"cy":1080,"digitalZoom":4.001}}"#
            ),
            frame(r#""ch":540,"cmd":585,"cw":960,"cx":1920,"cy":1080,"digitalZoom":4.001"#)
        );
        for refusal in [
            r#"{"crop":{"ch":1080,"cw":1924,"cx":1920,"cy":1080,"digitalZoom":2}}"#,
            r#"{"crop":{"ch":1080,"cw":1920,"cx":959,"cy":1080,"digitalZoom":2}}"#,
            r#"{"crop":{"ch":1080,"cw":1920,"cx":1920,"cy":1621,"digitalZoom":2}}"#,
            r#"{"crop":{"ch":540,"cw":960,"cx":1920,"cy":1080,"digitalZoom":4.002}}"#,
            r#"{"crop":{"ch":2160,"cw":3840,"cx":1920,"cy":1080,"digitalZoom":0.5}}"#,
            r#"{"crop":{"ch":1080,"cw":1920,"cx":1920.5,"cy":1080,"digitalZoom":2}}"#,
            r#"{"crop":{"cx":2000,"cy":1080}}"#,
        ] {
            assert_eq!(sent(&state, refusal), refused("crop"), "{refusal}");
        }

        // A tone command is the camera's own list with the three channels replaced.
        let brief = snapshot(&state)["tone"].clone();
        let edit = |change: &dyn Fn(&mut Value)| {
            let mut tone = brief.clone();
            change(&mut tone);
            sent(&state, &json::compact(&json!({"tone": tone})))
        };
        let command = commands(&state, &tone(&state, 2, "phase", 45)).unwrap_or_default();
        assert_eq!(command.len(), 1);
        assert_eq!(
            command[0].keys(),
            ["cmd", "color", "enable", "list", "open"]
        );
        assert_eq!(command[0]["list"][2]["phase"], json!(45));
        assert_eq!(
            command[0]["list"][2].keys(),
            state["tone"]["list"][2].keys()
        );
        let mut expected = state["tone"].clone();
        expected["list"][2]["phase"] = json!(45);
        assert_eq!(command[0], expected);
        let extra = commands(&state, &tone(&state, 2, "hue", 5)).unwrap_or_default();
        assert_eq!(extra, [state["tone"].clone()]);
        assert!(edit(&|tone| tone["open"] = json!(true)).contains(r#""open":true"#));
        for (what, change) in [
            (
                "phase out of range",
                (&|tone: &mut Value| tone["list"][2]["phase"] = json!(-122)) as &dyn Fn(&mut Value),
            ),
            ("fractional phase", &|tone| {
                tone["list"][2]["phase"] = json!(45.5)
            }),
            (
                "missing phase",
                &|tone| {
                    tone["list"][2] = json!({"color": 4294944000u32, "saturation": 0, "value": 0})
                },
            ),
            ("another colour", &|tone| {
                tone["list"][0]["color"] = json!(255)
            }),
            ("open as a number", &|tone| tone["open"] = json!(1)),
            ("entry which is no object", &|tone| {
                tone["list"][4] = json!(5)
            }),
            ("list which is no array", &|tone| tone["list"] = json!("x")),
            ("shorter list", &|tone| {
                tone["list"] = json!(tone["list"].items()[..8])
            }),
        ] {
            assert_eq!(edit(change), refused("tone"), "{what}");
        }
    }

    #[test]
    fn linked_controls_are_read_back() {
        for (patch, keys) in [
            ("{}", vec![]),
            (r#"{"zoom":{}}"#, vec!["zoom", "crop"]),
            (r#"{"crop":{}}"#, vec!["crop", "zoom"]),
            (
                r#"{"shutter":{}}"#,
                vec!["shutter", "iso", "lock", "ev", "aperture"],
            ),
            (
                r#"{"lock":{}}"#,
                vec!["lock", "shutter", "iso", "ev", "aperture"],
            ),
            (
                r#"{"flicker":{}}"#,
                vec!["flicker", "shutter", "iso", "lock", "ev", "aperture"],
            ),
            (
                r#"{"aperture":{}}"#,
                vec!["aperture", "shutter", "iso", "lock", "ev"],
            ),
            (r#"{"ev":{}}"#, vec!["ev"]),
            (r#"{"face":{}}"#, vec!["face", "spot"]),
            (
                r#"{"spot":{},"tone":{},"wb":{}}"#,
                vec!["spot", "tone", "wb"],
            ),
            (
                r#"{"zoom":{},"face":{},"iso":{}}"#,
                vec![
                    "face", "iso", "zoom", "crop", "shutter", "lock", "ev", "aperture", "spot",
                ],
            ),
            (r#"{"unknown":{},"wb":{}}"#, vec!["unknown", "wb"]),
        ] {
            assert_eq!(affected(&parsed(patch)), keys, "{patch}");
        }
    }

    #[test]
    fn mismatches_allow_for_the_camera() {
        let state = demo();
        let differs = |state: &Value, patch: &str| mismatches(state, &parsed(patch));
        assert!(mismatches(&state, &snapshot(&state)).is_empty());
        assert!(differs(&state, "{}").is_empty());
        for same in [
            r#"{"zoom":{"cur":1.00005,"isAuto":2}}"#,
            r#"{"zoom":{"cur":1.0001,"isAuto":2}}"#,
            r#"{"zoom":{"cur":1,"isAuto":2,"extra":1}}"#,
            // Both automatic: the measured value may have moved on.
            r#"{"iso":{"cur":9,"isAuto":0}}"#,
            r#"{"shutter":{"cur":0,"isAuto":0}}"#,
            r#"{"face":{"cur":1}}"#,
            r#"{"spot":{"centerX":540,"centerY":960}}"#,
        ] {
            assert!(differs(&state, same).is_empty(), "{same}");
        }
        for (other, key) in [
            (r#"{"zoom":{"cur":1.00011,"isAuto":2}}"#, "zoom"),
            (r#"{"zoom":{"cur":3,"isAuto":0}}"#, "zoom"),
            (r#"{"zoom":{"cur":1}}"#, "zoom"),
            (r#"{"zoom":{"cur":"1","isAuto":2}}"#, "zoom"),
            (r#"{"zoom":5}"#, "zoom"),
            (r#"{"iso":{"cur":5,"isAuto":1}}"#, "iso"),
            (r#"{"wb":{"cur":5200,"isAuto":0}}"#, "wb"),
            (r#"{"wb":{"cur":5300,"isAuto":1}}"#, "wb"),
            (r#"{"face":{}}"#, "face"),
            (r#"{"spot":{"centerX":541,"centerY":960}}"#, "spot"),
            (r#"{"foo":{"cur":1}}"#, "foo"),
        ] {
            assert_eq!(differs(&state, other), [key], "{other}");
        }
        assert_eq!(
            differs(
                &state,
                r#"{"zoom":{"cur":2,"isAuto":2},"lock":{"cur":1,"isAuto":2},"aperture":{"cur":3,"isAuto":2},"contrast":{"cur":8,"isAuto":2}}"#
            ),
            ["aperture", "lock", "zoom"]
        );
        assert_eq!(
            differs(
                &json!({}),
                r#"{"zoom":{"cur":1,"isAuto":2},"iso":{"cur":5,"isAuto":0}}"#
            ),
            ["iso", "zoom"]
        );
        assert!(
            differs(
                &with(state.clone(), "face", "cur", json!(0)),
                r#"{"face":{}}"#
            )
            .is_empty()
        );

        // The camera may settle a frame two pixels off, at any size.
        let zoomed = zoomed();
        for same in [
            r#"{"crop":{"ch":1080,"cw":1920,"cx":1922,"cy":1078,"digitalZoom":2}}"#,
            r#"{"crop":{"ch":1000,"cw":1900,"cx":1920,"cy":1080,"digitalZoom":2.0009}}"#,
            r#"{"crop":{"ch":1080,"cw":1920,"cx":1920,"cy":1080,"digitalZoom":2.001}}"#,
        ] {
            assert!(differs(&zoomed, same).is_empty(), "{same}");
        }
        for other in [
            r#"{"crop":{"ch":1080,"cw":1920,"cx":1923,"cy":1080,"digitalZoom":2}}"#,
            r#"{"crop":{"ch":1080,"cw":1920,"cx":1920,"cy":1080,"digitalZoom":2.002}}"#,
            r#"{"crop":{}}"#,
        ] {
            assert_eq!(differs(&zoomed, other), ["crop"], "{other}");
        }
        let mut bare = zoomed.clone();
        json::take(&mut bare, "crop");
        assert_eq!(
            differs(
                &bare,
                r#"{"crop":{"ch":1080,"cw":1920,"cx":1920,"cy":1080,"digitalZoom":2}}"#
            ),
            ["crop"]
        );
        // Asking a missing frame for automatic mode makes it count as present.
        assert!(
            differs(
                &bare,
                r#"{"crop":{"cx":1,"cy":-2,"digitalZoom":0.0005,"isAuto":0}}"#
            )
            .is_empty()
        );
        assert_eq!(
            differs(&bare, r#"{"crop":{"cx":1,"cy":-2,"digitalZoom":0.0005}}"#),
            ["crop"]
        );

        let brief = snapshot(&state);
        let mut toned = brief["tone"].clone();
        assert!(mismatches(&state, &json!({"tone": toned})).is_empty());
        toned["list"][2]["phase"] = json!(45);
        assert_eq!(mismatches(&state, &json!({"tone": toned})), ["tone"]);
    }
}
