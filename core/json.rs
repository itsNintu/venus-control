//! JSON as the camera, the presets and both interfaces exchange it.
//!
//! Every value is a `serde_json::Value`, read with accessors which never
//! fail: a missing key or a value of another type gives the stated default.
//! Whole numbers are always stored as integers, so `2` and `2.0` compare
//! equal and are written the same way.

use serde_json::{Map, Number, Value};
use std::{borrow::Cow, fmt::Write};

pub type Object = Map<String, Value>;

const EXACT: f64 = 9_007_199_254_740_992.0;

/// A number for a JSON value. Use this for every `f64`.
pub fn num(value: f64) -> Value {
    if value.fract() == 0.0 && (-EXACT..=EXACT).contains(&value) {
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// An empty object.
pub fn object() -> Value {
    Value::Object(Map::new())
}

// A whole number which fits 64 signed bits is an integer. Any other number
// is a double, also an integer too large for that.
fn stored(number: Number) -> Value {
    if number.is_i64() {
        return Value::Number(number);
    }
    let Some(value) = number.as_f64() else {
        return Value::Number(number);
    };
    if value.fract() == 0.0 && (i64::MIN as f64..i64::MAX as f64).contains(&value) {
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Number(number), Value::Number)
    }
}

/// Store whole numbers as integers throughout a value.
pub fn normalize(value: Value) -> Value {
    match value {
        Value::Number(number) => stored(number),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        Value::Object(members) => Value::Object(
            members
                .into_iter()
                .map(|(key, item)| (key, normalize(item)))
                .collect(),
        ),
        other => other,
    }
}

// The 16-bit unit a `\u` escape at this place stands for.
fn unit(text: &[u8], at: usize) -> Option<u16> {
    let escape = text.get(at..at + 6)?;
    let digits = std::str::from_utf8(&escape[2..]).ok()?;
    (escape.starts_with(b"\\u") && digits.bytes().all(|digit| digit.is_ascii_hexdigit()))
        .then(|| u16::from_str_radix(digits, 16).ok())?
}

// Half of a character pair may be escaped without its other half: a name
// cut off inside an emoji is saved so. Qt read such a half as it stood. No
// Rust text can hold one, so each becomes the replacement character here.
fn mended(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let (mut halves, mut at) = (Vec::new(), 0);
    while let Some(next) = bytes[at..].iter().position(|&byte| byte == b'\\') {
        at += next;
        at += match (unit(bytes, at), unit(bytes, at + 6)) {
            (Some(0xD800..=0xDBFF), Some(0xDC00..=0xDFFF)) => 12,
            (Some(0xD800..=0xDFFF), _) => {
                halves.push(at);
                6
            }
            (Some(_), _) => 6,
            // Any other escape is two bytes long, which also keeps an
            // escaped backslash from starting the next one.
            (None, _) => 2,
        };
        at = at.min(bytes.len());
    }
    if halves.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut whole = text.to_owned();
    for at in halves {
        whole.replace_range(at..at + 6, "\\ufffd");
    }
    Cow::Owned(whole)
}

/// Parse a document. Only an object or an array is a document, and only
/// valid UTF-8 is text.
pub fn parse(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).ok()?;
    let value: Value = serde_json::from_str(&mended(text)).ok()?;
    (value.is_object() || value.is_array()).then(|| normalize(value))
}

/// Numbers compare by value, whichever way each was stored.
pub fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, x)| b.get(key).is_some_and(|y| same(x, y)))
        }
        _ => left == right,
    }
}

/// Set a member, turning anything which is not an object into one.
pub fn set(target: &mut Value, key: &str, value: Value) {
    if !target.is_object() {
        *target = object();
    }
    if let Value::Object(members) = target {
        members.insert(key.to_owned(), value);
    }
}

/// Remove a member and return it, or null.
pub fn take(target: &mut Value, key: &str) -> Value {
    target
        .as_object_mut()
        .and_then(|members| members.remove(key))
        .unwrap_or(Value::Null)
}

pub trait Q {
    /// A whole number within the 32-bit range, or the default.
    fn int(&self, default: i32) -> i32;
    fn double(&self, default: f64) -> f64;
    /// The string, or an empty one.
    fn text(&self) -> &str;
    fn flag(&self, default: bool) -> bool;
    /// The members of an object in key order. Nothing for any other value.
    fn entries(&self) -> serde_json::map::Iter<'_>;
    /// The items of an array. Nothing for any other value.
    fn items(&self) -> &[Value];
    fn has(&self, key: &str) -> bool;
    fn keys(&self) -> Vec<String>;
}

static EMPTY: std::sync::LazyLock<Object> = std::sync::LazyLock::new(Map::new);

impl Q for Value {
    fn int(&self, default: i32) -> i32 {
        let Value::Number(number) = self else {
            return default;
        };
        if let Some(value) = number.as_i64() {
            return i32::try_from(value).unwrap_or(default);
        }
        match number.as_f64() {
            Some(value)
                if value.fract() == 0.0
                    && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) =>
            {
                value as i32
            }
            _ => default,
        }
    }
    fn double(&self, default: f64) -> f64 {
        self.as_f64().unwrap_or(default)
    }
    fn text(&self) -> &str {
        self.as_str().unwrap_or("")
    }
    fn flag(&self, default: bool) -> bool {
        self.as_bool().unwrap_or(default)
    }
    fn entries(&self) -> serde_json::map::Iter<'_> {
        self.as_object().unwrap_or(&EMPTY).iter()
    }
    fn items(&self) -> &[Value] {
        self.as_array().map_or(&[], Vec::as_slice)
    }
    fn has(&self, key: &str) -> bool {
        self.as_object()
            .is_some_and(|members| members.contains_key(key))
    }
    fn keys(&self) -> Vec<String> {
        self.entries().map(|(key, _)| key.clone()).collect()
    }
}

// The shortest text which reads back as the same number, laid out as Qt
// does: like `%g`, but in whichever of the two forms is shorter.
fn fraction(value: f64, out: &mut String) {
    let mut text = format!("{value:e}");
    // Between two equally near candidates Rust takes the upper and Qt the even one.
    let count = text
        .bytes()
        .take_while(|byte| *byte != b'e')
        .filter(u8::is_ascii_digit)
        .count();
    let even = format!("{value:.*e}", count.saturating_sub(1));
    if even.parse() == Ok(value) {
        text = even;
    }
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let count = digits.len() as i32;
    let point = exponent + 1;
    let mut cutoff = 6;
    if point > 0 {
        cutoff = count + if point > 100 { 6 } else { 5 };
        if count > point {
            cutoff += 1;
        }
    }
    if negative {
        out.push('-');
    }
    if point != count && (point <= -4 || point > cutoff || (point, count) == (-3, 1)) {
        out.push_str(&digits[..1]);
        if count > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let _ = write!(
            out,
            "e{}{:02}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        );
    } else if point <= 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat(point.unsigned_abs() as usize));
        out.push_str(&digits);
    } else if point >= count {
        out.push_str(&digits);
        out.push_str(&"0".repeat((point - count) as usize));
    } else {
        out.push_str(&digits[..point as usize]);
        out.push('.');
        out.push_str(&digits[point as usize..]);
    }
}

fn quote(text: &str, out: &mut String) {
    out.push_str(&serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into()));
}

fn write(value: &Value, depth: usize, wide: bool, out: &mut String) {
    let pad = |out: &mut String, depth: usize| {
        if wide {
            out.push_str(&"    ".repeat(depth));
        }
    };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::String(text) => quote(text, out),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(whole), _) => {
                let _ = write!(out, "{whole}");
            }
            (_, Some(real)) if real.fract() == 0.0 && real.abs() <= EXACT => {
                let _ = write!(out, "{}", real as i64);
            }
            (_, Some(real)) => fraction(real, out),
            _ => out.push_str("null"),
        },
        Value::Array(items) => {
            out.push_str(if wide { "[\n" } else { "[" });
            for (index, item) in items.iter().enumerate() {
                pad(out, depth + 1);
                write(item, depth + 1, wide, out);
                out.push_str(match (index + 1 == items.len(), wide) {
                    (true, true) => "\n",
                    (true, false) => "",
                    (false, true) => ",\n",
                    (false, false) => ",",
                });
            }
            pad(out, depth);
            out.push(']');
        }
        Value::Object(members) => {
            out.push_str(if wide { "{\n" } else { "{" });
            for (index, (key, item)) in members.iter().enumerate() {
                pad(out, depth + 1);
                quote(key, out);
                out.push_str(if wide { ": " } else { ":" });
                write(item, depth + 1, wide, out);
                out.push_str(match (index + 1 == members.len(), wide) {
                    (true, true) => "\n",
                    (true, false) => "",
                    (false, true) => ",\n",
                    (false, false) => ",",
                });
            }
            pad(out, depth);
            out.push('}');
        }
    }
}

/// One line with sorted keys and no spaces: the wire format.
pub fn compact(value: &Value) -> String {
    let mut out = String::new();
    write(value, 0, false, &mut out);
    out
}

/// The same line in ASCII. The dropdown reads the pipe in pieces and decodes
/// each by itself, so none may end inside a character.
pub fn ascii(line: &str) -> Cow<'_, str> {
    if line.is_ascii() {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len() * 2);
    for character in line.chars() {
        if character.is_ascii() {
            out.push(character);
            continue;
        }
        for unit in character.encode_utf16(&mut [0; 2]) {
            let _ = write!(out, "\\u{unit:04x}");
        }
    }
    Cow::Owned(out)
}

/// Four-space indented text which ends in a newline: the format of saved
/// presets and of `--json` output.
pub fn indented(value: &Value) -> String {
    let mut out = String::new();
    write(value, 0, true, &mut out);
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn whole_numbers_are_integers() {
        assert_eq!(num(2.0), json!(2));
        assert_eq!(num(-0.0), json!(0));
        assert_eq!(num(1.5), json!(1.5));
        assert_eq!(num(f64::NAN), Value::Null);
        assert_eq!(
            parse(b"[2.0, 1e2, 0.5, 4294967295]").unwrap(),
            json!([2, 100, 0.5, 4294967295u32])
        );
        assert!(same(
            &json!({"a": [1.0, {"b": 2}]}),
            &json!({"a": [1, {"b": 2.0}]})
        ));
        assert!(!same(&json!({"a": 1}), &json!({"a": 1, "b": 2})));
        assert!(!same(&json!(1), &json!("1")));
    }

    #[test]
    fn documents_are_objects_or_arrays() {
        assert!(parse(b"3").is_none());
        assert!(parse(b"{} trailing").is_none());
        assert!(parse(b"").is_none());
        assert_eq!(parse(b"\xef\xbb\xbf{\"a\":1}").unwrap(), json!({"a": 1}));
        assert!(parse(b"{\"a\":\"\xff\"}").is_none());
        assert!(parse(b"[\"\xed\xa0\x80\"]").is_none());
    }

    #[test]
    fn a_line_in_ascii_reads_the_same() {
        let value = json!({"B\u{fc}ro": ["\u{1f600} \"\\", "\u{7f}\u{80}\u{ffff}", 1.5]});
        let line = compact(&value);
        let plain = ascii(&line);
        assert!(!line.is_ascii() && plain.is_ascii());
        assert!(plain.contains(r#""B\u00fcro":["\ud83d\ude00 \"\\""#));
        assert_eq!(parse(plain.as_bytes()).unwrap(), value);
        assert!(matches!(ascii("@1 /9j/4AAQ"), Cow::Borrowed(_)));
    }

    #[test]
    fn half_a_character_pair_is_read_as_a_replacement() {
        let read = |text: &str| parse(text.as_bytes()).map(|doc| doc[0].text().to_owned());
        // A name of 36 units which ends inside an emoji, as Qt saved it.
        assert_eq!(read(r#"["Desk\ud83d"]"#).as_deref(), Some("Desk\u{fffd}"));
        assert_eq!(read(r#"["\uDE00 desk"]"#).as_deref(), Some("\u{fffd} desk"));
        assert_eq!(read(r#"["\ud83d\ude00"]"#).as_deref(), Some("\u{1f600}"));
        assert_eq!(read(r#"["\ud83d\u0041"]"#).as_deref(), Some("\u{fffd}A"));
        assert_eq!(
            read(r#"["\ud83d\ud83d\ude00\ude00"]"#).as_deref(),
            Some("\u{fffd}\u{1f600}\u{fffd}")
        );
        assert_eq!(
            read(r#"["\ud83d\\ude00"]"#).as_deref(),
            Some("\u{fffd}\\ude00")
        );
        // A backslash which is itself escaped starts no escape.
        assert_eq!(read(r#"["\\ud83d"]"#).as_deref(), Some("\\ud83d"));
        assert_eq!(read(r#"["\\\ud83d"]"#).as_deref(), Some("\\\u{fffd}"));
        // It is the same for a key, and a pair is one character.
        assert_eq!(
            parse(br#"{"\ud83d": "\ud83d\ude00"}"#).unwrap(),
            json!({"\u{fffd}": "\u{1f600}"})
        );
        // What was no escape before is none now.
        assert_eq!(read(r#"["\ud83"]"#), None);
        assert_eq!(read(r#"["\ud83g"]"#), None);
        assert_eq!(read(r#"["\u+d83"]"#), None);
        assert_eq!(read(r#"["\"#), None);
        assert_eq!(read(r#"["\ud83d"#), None);
    }

    #[test]
    fn accessors_fall_back() {
        let value =
            json!({"n": 7, "f": 7.5, "big": 5_000_000_000i64, "s": "x", "b": true, "list": [1]});
        assert_eq!(value["n"].int(-1), 7);
        assert_eq!(value["f"].int(-1), -1);
        assert_eq!(value["big"].int(-1), -1);
        assert_eq!(json!(3.0).int(-1), 3);
        assert_eq!(value["missing"].int(-1), -1);
        assert_eq!(value["s"].int(4), 4);
        assert_eq!(value["f"].double(0.0), 7.5);
        assert_eq!(value["n"].double(0.0), 7.0);
        assert_eq!(value["s"].double(2.0), 2.0);
        assert_eq!(value["s"].text(), "x");
        assert_eq!(value["n"].text(), "");
        assert!(value["b"].flag(false));
        assert!(value["n"].flag(true));
        assert_eq!(value["list"].items().len(), 1);
        assert!(value["s"].items().is_empty());
        assert_eq!(value.keys(), ["b", "big", "f", "list", "n", "s"]);
        assert_eq!(value["s"].entries().count(), 0);
        assert!(value.has("n") && !value.has("nope") && !value["s"].has("n"));
    }

    #[test]
    fn members_change_in_place() {
        let mut value = Value::Null;
        set(&mut value, "a", num(1.0));
        set(&mut value, "b", json!("x"));
        assert_eq!(take(&mut value, "a"), json!(1));
        assert_eq!(take(&mut value, "a"), Value::Null);
        assert_eq!(value, json!({"b": "x"}));
    }

    #[test]
    fn text_matches_the_original_writer() {
        let value =
            json!({"b": [1, 2.5, {"c": null}], "a": "q\"\n\u{1}é", "e": [], "o": {}, "t": true});
        assert_eq!(
            compact(&value),
            r#"{"a":"q\"\n\u0001é","b":[1,2.5,{"c":null}],"e":[],"o":{},"t":true}"#
        );
        assert_eq!(
            indented(&value),
            "{\n    \"a\": \"q\\\"\\n\\u0001é\",\n    \"b\": [\n        1,\n        2.5,\n        {\n            \
             \"c\": null\n        }\n    ],\n    \"e\": [\n    ],\n    \"o\": {\n    },\n    \"t\": true\n}\n"
        );
        assert_eq!(indented(&json!([])), "[\n]\n");
    }

    #[test]
    fn fractions_use_the_shortest_form() {
        let text = |value: f64| compact(&Value::Number(Number::from_f64(value).unwrap()));
        assert_eq!(text(2.0), "2");
        assert_eq!(text(0.1), "0.1");
        assert_eq!(text(-12.75), "-12.75");
        assert_eq!(text(0.001), "0.001");
        assert_eq!(text(0.00015), "0.00015");
        assert_eq!(text(0.0001), "1e-04");
        assert_eq!(text(-0.0005), "-5e-04");
        assert_eq!(text(0.00001), "1e-05");
        assert_eq!(text(1.5e-7), "1.5e-07");
        assert_eq!(text(29.97), "29.97");
        assert_eq!(text(1.0e21), "1e+21");
        assert_eq!(text(1.25e21), "1.25e+21");
        assert_eq!(text(123456789.5), "123456789.5");
        assert_eq!(text(1.0e17), "1e+17");
        // Exactly halfway between two candidates: the even one.
        let halfway = |exact: &str| text(exact.parse().unwrap());
        assert_eq!(halfway("1059438285926254.25"), "1059438285926254.2");
        assert_eq!(halfway("85783723237986.625"), "85783723237986.62");
        assert_eq!(halfway("85783723237986.375"), "85783723237986.38");
    }

    #[test]
    fn large_numbers_are_read_as_the_original_reader_did() {
        let read = |text: &str| compact(&parse(text.as_bytes()).unwrap());
        assert_eq!(
            read("[9223372036854775807, -9223372036854775808]"),
            "[9223372036854775807,-9223372036854775808]"
        );
        assert_eq!(
            read("[9223372036854775808, 18446744073709551615]"),
            "[9223372036854776000,18446744073709552000]"
        );
        assert_eq!(
            read("[12345678901234567890, 1e17, 1.5e300]"),
            "[12345678901234567000,100000000000000000,1.5e+300]"
        );
        // Correctly rounded, which the default reader is not.
        assert_eq!(
            read("[9007199254740993.0, 9007199254740993]"),
            "[9007199254740992,9007199254740993]"
        );
        assert!(same(
            &parse(b"[18446744073709551615]").unwrap(),
            &json!([18446744073709551615u64])
        ));
    }
}
